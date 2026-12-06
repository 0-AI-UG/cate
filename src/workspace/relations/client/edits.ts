import type { Point } from '@workspace/canvas/contract'
import type { DocBatch, DocChange, PanelRecord, RelationSide, WorkspaceDocument } from '@workspace/document/contract'
import { RELATION_CONTEXT_MODE_FIELD, connectedPanelIds, newRelationProblem, type IsPlaceholderType, type RelationContextMode, type RelationRoleOf } from '../contract'

/** The part of a document mirror the edits use (documentStoreFor fits). */
export interface RelationDocument {
  getSnapshot(): WorkspaceDocument
  propose(change: DocChange | DocBatch): { ok: boolean }
}

/** Connects the pair or updates the sides of an existing connection. */
export function addRelation(
  store: RelationDocument,
  roleOf: RelationRoleOf,
  fromPanelId: string,
  toPanelId: string,
  fromSide?: RelationSide,
  toSide?: RelationSide,
  isPlaceholder?: IsPlaceholderType,
): string | null {
  const doc = store.getSnapshot()
  if (newRelationProblem(doc, roleOf, fromPanelId, toPanelId, isPlaceholder)) return null
  const existing = Object.values(doc.relations).find((r) =>
    (r.fromPanelId === fromPanelId && r.toPanelId === toPanelId)
    || (r.fromPanelId === toPanelId && r.toPanelId === fromPanelId))
  if (existing) {
    if (!fromSide && !toSide) return existing.id
    const reversed = existing.fromPanelId !== fromPanelId
    const patch = {
      fromSide: (reversed ? toSide : fromSide) ?? null,
      toSide: (reversed ? fromSide : toSide) ?? null,
    }
    return store.propose({ kind: 'updateRelation', id: existing.id, patch }).ok ? existing.id : null
  }
  const id = globalThis.crypto.randomUUID()
  const relation = { id, fromPanelId, toPanelId, ...(fromSide ? { fromSide } : {}), ...(toSide ? { toSide } : {}) }
  return store.propose({ kind: 'addRelation', relation }).ok ? id : null
}

export function moveRelation(store: RelationDocument, relationId: string, waypoint: Point): void {
  store.propose({ kind: 'updateRelation', id: relationId, patch: { waypoint } })
}

export function removeRelation(store: RelationDocument, relationId: string): boolean {
  return store.propose({ kind: 'removeRelation', id: relationId }).ok
}

/** Removes every connection between the two panels. */
export function disconnectPanels(store: RelationDocument, panelId: string, otherId: string): void {
  for (const relation of Object.values(store.getSnapshot().relations)) {
    const between = (relation.fromPanelId === panelId && relation.toPanelId === otherId)
      || (relation.fromPanelId === otherId && relation.toPanelId === panelId)
    if (between) store.propose({ kind: 'removeRelation', id: relation.id })
  }
}

export function setRelationContextMode(store: RelationDocument, panelId: string, mode: RelationContextMode): boolean {
  return store.propose({ kind: 'updatePanel', id: panelId, patch: { fields: { [RELATION_CONTEXT_MODE_FIELD]: mode } } }).ok
}

export function relationTargets(doc: WorkspaceDocument, sourcePanelId: string, roleOf: RelationRoleOf): PanelRecord[] {
  const connected = new Set(connectedPanelIds(sourcePanelId, Object.values(doc.relations)))
  return Object.values(doc.panels).filter((panel) => !connected.has(panel.id) && !newRelationProblem(doc, roleOf, sourcePanelId, panel.id))
}
