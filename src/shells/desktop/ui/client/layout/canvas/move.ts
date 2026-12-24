// Moving things on the canvas they are on: an item, or a selection of panels
// and items. One panel by itself goes through the drag layer instead, since it
// can also leave the canvas: into a dock, a tab bar or another window.

import type React from 'react'
import { moveOnCanvas } from '@client/host'
import { documentStoreFor } from '@client/document'
import { snapToGrid, type Point } from '@workspace/canvas/contract'
import { itemKey, movedRect, withHoldings, type CanvasThings, type NodeId } from '@workspace/document/contract'
import { pinDocumentCursor, swallowClick } from '../drag'
import { useItemGesture } from './items/gesture'
import { canMoveNode } from './rules'
import { canvasSetting } from './settings'
import type { CanvasViewStore } from './store'

/** Follows the mouse from a press, in canvas units: what is pressed stays
 *  under the pointer whatever the camera did since. The drag ends a camera
 *  move, as a panel's does. `snap` is whether it lands on the grid: the snap
 *  setting, off while Alt is held. `onEnd` runs once, with whether to keep
 *  the move: not after a press without movement (a click, which `onClick`
 *  gets), Escape or a window blur, as a panel's drag. The click that ends a
 *  move reaches nothing. */
function trackMove(
  e: React.MouseEvent,
  store: CanvasViewStore,
  onMove: (delta: Point, snap: boolean, client: Point) => void,
  onEnd: (keep: boolean) => void,
  onClick?: () => void,
): void {
  const startX = e.clientX
  const startY = e.clientY
  const pressed = store.getState().viewToCanvas({ x: startX, y: startY })
  let release: (() => void) | null = null
  const move = (ev: MouseEvent) => {
    if (!release && Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return
    if (!release) {
      store.getState().stopCamera()
      release = pinDocumentCursor('grabbing', 'canvas-item')
      window.addEventListener('mouseup', swallowClick, true)
    }
    const at = store.getState().viewToCanvas({ x: ev.clientX, y: ev.clientY })
    onMove({ x: at.x - pressed.x, y: at.y - pressed.y }, canvasSetting('snapToGrid') && !ev.altKey, { x: ev.clientX, y: ev.clientY })
  }
  const end = (keep: boolean) => {
    window.removeEventListener('mousemove', move)
    window.removeEventListener('mouseup', drop)
    window.removeEventListener('blur', onBlur)
    window.removeEventListener('keydown', onKeyDown, true)
    release?.()
    onEnd(keep && !!release)
    if (keep && !release) onClick?.()
  }
  const drop = () => end(true)
  const cancel = () => end(false)
  /** The button may be let go in another window: no click to swallow. */
  const onBlur = () => {
    window.removeEventListener('mouseup', swallowClick, true)
    cancel()
  }
  const onKeyDown = (ev: KeyboardEvent) => {
    if (ev.key !== 'Escape') return
    ev.preventDefault()
    ev.stopImmediatePropagation()
    cancel()
  }
  window.addEventListener('mousemove', move)
  window.addEventListener('mouseup', drop)
  window.addEventListener('blur', onBlur)
  window.addEventListener('keydown', onKeyDown, true)
}

/** How far a thing at `origin` moves for a drag of `delta`. */
function moveDelta(origin: Point, delta: Point, snap: boolean): Point {
  if (!snap) return delta
  const to = snapToGrid({ x: origin.x + delta.x, y: origin.y + delta.y })
  return { x: to.x - origin.x, y: to.y - origin.y }
}

/** Moves nodes and items from a press on one of them, at `origin`, with what
 *  the areas among them hold; locked nodes stay. The one path for an item and
 *  for every group. `onMove` gets the move so far and the pointer; `onEnd` gets
 *  the whole move, or null when it is not kept, and answers whether it dealt
 *  with it; `onClick` a press that moved nothing. */
export function startMove(
  e: React.MouseEvent,
  store: CanvasViewStore,
  things: CanvasThings,
  origin: Point,
  { onMove, onEnd, onClick }: { onMove?(by: Point, client: Point): void; onEnd?(by: Point | null): boolean; onClick?(): void } = {},
): void {
  const { workspaceId, canvasId } = store.getState()
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  if (!doc) return
  const canMove = (id: NodeId) => canMoveNode(store.getState().nodes[id])
  const moved = withHoldings(doc, canvasId, things)
  const items = new Set(moved.items.map(({ kind, item }) => itemKey(kind, item.id)))
  const nodes = moved.nodes.filter(canMove).map((nodeId) => ({ nodeId, rect: doc.canvases[canvasId].nodes[nodeId].rect }))
  let by: Point = { x: 0, y: 0 }
  trackMove(e, store, (delta, snap, client) => {
    by = moveDelta(origin, delta, snap)
    useItemGesture.setState({ moving: { canvasId, items, dx: by.x, dy: by.y } })
    if (nodes.length > 0) store.getState().previewRects(nodes.map(({ nodeId, rect }) => ({ nodeId, rect: movedRect(rect, by) })))
    onMove?.(by, client)
  }, (keep) => {
    if (!onEnd?.(keep ? by : null) && keep) moveOnCanvas(workspaceId, canvasId, [{ things, by }], canMove)
    store.getState().clearPreview()
    useItemGesture.setState({ moving: null })
  }, onClick)
}
