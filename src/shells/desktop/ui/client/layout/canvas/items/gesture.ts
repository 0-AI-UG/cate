// Live state of an area or note gesture on this client: what moves and by how
// much, a rect being resized, and the item whose text is being edited. Moves
// and resizes show here every frame and reach the document as one op at the
// end (architecture 13.5).

import { useEffect, useRef } from 'react'
import { create } from 'zustand'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { snapToGrid, type Point, type Rect, type Size } from '@workspace/canvas/contract'
import { pinDocumentCursor } from '../../drag'
import { CANVAS_ITEM_MENU } from '../useCanvasInteraction'
import { clientStateFor, documentStoreFor } from '@client/document'
import { useCanvasViewStore } from '../context'
import { releaseCanvasFocus } from '../focus'
import { startEdgeResize } from '../edgeResize'
import type { ResizeEdge } from '../parts/resizeEdge'
import type { CanvasViewStore } from '../store'
import { canvasSetting } from '../settings'
import { handToolPanShouldWin } from '../uiState'

export type CanvasItemKind = 'area' | 'note'

interface ItemGestureState {
  /** Items following a move, and the move so far in canvas units. */
  moving: { canvasId: string; areas: ReadonlySet<string>; notes: ReadonlySet<string>; dx: number; dy: number } | null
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

/** The offset a moving item draws with. */
export function useMoveOffset(canvasId: string, kind: CanvasItemKind, id: string): { dx: number; dy: number } | null {
  const follows = (s: ItemGestureState) => {
    const m = s.moving
    return !!m && m.canvasId === canvasId && (kind === 'area' ? m.areas : m.notes).has(id)
  }
  const dx = useItemGesture((s) => follows(s) ? s.moving!.dx : null)
  const dy = useItemGesture((s) => follows(s) ? s.moving!.dy : null)
  return dx === null || dy === null ? null : { dx, dy }
}

/** A left press that moves or resizes an item: never the canvas's own (its
 *  marquee), unless the hand tool pans. Presses on the item's controls and
 *  text are theirs. */
export function pressesItem(e: React.MouseEvent): boolean {
  if (e.button !== 0 || handToolPanShouldWin(e)) return false
  e.stopPropagation()
  return !(e.target as HTMLElement).closest('button, input, textarea')
}

/** Moves an item with the mouse from a press, in canvas units. `snap` is
 *  whether it lands on the grid: the snap setting, off while Alt is held.
 *  `onEnd` runs once, with whether to keep the move: not after a press without
 *  movement (a click), Escape or a window blur, as a panel's drag. */
export function trackMove(
  e: React.MouseEvent,
  zoom: number,
  onMove: (delta: Point, snap: boolean) => void,
  onEnd: (keep: boolean) => void,
): void {
  const startX = e.clientX
  const startY = e.clientY
  let release: (() => void) | null = null
  const move = (ev: MouseEvent) => {
    if (!release && Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return
    release ??= pinDocumentCursor('grabbing', 'canvas-item')
    onMove({ x: (ev.clientX - startX) / zoom, y: (ev.clientY - startY) / zoom }, canvasSetting('snapToGrid') && !ev.altKey)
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
export function moveDelta(origin: Point, delta: Point, snap: boolean): Point {
  if (!snap) return delta
  const to = snapToGrid({ x: origin.x + delta.x, y: origin.y + delta.y })
  return { x: to.x - origin.x, y: to.y - origin.y }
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
 *  focused (9.3 focus flows canvas to client), so a focused terminal does not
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
