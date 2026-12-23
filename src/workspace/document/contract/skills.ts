// Skills on a canvas: one item holds one skill or a list of
// them, its size follows how many, and the changes that join two items into a
// list and take a skill out of one. Pure.

import { snapToGrid, type Point, type Rect, type Size } from '@workspace/canvas/contract'
import { findItem, removeItemChange } from './items'
import type { DocChange } from './ops'
import { relationPairKey } from './relations'
import type { CanvasId, CanvasSkillId, RelationEnd, WorkspaceDocument } from './schema'

/** The size of an item with one skill, in canvas units. */
export const SKILL_SIZE = { width: 240, height: 40 }
/** The header of a list, each skill in it, and the room under the last. */
export const SKILL_LIST = { header: 34, row: 30, foot: 6 }

/** The size of an item with `count` skills. The document keeps every item at
 *  it (`applyOp`). */
export function skillSize(count: number): Size {
  return count < 2 ? SKILL_SIZE : { width: SKILL_SIZE.width, height: SKILL_LIST.header + count * SKILL_LIST.row + SKILL_LIST.foot }
}

/** Where a new skill goes: its top-left at `point`. */
export function newSkillRect(point: Point): Rect {
  return { origin: snapToGrid(point), size: SKILL_SIZE }
}

/** Every item of the workspace's canvases that holds the skill `name`. */
export function skillPlacements(doc: WorkspaceDocument, name: string): Array<{ canvasId: CanvasId; id: CanvasSkillId }> {
  return Object.values(doc.canvases).flatMap((canvas) =>
    Object.values(canvas.skills).filter((skill) => skill.names.includes(name)).map(({ id }) => ({ canvasId: canvas.id, id })))
}

/** The changes that add skills to an item; none for those it has. */
export function addSkillNames(doc: WorkspaceDocument, id: CanvasSkillId, names: readonly string[]): DocChange[] {
  const into = findItem(doc, 'skill', id)
  const added = names.filter((name) => into && !into.item.names.includes(name))
  return into && added.length ? [{ kind: 'updateSkill', canvasId: into.canvasId, id, patch: { names: [...into.item.names, ...added] } }] : []
}

/** The changes that take a skill out of an item. The last one takes the item,
 *  and its lines, with it. */
export function takeSkillOut(doc: WorkspaceDocument, id: CanvasSkillId, name: string): DocChange[] {
  const from = findItem(doc, 'skill', id)
  if (!from?.item.names.includes(name)) return []
  const names = from.item.names.filter((other) => other !== name)
  return [names.length ? { kind: 'updateSkill', canvasId: from.canvasId, id, patch: { names } } : removeItemChange(from.canvasId, 'skill', id)]
}

/** The changes that join the item `id` into the item `into`: one list, which
 *  gives its skills to everything either gave them to. */
export function mergeSkills(doc: WorkspaceDocument, id: CanvasSkillId, into: CanvasSkillId): DocChange[] {
  const moved = findItem(doc, 'skill', id)
  if (!moved || id === into || !findItem(doc, 'skill', into)) return []
  const from: RelationEnd = { kind: 'skill', id: into }
  const relations = Object.values(doc.relations)
  const pairs = new Set(relations.map(relationPairKey))
  return [
    ...addSkillNames(doc, into, moved.item.names),
    // Its lines go with it, then come back from the list.
    removeItemChange(moved.canvasId, 'skill', id),
    ...relations.flatMap(({ id: relationId, from: end, to, toSide }): DocChange[] =>
      end.kind === 'skill' && end.id === id && !pairs.has(relationPairKey({ from, to }))
        ? [{ kind: 'addRelation', relation: { id: relationId, from, to, ...(toSide ? { toSide } : {}) } }]
        : []),
  ]
}
