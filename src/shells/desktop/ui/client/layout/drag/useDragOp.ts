// The drag dispatcher: DOM and shell events in, runtime steps, effects out.
// While the pointer moves only the ghost and the target change (client
// state); the release sends at most one document op (13.5), and a drop into
// a window also edits this client's window layout.

import type React from 'react'
import { useCallback } from 'react'
import { viewToCanvas, type Point, type Size } from '@workspace/canvas/contract'
import { isCanvasDock, placementOf, type Placement, type WorkspaceDocument } from '@workspace/document/contract'
import { documentStoreFor, windowLayoutsFor } from '@client/document'
import { activatePanel, newId, panelDefaultSize, panelDropSize } from '@client/host'
import { canOpenWindow, moveIntoNewWindow } from '../windows/detach'
import { detachBounds, dropChanges, type DropContext, type DropResult } from './commit'
import { acquireBodyClass, releaseBodyClass } from './dom'
import { dockTabGrabOffset } from './geometry'
import { dragShell, type CrossWindowDrag } from './ports'
import { canvasSurfaceFor } from './registry'
import { domDropEnvironment, resolveDrop, type DropEnvironment } from './resolve'
import { newThingDrop, reduce, initial as runtimeInitial } from './runtime'
import { useDragStore } from './store'
import {
  type DragEffect,
  type DragEvent,
  type DragOpSourceSpec,
  type DragPanel,
  type DragSource,
  type DropTarget,
  type RuntimeState,
} from './types'

const DEAD_ZONE_PX = 4

interface ActiveDispatch {
  spec: DragOpSourceSpec
  /** Null for a new thing. */
  panel: DragPanel | null
  dragId: string
  initialClient: Point
  grab: Point
  ghostSize: Size
  ghostZoom: number
  runtime: RuntimeState
}

let active: ActiveDispatch | null = null
let listenersAttached = false
const wasDragged = { current: false }

function dropEnvironment(): DropEnvironment {
  return domDropEnvironment(canOpenWindow)
}

/** Tests only. */
export function resetDragDispatch(): void {
  if (listenersAttached) detachListeners()
  active = null
  wasDragged.current = false
}

export function applyBodyClassEffect(effect: { cls: string; on: boolean }): void {
  if (effect.on) acquireBodyClass(effect.cls, 'drag-runtime')
  else releaseBodyClass(effect.cls)
}

function attachListeners(): void {
  if (listenersAttached) return
  window.addEventListener('mousemove', onMouseMove, true)
  window.addEventListener('mouseup', onMouseUp, true)
  // Capture, so Escape cancels the drag before the canvas clears its
  // selection on the same key.
  window.addEventListener('keydown', onKeyDown, true)
  // Bubble only: element blurs (xterm refocusing) must not cancel a drag.
  window.addEventListener('blur', onBlur, false)
  listenersAttached = true
  acquireBodyClass('canvas-dragging', 'drag-op-listeners')
}

function detachListeners(): void {
  if (!listenersAttached) return
  window.removeEventListener('mousemove', onMouseMove, true)
  window.removeEventListener('mouseup', onMouseUp, true)
  window.removeEventListener('keydown', onKeyDown, true)
  window.removeEventListener('blur', onBlur, false)
  listenersAttached = false
  releaseBodyClass('canvas-dragging')
}

/** The click that ends a drag must not also focus the node; the flag must
 *  not outlive that click. */
function clearWasDraggedAfterClick(): void {
  setTimeout(() => { if (!active) wasDragged.current = false }, 0)
}

function documentOf(workspaceId: string): WorkspaceDocument | null {
  return documentStoreFor(workspaceId)?.getSnapshot() ?? null
}

// --- Measuring --------------------------------------------------------------------

function specToSource(spec: DragOpSourceSpec): DragSource {
  if (spec.kind === 'new') return { workspaceId: spec.workspaceId, panelId: null, origin: { kind: 'new', thing: spec.thing } }
  if (spec.kind === 'canvas-node') {
    return {
      workspaceId: spec.workspaceId,
      panelId: spec.panelId,
      origin: { kind: 'canvas-node', canvasId: spec.canvasId, nodeId: spec.nodeId, startOrigin: spec.startOrigin, members: spec.members },
    }
  }
  return { workspaceId: spec.workspaceId, panelId: spec.panelId, origin: { kind: 'dock-tab', dock: spec.dock, stackId: spec.stackId } }
}

/** Grab and ghost of a whole node: the cursor's canvas point against the
 *  node's origin, whichever element was pressed (tab or title bar). */
function measureNode(
  workspaceId: string,
  canvasId: string,
  nodeId: string,
  cursorClient: Point,
  panelType: string,
): { grab: Point; ghostSize: Size; ghostZoom: number } {
  const node = documentOf(workspaceId)?.canvases[canvasId]?.nodes[nodeId]
  const surface = canvasSurfaceFor(workspaceId, canvasId)
  const viewport = surface?.getViewport() ?? { offset: { x: 0, y: 0 }, zoom: 1 }
  if (!node) return { grab: { x: 0, y: 12 }, ghostSize: panelDefaultSize(panelType), ghostZoom: viewport.zoom }
  const size = node.rect.size
  const container = surface?.getElement()
  if (!container) return { grab: { x: size.width / 2, y: 12 }, ghostSize: size, ghostZoom: viewport.zoom }
  const rect = container.getBoundingClientRect()
  const cursor = viewToCanvas({ x: cursorClient.x - rect.left, y: cursorClient.y - rect.top }, viewport.zoom, viewport.offset)
  return { grab: { x: cursor.x - node.rect.origin.x, y: cursor.y - node.rect.origin.y }, ghostSize: size, ghostZoom: viewport.zoom }
}

function measure(spec: Exclude<DragOpSourceSpec, { kind: 'new' }>, panelType: string, cursorClient: Point, sourceRect: DOMRect | null) {
  if (spec.kind === 'canvas-node') return measureNode(spec.workspaceId, spec.canvasId, spec.nodeId, cursorClient, panelType)
  if (isCanvasDock(spec.dock)) return measureNode(spec.workspaceId, spec.dock.canvasId, spec.dock.nodeId, cursorClient, panelType)
  // A window dock tab previews the compact canvas-drop footprint.
  const ghostSize: Size = { ...panelDropSize(panelType) }
  if (sourceRect) return { grab: dockTabGrabOffset({ cursorClient, sourceRect, ghostSize }), ghostSize, ghostZoom: 1 }
  return { grab: { x: ghostSize.width / 2, y: 12 }, ghostSize, ghostZoom: 1 }
}

function crossWindowDragFor(dispatch: ActiveDispatch, panel: DragPanel): CrossWindowDrag {
  return {
    dragId: dispatch.dragId,
    workspaceId: dispatch.spec.workspaceId,
    panelId: panel.id,
    panelType: panel.type,
    title: panel.title,
    size: dispatch.ghostSize,
    grab: { x: dispatch.grab.x * dispatch.ghostZoom, y: dispatch.grab.y * dispatch.ghostZoom },
  }
}

// --- Effects ------------------------------------------------------------------------

/** The context a drop resolves against in this client: new ids and its
 *  window layouts. */
export function dropContext(workspaceId: string): DropContext {
  return { newId, layoutOf: (windowId) => windowLayoutsFor(workspaceId)?.layoutOf(windowId) ?? null }
}

/** Applies a drop: its spot in this client's window layout, then its
 *  changes as one op; then shows the moved tab. */
export function proposeDrop(workspaceId: string, drop: DropResult, panelId: string, activate: boolean): boolean {
  const store = documentStoreFor(workspaceId)
  if (!store) return false
  if (drop.layout) windowLayoutsFor(workspaceId)?.place(drop.layout.windowId, panelId, drop.layout.spot)
  const { changes } = drop
  const ok = changes.length === 0 || store.propose(changes.length === 1 ? changes[0] : { kind: 'batch', changes }).ok
  if (ok && activate) activatePanel(workspaceId, panelId)
  return ok
}

/** Commits a local drop. A detach first asks the shell whether another
 *  window took it; released over another app window that refused it, it
 *  changes nothing; otherwise it opens a new detached window. */
export async function commitDrop(
  source: DragSource,
  target: DropTarget,
  panel: DragPanel,
  geometry: { grab: Point; ghostSize: Size; ghostZoom: number; dragId: string },
): Promise<void> {
  const workspaceId = source.workspaceId
  if (target.kind !== 'detach') {
    const doc = documentOf(workspaceId)
    const drop = doc && dropChanges(doc, source, target, panel, dropContext(workspaceId))
    if (drop) proposeDrop(workspaceId, drop, panel.id, target.kind !== 'canvas-reposition')
    return
  }
  const { beginPendingDetach, endPendingDetach } = useDragStore.getState()
  beginPendingDetach(panel.id, source.origin.kind === 'canvas-node' ? source.origin.nodeId : null)
  const before = documentOf(workspaceId)
  try {
    const shell = dragShell()
    shell.ghost?.hide(geometry.dragId)
    const { claimed, overAppWindow } = shell.crossWindow ? await shell.crossWindow.release(geometry.dragId, target.screen) : { claimed: false, overAppWindow: false }
    if (claimed) {
      await movedOrTimeout(workspaceId, before, panel.id)
      return
    }
    if (overAppWindow) return
    const grab = { x: geometry.grab.x * geometry.ghostZoom, y: geometry.grab.y * geometry.ghostZoom }
    moveIntoNewWindow(workspaceId, panel.id, detachBounds(target.screen, grab, geometry.ghostSize))
  } finally {
    endPendingDetach(panel.id)
  }
}

const placeKey = (placement: Placement): string =>
  placement.kind === 'window' ? `window:${placement.windowId}` : `stack:${placement.stackId}`

/** Waits until the receiving window's op moved the panel, so the source does
 *  not flash back in between. */
function movedOrTimeout(workspaceId: string, before: WorkspaceDocument | null, panelId: string, timeoutMs = 1500): Promise<void> {
  const store = documentStoreFor(workspaceId)
  const was = before ? placementOf(before, panelId) : null
  if (!store) return Promise.resolve()
  return new Promise((resolve) => {
    const done = () => { clearTimeout(timer); stop(); resolve() }
    const check = () => {
      const now = placementOf(store.getSnapshot(), panelId)
      if (!now || !was || placeKey(now) !== placeKey(was)) done()
    }
    const timer = setTimeout(done, timeoutMs)
    const stop = store.subscribe(check)
    check()
  })
}

function runEffects(dispatch: ActiveDispatch, effects: readonly DragEffect[]): void {
  const shell = dragShell()
  for (const effect of effects) {
    switch (effect.kind) {
      case 'set-body-class':
        applyBodyClassEffect(effect)
        break
      case 'cross-window-start':
        shell.ghost?.show(effect.drag, effect.screen)
        shell.crossWindow?.begin(effect.drag, effect.screen)
        break
      case 'cross-window-cancel':
        shell.ghost?.hide(effect.drag.dragId)
        shell.crossWindow?.cancel(effect.drag.dragId)
        break
      case 'commit':
        commitDrop(effect.source, effect.target, effect.panel, dispatch).catch((err) => {
          // eslint-disable-next-line no-console
          console.warn('[drag] drop failed', err)
        })
        break
      case 'create':
        effect.thing.drop(effect.at)
        break
    }
  }
}

function step(dispatch: ActiveDispatch, event: DragEvent): RuntimeState {
  const next = reduce(dispatch.runtime, event)
  dispatch.runtime = next
  useDragStore.getState().applyDragState(next.state)
  runEffects(dispatch, next.effects)
  return next
}

// --- Listeners ------------------------------------------------------------------------

function cursorInsideWindow(client: Point): boolean {
  return client.x >= 0 && client.y >= 0 && client.x <= window.innerWidth && client.y <= window.innerHeight
}

function onMouseMove(ev: MouseEvent): void {
  const dispatch = active
  if (!dispatch) return
  const client: Point = { x: ev.clientX, y: ev.clientY }
  const screen: Point = { x: ev.screenX, y: ev.screenY }
  if (!dispatch.runtime.armed) {
    if (Math.hypot(client.x - dispatch.initialClient.x, client.y - dispatch.initialClient.y) < DEAD_ZONE_PX) return
    step(dispatch, {
      type: 'START',
      source: specToSource(dispatch.spec),
      panel: dispatch.panel,
      grab: dispatch.grab,
      ghostSize: dispatch.ghostSize,
      ghostZoom: dispatch.ghostZoom,
      cursor: dispatch.initialClient,
    })
    wasDragged.current = true
  }

  const inside = cursorInsideWindow(client)
  // A group never leaves its canvas, so it never shows the native ghost.
  const grouped = dispatch.spec.kind === 'canvas-node' && !!dispatch.spec.members?.length
  const wasInside = dispatch.runtime.state.cursor?.insideWindow ?? true
  const shell = dragShell()
  const { panel } = dispatch
  const crossing = !!panel && !grouped && wasInside && !inside && !dispatch.runtime.crossWindowActive && (!!shell.ghost || !!shell.crossWindow)
  step(dispatch, { type: 'MOVE', client, screen, insideWindow: inside, crossWindow: crossing ? crossWindowDragFor(dispatch, panel) : null })

  const drag = useDragStore.getState()
  if (drag.source && drag.grab && drag.ghostSize) {
    const snap = (shell.snapToGrid?.() ?? false) && !ev.altKey
    const target = resolveDrop({ client, screen, insideWindow: inside }, drag.source, drag.grab, drag.ghostSize, drag.panel?.type ?? '', {
      env: dropEnvironment(),
      snap,
    })
    const { state } = step(dispatch, { type: 'TARGET', target })
    if (dispatch.spec.kind === 'new') dispatch.spec.thing.over?.(newThingDrop(state))
  }
}

function finish(event: 'END' | 'CANCEL'): void {
  const dispatch = active
  if (!dispatch) return
  active = null
  detachListeners()
  const { armed } = dispatch.runtime
  step(dispatch, { type: event })
  if (dispatch.spec.kind === 'new' && armed) {
    dispatch.spec.thing.over?.(null)
    swallowClick()
  }
  clearWasDraggedAfterClick()
}

/** Let go on the row or button it came from, a new thing must not also be
 *  clicked. */
function swallowClick(): void {
  const swallow = (event: MouseEvent) => { event.preventDefault(); event.stopPropagation() }
  window.addEventListener('click', swallow, true)
  setTimeout(() => window.removeEventListener('click', swallow, true), 0)
}

function onMouseUp(): void {
  finish('END')
}

function onBlur(): void {
  finish('CANCEL')
}

function onKeyDown(ev: KeyboardEvent): void {
  if (ev.key !== 'Escape' || !active) return
  // Escape only aborts the drag; the selection stays.
  ev.preventDefault()
  ev.stopPropagation()
  ev.stopImmediatePropagation()
  finish('CANCEL')
}

/** Starts watching a press that may become a drag (after a 4px dead zone).
 *  Ignored while another drag or gesture holds the pointer. */
export function beginDrag(e: Pick<MouseEvent, 'button' | 'clientX' | 'clientY'> & { currentTarget: EventTarget | null }, spec: DragOpSourceSpec): boolean {
  if (active || e.button !== 0) return false
  // First gesture wins: a resize in progress holds `canvas-interacting`.
  if (document.body.classList.contains('canvas-interacting')) return false
  const cursorClient: Point = { x: e.clientX, y: e.clientY }
  if (spec.kind === 'new') {
    // Held by its middle: the row or button it comes from has another shape.
    const { size } = spec.thing
    wasDragged.current = false
    watch(spec, null, cursorClient, {
      grab: { x: size.width / 2, y: size.height / 2 },
      ghostSize: size,
      ghostZoom: canvasSurfaceFor(spec.workspaceId, spec.canvasId)?.getViewport().zoom ?? 1,
    })
    return true
  }
  const record = documentOf(spec.workspaceId)?.panels[spec.panelId]
  if (!record) return false
  wasDragged.current = false

  let sourceRect: DOMRect | null = e.currentTarget instanceof Element ? e.currentTarget.getBoundingClientRect() : null
  // A ghost that stands for a whole node measures against the node element.
  const nodeId = spec.kind === 'canvas-node' ? spec.nodeId : isCanvasDock(spec.dock) ? spec.dock.nodeId : null
  if (nodeId) {
    const nodeEl = document.querySelector<HTMLElement>(`[data-node-id="${cssEscape(nodeId)}"]`)
    if (nodeEl) sourceRect = nodeEl.getBoundingClientRect()
  }
  const panel: DragPanel = { id: record.id, type: record.type, title: record.title }
  watch(spec, panel, cursorClient, measure(spec, record.type, cursorClient, sourceRect))
  return true
}

function watch(spec: DragOpSourceSpec, panel: DragPanel | null, initialClient: Point, ghost: Pick<ActiveDispatch, 'grab' | 'ghostSize' | 'ghostZoom'>): void {
  active = { spec, panel, dragId: newId(), initialClient, ...ghost, runtime: runtimeInitial }
  attachListeners()
}

const cssEscape = (value: string): string =>
  typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(value) : value.replace(/["\\]/g, '\\$&')

export function useDragOp(): {
  handleDragStart: (e: React.MouseEvent, spec: DragOpSourceSpec) => void
  wasDragged: { current: boolean }
} {
  const handleDragStart = useCallback((e: React.MouseEvent, spec: DragOpSourceSpec) => {
    beginDrag(e, spec)
  }, [])
  return { handleDragStart, wasDragged }
}
