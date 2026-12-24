// Live state of a canvas item's gesture on this client (an area, a note, a
// skill): what moves and by how much (`startMove`), a rect being resized, and the item whose text is being edited. Moves
// and resizes show here every frame and reach the document as one op at the
// end.

import { useEffect, useRef } from 'react'
import { create } from 'zustand'
import type { MenuAnchor } from '@kernel/interaction/contract'
import type { Rect, Size } from '@workspace/canvas/contract'
import { clientStateFor, documentStoreFor } from '@client/document'
import { itemKey, movedRect, type CanvasItemKind, type CanvasItemRef } from '@workspace/document/contract'
import { useCanvasViewStore } from '../context'
import { releaseCanvasFocus } from '../focus'
import { startEdgeResize } from '../edgeResize'
import type { ResizeEdge } from '../parts/resizeEdge'
import type { CanvasViewStore } from '../store'
import { handToolPanShouldWin } from '../uiState'
import { ITEM_KINDS } from './itemKinds'

/** Sent to a `[data-canvas-item]` element (an area header, a note, a skill)
 *  that was right-clicked without dragging. */
export const CANVAS_ITEM_MENU = 'cate:canvas-item-menu'

interface ItemGestureState {
  /** The items following a move (`itemKey`), and the move so far in canvas
   *  units. */
  moving: { canvasId: string; items: ReadonlySet<string>; dx: number; dy: number } | null
  resizing: { canvasId: string; kind: CanvasItemKind; id: string; rect: Rect } | null
  /** The item whose text (an area's title, a note's text) is being edited. */
  editing: CanvasItemRef | null
  setEditing(editing: CanvasItemRef | null): void
}

export const useItemGesture = create<ItemGestureState>((set) => ({
  moving: null,
  resizing: null,
  editing: null,
  setEditing: (editing) => set({ editing }),
}))

/** Starts editing an item's text; false for a kind that has none. */
export function editItem({ kind, id }: CanvasItemRef): boolean {
  if (!ITEM_KINDS[kind].hasText) return false
  useItemGesture.getState().setEditing({ kind, id })
  return true
}

/** Where an item at `rect` shows while a gesture moves or resizes it. */
export function liveItemRect({ moving, resizing }: Pick<ItemGestureState, 'moving' | 'resizing'>, canvasId: string, kind: CanvasItemKind, id: string, rect: Rect): Rect {
  if (resizing?.kind === kind && resizing.id === id) return resizing.rect
  if (moving?.canvasId !== canvasId || !moving.items.has(itemKey(kind, id))) return rect
  return movedRect(rect, { x: moving.dx, y: moving.dy })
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
  store.getState().stopCamera()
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
