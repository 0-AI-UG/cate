import type { Point } from '@workspace/canvas/contract'
import type { DocBatch, DocChange, PanelRecord, RelationSide, WorkspaceDocument } from '@workspace/document/contract'
import { RELATION_CONTEXT_MODE_FIELD, newRelationProblem, type IsPlaceholderType, type RelationContextMode, type RelationRoleOf } from '../contract'

/** The part of a document mirror the edits use (documentStoreFor fits). */
export interface RelationDocument {
  getSnapshot(): WorkspaceDocument
  propose(change: DocChange | DocBatch): { ok: boolean }
}

/** Connects `fromPanelId` to `toPanelId`. A pair has one relation: when it
 *  is connected already, its sides are updated, and a connection the other
 *  way round is turned to this direction. */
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
  if (existing && existing.fromPanelId !== fromPanelId) {
    const turned = { ...existing, fromPanelId, toPanelId, fromSide, toSide }
    if (!fromSide) delete turned.fromSide
    if (!toSide) delete turned.toSide
    const changes: DocChange[] = [{ kind: 'removeRelation', id: existing.id }, { kind: 'addRelation', relation: turned }]
    return store.propose({ kind: 'batch', changes }).ok ? existing.id : null
  }
  if (existing) {
    if (!fromSide && !toSide) return existing.id
    const patch = { fromSide: fromSide ?? null, toSide: toSide ?? null }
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

/** The panels `sourcePanelId` can connect to: those not connected to it
 *  either way round. */
export function relationTargets(doc: WorkspaceDocument, sourcePanelId: string, roleOf: RelationRoleOf): PanelRecord[] {
  const connected = new Set(Object.values(doc.relations).flatMap((r) =>
    r.fromPanelId === sourcePanelId ? [r.toPanelId] : r.toPanelId === sourcePanelId ? [r.fromPanelId] : []))
  return Object.values(doc.panels).filter((panel) => !connected.has(panel.id) && !newRelationProblem(doc, roleOf, sourcePanelId, panel.id))
}
