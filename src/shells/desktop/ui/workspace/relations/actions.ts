import type { Point } from '@workspace/canvas/contract'
import type { RelationEnd, RelationSide } from '@workspace/document/contract'
import type { RelationContextMode } from '@workspace/relations/contract'
import * as edits from '@workspace/relations/client'
import { relationRoleOf, relationUiHost } from './host'

/** Connects two ends the way context flows between them; the placeholder may
 *  be one of them. */
export function connect(workspaceId: string, a: RelationEnd, b: RelationEnd, sides?: { a: RelationSide; b: RelationSide }): string | null {
  const host = relationUiHost()
  const store = host.document(workspaceId)
  return store ? edits.connect(store, relationRoleOf, a, b, sides, (type) => type === host.placeholder()?.type) : null
}

export function moveRelation(workspaceId: string, relationId: string, waypoint: Point): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.moveRelation(store, relationId, waypoint)
}

export function removeRelation(workspaceId: string, relationId: string): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.removeRelation(store, relationId)
}

export function disconnectSource(workspaceId: string, panelId: string, source: RelationEnd): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.disconnectSource(store, panelId, source)
}

export function setRelationContextMode(workspaceId: string, panelId: string, mode: RelationContextMode): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.setRelationContextMode(store, panelId, mode)
}
