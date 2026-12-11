// Who can connect to whom: the one place the relation UI asks. Every entry
// point (the port beside a focused canvas panel, "Connect to…" in the node
// and tab menus, the picker it opens, and the panels a dragged connection can
// drop on) goes through these, so a rule added to the contract
// (`newRelationProblem`) reaches all of them.

import type { PanelRecord } from '@workspace/document/contract'
import { newRelationProblem, takesPartInRelations } from '@workspace/relations/contract'
import { relationTargets } from '@workspace/relations/client'
import { relationRoleOf, relationUiHost, relationsEnabled, useRelationPanelType, useRelationsEnabled } from './host'

const takesPart = (type: string | undefined): boolean => !!type && takesPartInRelations(type, relationRoleOf)

/** Whether a connection can start at `panelId`: relations are on in its
 *  workspace and its type takes part in relations (the surface does not). */
export function canConnectFrom(workspaceId: string, panelId: string): boolean {
  return relationsEnabled(workspaceId) && takesPart(relationUiHost().document(workspaceId)?.getSnapshot().panels[panelId]?.type)
}

/** `canConnectFrom`, re-read as the setting and the document change. */
export function useCanConnectFrom(workspaceId: string, panelId: string | null | undefined): boolean {
  const enabled = useRelationsEnabled(workspaceId)
  const type = useRelationPanelType(workspaceId, panelId ?? '')
  return enabled && !!panelId && takesPart(type)
}

/** Whether a connection from `fromPanelId` may end at `toPanelId`. A pair
 *  that is already connected passes: dropping on it again moves the line's
 *  ends to the sides that now face each other, and points it from
 *  `fromPanelId`. */
export function canConnectTo(workspaceId: string, fromPanelId: string, toPanelId: string): boolean {
  const doc = relationUiHost().document(workspaceId)?.getSnapshot()
  return !!doc && !newRelationProblem(doc, relationRoleOf, fromPanelId, toPanelId)
}

/** The panels "Connect to…" offers: those `canConnectTo` allows that are not
 *  connected yet. */
export function connectTargets(workspaceId: string, fromPanelId: string): PanelRecord[] {
  const doc = relationUiHost().document(workspaceId)?.getSnapshot()
  return doc ? relationTargets(doc, fromPanelId, relationRoleOf) : []
}
