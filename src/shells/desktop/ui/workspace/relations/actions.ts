import type { Point } from '@workspace/canvas/contract'
import type { RelationSide } from '@workspace/document/contract'
import type { RelationContextMode } from '@workspace/relations/contract'
import * as edits from '@workspace/relations/client'
import { relationRoleOf, relationUiHost } from './host'

export function addRelation(workspaceId: string, fromPanelId: string, toPanelId: string, fromSide?: RelationSide, toSide?: RelationSide): string | null {
  const store = relationUiHost().document(workspaceId)
  return store ? edits.addRelation(store, relationRoleOf, fromPanelId, toPanelId, fromSide, toSide) : null
}

export function addPlaceholderRelation(workspaceId: string, fromPanelId: string, placeholderId: string, fromSide: RelationSide, toSide: RelationSide): void {
  const host = relationUiHost()
  const store = host.document(workspaceId)
  if (store) edits.addRelation(store, relationRoleOf, fromPanelId, placeholderId, fromSide, toSide,
    (type) => type === host.placeholder()?.type)
}

export function moveRelation(workspaceId: string, relationId: string, waypoint: Point): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.moveRelation(store, relationId, waypoint)
}

export function removeRelation(workspaceId: string, relationId: string): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.removeRelation(store, relationId)
}

export function disconnectPanels(workspaceId: string, panelId: string, otherId: string): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.disconnectPanels(store, panelId, otherId)
}

export function setRelationContextMode(workspaceId: string, panelId: string, mode: RelationContextMode): void {
  const store = relationUiHost().document(workspaceId)
  if (store) edits.setRelationContextMode(store, panelId, mode)
}
