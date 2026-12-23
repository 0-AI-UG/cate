// Live state of a canvas item's gesture on this client (an area, a note, a skill): what moves and by how
// much, a rect being resized, and the item whose text is being edited. Moves
// and resizes show here every frame and reach the document as one op at the
// end.

import { useEffect, useRef } from 'react'
import { create } from 'zustand'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { snapToGrid, type Point, type Rect, type Size } from '@workspace/canvas/contract'
import { pinDocumentCursor } from '../../drag'
import { clientStateFor, documentStoreFor } from '@client/document'
import type { CanvasItemKind } from '@workspace/document/contract'
import { useCanvasViewStore } from '../context'
import { releaseCanvasFocus } from '../focus'
import { startEdgeResize } from '../edgeResize'
import type { ResizeEdge } from '../parts/resizeEdge'
import type { CanvasViewStore } from '../store'
import { canvasSetting } from '../settings'
import { handToolPanShouldWin } from '../uiState'

/** Sent to a `[data-canvas-item]` element (an area header, a note, a skill)
 *  that was right-clicked without dragging. */
export const CANVAS_ITEM_MENU = 'cate:canvas-item-menu'

/** One key per item of a canvas. */
export const itemKey = (kind: CanvasItemKind, id: string): string => `${kind}:${id}`

interface ItemGestureState {
  /** The items following a move (`itemKey`), and the move so far in canvas
   *  units. */
  moving: { canvasId: string; items: ReadonlySet<string>; dx: number; dy: number } | null
  resizing: { canvasId: string; kind: CanvasItemKind; id: string; rect: Rect } | null
  /** The item whose text (an area's title, a note's text) is being edited. */
  editing: { kind: CanvasItemKind; id: string } | null
  setEditing(editing: { kind: CanvasItemKind; id: string } | null): void
}

export const useItemGesture = create<ItemGestureState>((set) => ({
  moving: null,
  resizing: null,
  editing: null,
  setEditing: (editing) => set({ editing }),
}))

/** Where an item at `rect` shows while a gesture moves or resizes it. */
export function liveItemRect({ moving, resizing }: Pick<ItemGestureState, 'moving' | 'resizing'>, canvasId: string, kind: CanvasItemKind, id: string, rect: Rect): Rect {
  if (resizing?.kind === kind && resizing.id === id) return resizing.rect
  if (moving?.canvasId !== canvasId || !moving.items.has(itemKey(kind, id))) return rect
  return { origin: { x: rect.origin.x + moving.dx, y: rect.origin.y + moving.dy }, size: rect.size }
}

/** `liveItemRect` for one item, re-rendered only by its own gestures. */
export function useLiveItemRect(canvasId: string, kind: CanvasItemKind, id: string, rect: Rect): Rect {
  const moving = useItemGesture((s) => s.moving?.items.has(itemKey(kind, id)) ? s.moving : null)
  const resizing = useItemGesture((s) => s.resizing?.kind === kind && s.resizing.id === id ? s.resizing : null)
  return liveItemRect({ moving, resizing }, canvasId, kind, id, rect)
}

/** A left press that moves or resizes an item: never the canvas's own (its
 *  marquee), unless the hand tool pans. Presses on the item's controls and
 *  text are theirs. */
export function pressesItem(e: React.MouseEvent): boolean {
  if (e.button !== 0 || handToolPanShouldWin(e)) return false
  e.stopPropagation()
  return !(e.target as HTMLElement).closest('button, input, textarea')
}

/** Follows the mouse from a press, in canvas units. `snap` is whether the
 *  item lands on the grid: the snap setting, off while Alt is held. `onEnd`
 *  runs once, with whether to keep the move: not after a press without
 *  movement (a click), Escape or a window blur, as a panel's drag. */
function trackMove(
  e: React.MouseEvent,
  zoom: number,
  onMove: (delta: Point, snap: boolean, client: Point) => void,
  onEnd: (keep: boolean) => void,
): void {
  const startX = e.clientX
  const startY = e.clientY
  let release: (() => void) | null = null
  const move = (ev: MouseEvent) => {
    if (!release && Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return
    release ??= pinDocumentCursor('grabbing', 'canvas-item')
    onMove({ x: (ev.clientX - startX) / zoom, y: (ev.clientY - startY) / zoom }, canvasSetting('snapToGrid') && !ev.altKey, { x: ev.clientX, y: ev.clientY })
  }
  const end = (keep: boolean) => {
    window.removeEventListener('mousemove', move)
    window.removeEventListener('mouseup', drop)
    window.removeEventListener('blur', cancel)
    window.removeEventListener('keydown', onKeyDown, true)
    release?.()
    onEnd(keep && !!release)
  }
  const drop = () => end(true)
  const cancel = () => end(false)
  const onKeyDown = (ev: KeyboardEvent) => {
    if (ev.key !== 'Escape') return
    ev.preventDefault()
    ev.stopImmediatePropagation()
    cancel()
  }
  window.addEventListener('mousemove', move)
  window.addEventListener('mouseup', drop)
  window.addEventListener('blur', cancel)
  window.addEventListener('keydown', onKeyDown, true)
}

/** How far an item at `origin` moves for a drag of `delta`. */
function moveDelta(origin: Point, delta: Point, snap: boolean): Point {
  if (!snap) return delta
  const to = snapToGrid({ x: origin.x + delta.x, y: origin.y + delta.y })
  return { x: to.x - origin.x, y: to.y - origin.y }
}

/** Moves an item at `origin` from a press (`pressesItem`), with everything in
 *  `items` (`itemKey`). `onMove` gets the move so far and the pointer; `onEnd` gets the whole
 *  move, or null when it is not kept. */
export function startItemMove(
  e: React.MouseEvent,
  store: CanvasViewStore,
  { canvasId, origin, items }: { canvasId: string; origin: Point; items: ReadonlySet<string> },
  onEnd: (by: Point | null) => void,
  onMove?: (by: Point, client: Point) => void,
): void {
  let by: Point = { x: 0, y: 0 }
  trackMove(e, store.getState().zoomLevel, (delta, snap, client) => {
    by = moveDelta(origin, delta, snap)
    useItemGesture.setState({ moving: { canvasId, items, dx: by.x, dy: by.y } })
    onMove?.(by, client)
  }, (keep) => {
    onEnd(keep ? by : null)
    useItemGesture.setState({ moving: null })
  })
}

/** Resizes an item from a `NodeResizeOverlay` press, as a node is
 *  (`startEdgeResize`); `commit` gets the final rect. */
export function startItemResize(
  e: React.MouseEvent,
  edge: ResizeEdge,
  store: CanvasViewStore,
  item: { canvasId: string; kind: CanvasItemKind; id: string; rect: Rect },
  minSize: Size,
  commit: (rect: Rect) => void,
): void {
  if (!pressesItem(e)) return
  let last: Rect | null = null
  startEdgeResize(e, edge, {
    rect: item.rect,
    minSize,
    zoom: () => store.getState().zoomLevel,
    preview: (rect) => {
      last = rect
      useItemGesture.setState({ resizing: { ...item, rect } })
    },
    commit: () => {
      if (last) commit(last)
      useItemGesture.setState({ resizing: null })
    },
  })
}

/** Whether `id` is being edited. While it is, no node of the canvas is
 *  focused (focus flows canvas to client), so a focused terminal does not
 *  take keys, or DOM focus, back from the text field. */
export function useItemEditing(kind: CanvasItemKind, id: string): boolean {
  const store = useCanvasViewStore()
  const editing = useItemGesture((s) => s.editing?.kind === kind && s.editing.id === id)
  useEffect(() => {
    if (!editing) return
    const { workspaceId, canvasId, unfocus } = store.getState()
    unfocus()
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    const clientState = clientStateFor(workspaceId)
    if (doc && clientState) releaseCanvasFocus(doc, canvasId, clientState)
  }, [editing, store])
  return editing
}

/** Ends editing `id`; false when it was no longer being edited (Escape
 *  already ended it), so a blur that follows commits nothing. */
export function endEditing(kind: CanvasItemKind, id: string): boolean {
  const { editing, setEditing } = useItemGesture.getState()
  if (editing?.kind !== kind || editing.id !== id) return false
  setEditing(null)
  return true
}

/** A ref for an item's element that opens `show` when the canvas reports a
 *  right click on it (CANVAS_ITEM_MENU). */
export function useItemMenu<T extends HTMLElement>(show: (anchor?: MenuAnchor) => void | Promise<void>): React.RefObject<T> {
  const ref = useRef<T>(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    const onMenu = () => { void show() }
    el.addEventListener(CANVAS_ITEM_MENU, onMenu)
    return () => el.removeEventListener(CANVAS_ITEM_MENU, onMenu)
  }, [show])
  return ref
}
