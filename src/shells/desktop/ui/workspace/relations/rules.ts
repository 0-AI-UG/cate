// Who can connect to whom: the one place the relation UI asks. Every entry
// point (the port beside a focused canvas panel, the ports of notes, skills and areas,
// "Connect to" in the node and tab menus, and what a dragged connection can
// drop on) goes through these, so a rule added to the contract
// (`relationBetween`) reaches all of them.

import type { RelationEnd } from '@workspace/document/contract'
import { relationBetween, takesPartInRelations } from '@workspace/relations/contract'
import { relationTargets, type RelationTarget } from '@workspace/relations/client'
import { relationRoleOf, relationUiHost, relationsEnabled, useRelationPanelType, useRelationsEnabled } from './host'

const takesPart = (type: string | undefined): boolean => !!type && takesPartInRelations(type, relationRoleOf)

/** Whether a connection can start at `panelId`: relations are on in its
 *  workspace and its type takes part in relations (the surface does not).
 *  Re-read as the setting and the document change. */
export function useCanConnectFrom(workspaceId: string, panelId: string | null | undefined): boolean {
  const enabled = useRelationsEnabled(workspaceId)
  const type = useRelationPanelType(workspaceId, panelId ?? '')
  return enabled && !!panelId && takesPart(type)
}

/** Whether a connection may be drawn between `a` and `b`, whichever way its
 *  context flows. Ends already connected pass: dropping on one again moves
 *  the line to the sides that now face each other. */
export function canConnect(workspaceId: string, a: RelationEnd, b: RelationEnd): boolean {
  const doc = relationUiHost().document(workspaceId)?.getSnapshot()
  return !!doc && relationBetween(doc, relationRoleOf, a, b) !== null
}

/** What "Connect to" offers for `end`: those it can be connected to
 *  that are not connected yet. */
export function connectTargets(workspaceId: string, end: RelationEnd): RelationTarget[] {
  const doc = relationUiHost().document(workspaceId)?.getSnapshot()
  return doc && relationsEnabled(workspaceId) ? relationTargets(doc, end, relationRoleOf) : []
}
