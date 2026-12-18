// What a canvas holds besides its nodes (architecture 9.3): areas, notes and
// skills.
// They are records with a rect, not panels. Code that treats every kind alike
// goes through here; `CanvasItems` (the schema) lists the kinds, and whatever
// a new one lacks here is a compile error.

import type { Rect } from '@workspace/canvas/contract'
import type { DocChange } from './ops'
import type { CanvasId, CanvasItem, CanvasItemKind, CanvasItems, CanvasModel, WorkspaceDocument } from './schema'

/** Where a canvas keeps each kind. */
export const CANVAS_ITEM_KEYS = { area: 'areas', note: 'notes', skill: 'skills' } as const satisfies
  Record<CanvasItemKind, Exclude<keyof CanvasModel, 'id' | 'nodes'>>

export const CANVAS_ITEM_KINDS = Object.keys(CANVAS_ITEM_KEYS) as CanvasItemKind[]

/** A canvas's items of one kind, by id. */
export function itemsOf<K extends CanvasItemKind>(canvas: CanvasModel, kind: K): Record<string, CanvasItems[K]> {
  return canvas[CANVAS_ITEM_KEYS[kind]] as Record<string, CanvasItems[K]>
}

/** Every item of a canvas, kind by kind. */
export function canvasItems(canvas: CanvasModel): CanvasItem[] {
  return CANVAS_ITEM_KINDS.flatMap((kind) => Object.values(itemsOf(canvas, kind)).map((item) => ({ kind, item }) as CanvasItem))
}

/** An item by id, on whichever canvas holds it. */
export function findItem<K extends CanvasItemKind>(doc: Pick<WorkspaceDocument, 'canvases'>, kind: K, id: string): { canvasId: CanvasId; item: CanvasItems[K] } | null {
  for (const canvas of Object.values(doc.canvases)) {
    const item = itemsOf(canvas, kind)[id]
    if (item) return { canvasId: canvas.id, item }
  }
  return null
}

/** The change that adds an item. */
export function addItemChange(canvasId: CanvasId, added: CanvasItem): DocChange {
  switch (added.kind) {
    case 'area': return { kind: 'addArea', canvasId, area: added.item }
    case 'note': return { kind: 'addNote', canvasId, note: added.item }
    case 'skill': return { kind: 'addSkill', canvasId, skill: added.item }
  }
}

/** The change that moves or resizes an item. */
export function itemRectChange(canvasId: CanvasId, kind: CanvasItemKind, id: string, rect: Rect): DocChange {
  switch (kind) {
    case 'area': return { kind: 'updateArea', canvasId, id, patch: { rect } }
    case 'note': return { kind: 'updateNote', canvasId, id, patch: { rect } }
    case 'skill': return { kind: 'updateSkill', canvasId, id, patch: { rect } }
  }
}
