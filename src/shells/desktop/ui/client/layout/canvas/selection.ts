// What is selected on a canvas: nodes and items (areas, notes, skills)
// together, plus an `active` flag for the nodes. The active (keyboard focused)
// node is derived: the lead (last) node, and only while the selection is
// active. So the drawn set (rings and the halo), the moved set and the deleted
// set are the same thing.
//
//   nothing                          nothing selected
//   node A, active false             A selected (ring)
//   node A, active true              A selected and active (halo, keyboard)
//   nodes A, B, note N, active false three rings, none active
//
// Only single-node operations (click, focusNode, focusAndCenter) activate.

import { rectContains, rectsOverlap, type Rect } from '@workspace/canvas/contract'
import { canvasItems, isRegionKind, type CanvasItemRef, type CanvasModel, type CanvasThings, type NodeId } from '@workspace/document/contract'

export interface SelectionState {
  selection: readonly NodeId[]
  selectedItems: readonly CanvasItemRef[]
  selectionActive: boolean
}

export function focusedNodeId(s: Pick<SelectionState, 'selection' | 'selectionActive'>): NodeId | null {
  return s.selectionActive && s.selection.length > 0 ? s.selection[s.selection.length - 1] : null
}

export const sameItem = (a: CanvasItemRef, b: CanvasItemRef): boolean => a.kind === b.kind && a.id === b.id

/** Whether a node (by id) or an item is selected. */
export function isSelected(s: Pick<SelectionState, 'selection' | 'selectedItems'>, thing: NodeId | CanvasItemRef): boolean {
  return typeof thing === 'string' ? s.selection.includes(thing) : s.selectedItems.some((item) => sameItem(item, thing))
}

/** How many nodes and items are selected. */
export function selectionSize(s: Pick<SelectionState, 'selection' | 'selectedItems'>): number {
  return s.selection.length + s.selectedItems.length
}

/** A press on `thing` starts a group move when it is part of a real
 *  multi-selection. The drag and the node's focus guard must agree, or the
 *  press collapses the selection before the drag reads it. */
export function isGroupMember(s: Pick<SelectionState, 'selection' | 'selectedItems'>, thing: NodeId | CanvasItemRef): boolean {
  return selectionSize(s) > 1 && isSelected(s, thing)
}

/** The selected item while nothing else is selected. */
export function soleSelectedItem(s: Pick<SelectionState, 'selection' | 'selectedItems'>): CanvasItemRef | null {
  return selectionSize(s) === 1 ? s.selectedItems[0] ?? null : null
}

/** `id` appended as the lead, deduped, the rest in order. */
export function withLead(selection: readonly NodeId[], id: NodeId): NodeId[] {
  const next = selection.filter((x) => x !== id)
  next.push(id)
  return next
}

/** What a selection window drawn at `rect` selects: all it touches, but an area
 *  only when it holds it whole, since a window is often drawn inside one. */
export function thingsInWindow(rect: Rect, nodes: readonly { id: NodeId; rect: Rect }[], canvas: CanvasModel | undefined): CanvasThings {
  return {
    nodes: nodes.filter((node) => rectsOverlap(rect, node.rect)).map((node) => node.id),
    items: (canvas ? canvasItems(canvas) : [])
      .filter(({ kind, item }) => (isRegionKind(kind) ? rectContains(rect, item.rect) : rectsOverlap(rect, item.rect)))
      .map(({ kind, item }) => ({ kind, id: item.id })),
  }
}
