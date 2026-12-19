// What a canvas holds besides its nodes (architecture 9.3): areas, notes and
// skills.
// They are records with a rect, not panels. Code that treats every kind alike
// goes through here; `CanvasItems` (the schema) lists the kinds, and whatever
// a new one lacks here is a compile error.

import type { Box, CanvasSpace, Rect } from '@workspace/canvas/contract'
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

/** The change that removes an item. */
export function removeItemChange(canvasId: CanvasId, kind: CanvasItemKind, id: string): DocChange {
  switch (kind) {
    case 'area': return { kind: 'removeArea', canvasId, id }
    case 'note': return { kind: 'removeNote', canvasId, id }
    case 'skill': return { kind: 'removeSkill', canvasId, id }
  }
}

/** How each kind takes part in placement (`CanvasSpace`). */
const ITEM_SPACE = { area: 'regions', note: 'solids', skill: 'solids' } as const satisfies
  Record<CanvasItemKind, Exclude<keyof CanvasSpace, 'nodes'>>

/** What a canvas holds, for placing something new on it: the one way every
 *  placement learns of it, so none forgets the items. `nodes` are the canvas's
 *  own unless the caller draws others (a node on its way out). */
export function canvasSpace(canvas: CanvasModel, nodes: Readonly<Record<string, Box>> = canvas.nodes): CanvasSpace {
  const space = { nodes, solids: [] as Rect[], regions: [] as Rect[] }
  for (const { kind, item } of canvasItems(canvas)) space[ITEM_SPACE[kind]].push(item.rect)
  return space
}

/** Every place the workspace's canvases hold the skill `name`. */
export function skillPlacements(doc: WorkspaceDocument, name: string): Array<{ canvasId: CanvasId; id: string }> {
  return Object.values(doc.canvases).flatMap((canvas) =>
    Object.values(canvas.skills).filter((skill) => skill.name === name).map(({ id }) => ({ canvasId: canvas.id, id })))
}
