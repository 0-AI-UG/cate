// Viewport culling: only nodes near the visible area mount, so off-screen
// panels draw nothing and editors hold no live Monaco. Focused, locked and
// keep-mounted nodes (native surfaces, whose guest would reload) are exempt.
// Mounting one can take longer than a frame, so while the camera glides only
// the exempt ones mount, and not one created just now (a new terminal costs
// several frames); the rest show as a NodeFrame until it lands. A canvas that
// comes on screen (a workspace or tab switched to) mounts all it shows before
// its first frame: one longer frame, not panels popping in one after another.

import { useLayoutEffect, useState, useSyncExternalStore } from 'react'
import { createStore } from 'zustand/vanilla'
import { dockPanels, type NodeId, type PanelId } from '@workspace/document/contract'
import type { CanvasView, CanvasViewStore, ViewNode } from './store'
import { canvasPerfCount } from './perf'
import { focusedNodeId } from './selection'
import { shallowArrayEqual } from './context'

// Creation-ordered node list, cached by `nodes` identity. The cull runs on
// every pan and zoom frame where `nodes` is unchanged. DOM order stays
// creation order: moving a mounted webview in the DOM reloads its guest, so
// stacking is CSS z-index only.
const sortedCache = new WeakMap<object, ViewNode[]>()
function sortedByCreation(nodes: Record<NodeId, ViewNode>): ViewNode[] {
  const cached = sortedCache.get(nodes)
  if (cached) return cached
  canvasPerfCount('canvasCullSort')
  const sorted = Object.values(nodes).sort((a, b) => a.creationIndex - b.creationIndex || a.id.localeCompare(b.id))
  sortedCache.set(nodes, sorted)
  return sorted
}

// The keep-alive node set is keyed by the identity of the keep-mounted panel
// set (stable across frames) and revalidated by a signature over each node's
// dock identity. A geometry drag replaces `nodes` but keeps every dock, so the
// walk is skipped; a tab moving between nodes changes a dock and redoes it.
const EMPTY: ReadonlySet<NodeId> = new Set()
const keepAliveCache = new WeakMap<object, { nodes: object; sig: string; ids: ReadonlySet<NodeId> }>()
let dockTagCounter = 0
const dockTags = new WeakMap<object, number>()

function membershipSignature(nodes: Record<NodeId, ViewNode>): string {
  let sig = ''
  for (const n of Object.values(nodes)) {
    let tag = dockTags.get(n.dock)
    if (tag === undefined) {
      tag = ++dockTagCounter
      dockTags.set(n.dock, tag)
    }
    sig += `${n.id}=d${tag};`
  }
  return sig
}

function keepAliveNodeIds(nodes: Record<NodeId, ViewNode>, keepMounted: ReadonlySet<PanelId> | undefined): ReadonlySet<NodeId> {
  if (!keepMounted || keepMounted.size === 0) return EMPTY
  const cached = keepAliveCache.get(keepMounted)
  if (cached && cached.nodes === nodes) return cached.ids
  const sig = membershipSignature(nodes)
  if (cached && cached.sig === sig) {
    keepAliveCache.set(keepMounted, { nodes, sig, ids: cached.ids })
    return cached.ids
  }
  const ids = new Set<NodeId>()
  for (const n of Object.values(nodes)) {
    if (dockPanels(n.dock).some((id) => keepMounted.has(id))) ids.add(n.id)
  }
  keepAliveCache.set(keepMounted, { nodes, sig, ids })
  return ids
}

// The overscan gives the mount queue a head start. Track actual viewport
// intersections too, so a camera step can promote nodes past that queue.
function selectVisibleNodeIds(s: CanvasView, keepMounted: ReadonlySet<PanelId>) {
  canvasPerfCount('canvasCullEval')
  const { nodes, viewportOffset, zoomLevel: z, containerSize } = s
  const { width, height } = containerSize
  const sorted = sortedByCreation(nodes)
  const inViewport: NodeId[] = []
  if (width === 0 || height === 0 || z <= 0) {
    return { nearby: sorted.map((n) => n.id), inViewport, exempt: EMPTY }
  }

  const focused = focusedNodeId(s)
  const keepAlive = keepAliveNodeIds(nodes, keepMounted)
  const left = -viewportOffset.x / z
  const top = -viewportOffset.y / z
  const right = left + width / z
  const bottom = top + height / z
  const marginX = width / z * 0.25
  const marginY = height / z * 0.25

  const nearby: NodeId[] = []
  const exempt = new Set<NodeId>()
  for (const n of sorted) {
    const { x, y } = n.origin
    const nr = x + n.size.width
    const nb = y + n.size.height
    const intersects = nr >= left && x <= right && nb >= top && y <= bottom
    if (intersects) inViewport.push(n.id)
    if (n.id === focused || n.isLocked || keepAlive.has(n.id)) exempt.add(n.id)
    if (intersects || exempt.has(n.id)
      || (nr >= left - marginX && x <= right + marginX && nb >= top - marginY && y <= bottom + marginY)) {
      nearby.push(n.id)
    }
  }
  return { nearby, inViewport, exempt }
}

export function useMountedNodeIds(store: CanvasViewStore, keepMounted: ReadonlySet<PanelId>): NodeId[] {
  const [mounts] = useState(() => createStore<NodeId[]>(() => (
    selectVisibleNodeIds(store.getState(), keepMounted).nearby.slice(0, 1)
  )))

  useLayoutEffect(() => {
    let settleTimer: ReturnType<typeof setTimeout> | undefined
    /** The person made the last camera move, not a glide. */
    let byHand = false
    let frame: number | undefined
    /** What to mount next, one per frame. */
    let queue: NodeId[] = []
    let publishedNodes: CanvasView['nodes'] | undefined
    const mounted = new Set(mounts.getState())
    /** Nothing was drawn at the canvas's size yet. */
    let arriving = true
    /** Created and not mounted yet. */
    const created = new Set<NodeId>()

    const publish = () => {
      const { nodes } = store.getState()
      const current = mounts.getState()
      if (nodes === publishedNodes && current.length === mounted.size && current.every((id) => mounted.has(id))) return
      publishedNodes = nodes
      // Keep creation order even when a later node jumps the mount queue.
      const ids = sortedByCreation(nodes).filter((n) => mounted.has(n.id)).map((n) => n.id)
      if (!shallowArrayEqual(current, ids)) mounts.setState(ids, true)
    }
    const stage = () => {
      if (frame !== undefined || queue.every((id) => mounted.has(id))) return
      frame = requestAnimationFrame(() => {
        frame = undefined
        const next = queue.find((id) => !mounted.has(id))
        if (next === undefined) return
        mounted.add(next)
        created.delete(next)
        publish()
        stage()
      })
    }
    const reconcile = (state: CanvasView, moving: boolean) => {
      const visible = selectVisibleNodeIds(state, keepMounted)
      queue = state.gliding ? visible.nearby.filter((id) => visible.exempt.has(id) && !created.has(id)) : visible.nearby
      // The person is about to type in the focused one.
      const focused = focusedNodeId(state)
      if (focused && queue.includes(focused)) queue = [focused, ...queue.filter((id) => id !== focused)]
      if (arriving && state.containerSize.width > 0 && state.containerSize.height > 0) {
        arriving = false
        for (const id of visible.inViewport) mounted.add(id)
      }
      if (moving) {
        if (byHand) for (const id of visible.inViewport) mounted.add(id)
        for (const id of mounted) if (!state.nodes[id]) mounted.delete(id)
      } else {
        const wanted = new Set(visible.nearby)
        for (const id of mounted) if (!wanted.has(id)) mounted.delete(id)
      }
      publish()
      stage()
    }

    reconcile(store.getState(), false)
    const unsubscribe = store.subscribe((state, previous) => {
      const cameraChanged = state.zoomLevel !== previous.zoomLevel || state.viewportOffset !== previous.viewportOffset
      const structural = state.nodes !== previous.nodes
        || state.containerSize !== previous.containerSize
        || state.selection !== previous.selection
        || state.selectionActive !== previous.selectionActive
        || state.gliding !== previous.gliding
      if (!cameraChanged && !structural) return
      if (state.nodes !== previous.nodes) for (const id in state.nodes) if (!previous.nodes[id]) created.add(id)
      if (previous.gliding && !state.gliding) created.clear()

      // Grow coverage during camera movement and defer unmounts until idle.
      // Nodes already crossing the viewport bypass the offscreen mount budget
      // when the person moves the camera.
      if (cameraChanged) {
        clearTimeout(settleTimer)
        settleTimer = setTimeout(() => {
          settleTimer = undefined
          reconcile(store.getState(), false)
        }, 120)
      }
      if (cameraChanged) byHand = !state.gliding && !previous.gliding
      reconcile(state, state.gliding || settleTimer !== undefined)
    })
    return () => {
      unsubscribe()
      clearTimeout(settleTimer)
      if (frame !== undefined) cancelAnimationFrame(frame)
    }
  }, [store, keepMounted, mounts])

  // Publish mount changes at external-store priority alongside the imperative
  // camera transform, so React doesn't defer newly exposed nodes.
  return useSyncExternalStore(mounts.subscribe, mounts.getState)
}
