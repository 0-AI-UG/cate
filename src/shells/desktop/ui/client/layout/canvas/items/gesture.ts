// Live state of an area or note gesture on this client: what moves and by how
// much, a rect being resized, and the item whose text is being edited. Moves
// and resizes show here every frame and reach the document as one op at the
// end (architecture 13.5).

import { useEffect, useRef } from 'react'
import { create } from 'zustand'
import { snapScalar, CANVAS_GRID_SIZE, type Rect } from '@workspace/canvas/contract'
import { pinDocumentCursor } from '../../drag'
import { CANVAS_ITEM_MENU } from '../useCanvasInteraction'
import { clientStateFor, documentStoreFor } from '@client/document'
import { useCanvasViewStore } from '../context'
import { releaseCanvasFocus } from '../focus'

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

/** Tracks a left-button drag from `e`, in canvas units at `zoom`, snapped to
 *  the grid. `onMove` runs each frame the pointer moved; `onEnd` once, with
 *  whether it moved at all (a press without movement is a click). */
export function trackDrag(
  e: React.PointerEvent,
  zoom: number,
  cursor: string,
  onMove: (dx: number, dy: number) => void,
  onEnd: (dx: number, dy: number, moved: boolean) => void,
): void {
  const startX = e.clientX
  const startY = e.clientY
  let moved = false
  let release: (() => void) | null = null
  let last = { dx: 0, dy: 0 }
  const delta = (ev: PointerEvent) => ({
    dx: snapScalar((ev.clientX - startX) / zoom, CANVAS_GRID_SIZE),
    dy: snapScalar((ev.clientY - startY) / zoom, CANVAS_GRID_SIZE),
  })
  const move = (ev: PointerEvent) => {
    if (!moved && Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return
    if (!moved) release = pinDocumentCursor(cursor, 'canvas-item')
    moved = true
    last = delta(ev)
    onMove(last.dx, last.dy)
  }
  const end = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', end)
    window.removeEventListener('pointercancel', end)
    release?.()
    onEnd(last.dx, last.dy, moved)
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', end)
  window.addEventListener('pointercancel', end)
}

/** A rect resized from its bottom-right corner, never below `min`. */
export function resizedRect(rect: Rect, dx: number, dy: number, min: { width: number; height: number }): Rect {
  return {
    origin: rect.origin,
    size: { width: Math.max(min.width, rect.size.width + dx), height: Math.max(min.height, rect.size.height + dy) },
  }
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
export function useItemMenu<T extends HTMLElement>(show: () => void | Promise<void>): React.RefObject<T> {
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
