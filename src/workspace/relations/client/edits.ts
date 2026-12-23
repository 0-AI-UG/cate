import type { Point } from '@workspace/canvas/contract'
import { panelEnd, relationEndKey, relationPairKey, sameRelationEnd, type DocBatch, type DocChange, type Relation, type RelationEnd, type RelationSide, type WorkspaceDocument } from '@workspace/document/contract'
import { RELATION_CONTEXT_MODE_FIELD, relationBetween, type IsPlaceholderType, type RelationContextMode, type RelationRoleOf } from '../contract'

/** The part of a document mirror the edits use (documentStoreFor fits). */
export interface RelationDocument {
  getSnapshot(): WorkspaceDocument
  propose(change: DocChange | DocBatch): { ok: boolean }
}

/** Connects two ends the way context flows between them (`relationBetween`).
 *  `sides`: the sides of `a` and `b` that face each other; ends connected
 *  already move there. Answers with the relation's id, or null. */
export function connect(
  store: RelationDocument,
  roleOf: RelationRoleOf,
  a: RelationEnd,
  b: RelationEnd,
  sides?: { a: RelationSide; b: RelationSide },
  isPlaceholder?: IsPlaceholderType,
): string | null {
  const doc = store.getSnapshot()
  const ends = relationBetween(doc, roleOf, a, b, isPlaceholder)
  if (!ends) return null
  const turned = sameRelationEnd(ends.from, b)
  // An area's port has its own side.
  const facing = sides && {
    ...(ends.from.kind === 'area' ? {} : { fromSide: turned ? sides.b : sides.a }),
    ...(ends.to.kind === 'area' ? {} : { toSide: turned ? sides.a : sides.b }),
  }
  const pair = relationPairKey(ends)
  const existing = Object.values(doc.relations).find((relation) => relationPairKey(relation) === pair)
  if (existing) {
    return !facing || store.propose({ kind: 'updateRelation', id: existing.id, patch: facing }).ok ? existing.id : null
  }
  const relation: Relation = { id: globalThis.crypto.randomUUID(), ...ends, ...facing }
  return store.propose({ kind: 'addRelation', relation }).ok ? relation.id : null
}

export function moveRelation(store: RelationDocument, relationId: string, waypoint: Point): void {
  store.propose({ kind: 'updateRelation', id: relationId, patch: { waypoint } })
}

export function removeRelation(store: RelationDocument, relationId: string): boolean {
  return store.propose({ kind: 'removeRelation', id: relationId }).ok
}

/** Removes the line from `source` into a panel. */
export function disconnectSource(store: RelationDocument, panelId: string, source: RelationEnd): boolean {
  const pair = relationPairKey({ from: source, to: panelEnd(panelId) })
  const relation = Object.values(store.getSnapshot().relations).find((r) => relationPairKey(r) === pair)
  return !!relation && removeRelation(store, relation.id)
}

export function setRelationContextMode(store: RelationDocument, panelId: string, mode: RelationContextMode): boolean {
  return store.propose({ kind: 'updatePanel', id: panelId, patch: { fields: { [RELATION_CONTEXT_MODE_FIELD]: mode } } }).ok
}

/** What a menu can offer to connect `end` to: a panel, or a skill placed on
 *  a canvas. */
export interface RelationTarget {
  end: RelationEnd
  label: string
}

/** The panels and skills `end` can still be connected to. Skills placed more
 *  than once are offered once, and not while `end` has them. */
export function relationTargets(doc: WorkspaceDocument, end: RelationEnd, roleOf: RelationRoleOf): RelationTarget[] {
  const key = relationEndKey(end)
  const connected = new Set(Object.values(doc.relations).flatMap((r) =>
    relationEndKey(r.from) === key ? [relationEndKey(r.to)] : relationEndKey(r.to) === key ? [relationEndKey(r.from)] : []))
  const free = (other: RelationEnd) => !connected.has(relationEndKey(other)) && relationBetween(doc, roleOf, end, other) !== null
  const skills = Object.values(doc.canvases).flatMap((canvas) => Object.values(canvas.skills))
  const offered = new Set(skills.filter(({ id }) => connected.has(relationEndKey({ kind: 'skill', id }))).flatMap(({ names }) => names))
  return [
    ...Object.values(doc.panels).map(({ id, title }) => ({ end: panelEnd(id), label: title })).filter((target) => free(target.end)),
    ...skills.flatMap(({ id, names }): RelationTarget[] => {
      const other: RelationEnd = { kind: 'skill', id }
      if (names.every((name) => offered.has(name)) || !free(other)) return []
      for (const name of names) offered.add(name)
      return [{ end: other, label: `${names.length > 1 ? 'Skills' : 'Skill'} ${names.join(', ')}` }]
    }),
  ]
}
