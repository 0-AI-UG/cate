// "Connect to": the panels a panel, note or area port can connect to, as a
// submenu of a panel's menu and as the menu a click on a port opens. The
// keyboard-friendly alternative to dragging a connection. Offered only when
// there is a panel to connect to.

import type { ContextMenuItem, MenuAnchor } from '@kernel/interaction/contract'
import { panelEnd, type RelationEnd } from '@workspace/document/contract'
import { connect } from './actions'
import { relationUiPort } from './port'
import { connectTargets } from './rules'

const TARGET = 'connect:'

/** The panels `end` can connect to, as menu rows. */
function targetItems(workspaceId: string, end: RelationEnd): ContextMenuItem[] {
  return connectTargets(workspaceId, end).map((panel) => ({ id: `${TARGET}${panel.id}`, label: panel.title }))
}

/** "Connect to" with the targets as its submenu; none without targets. */
export function connectMenuItems(workspaceId: string, end: RelationEnd): ContextMenuItem[] {
  const submenu = targetItems(workspaceId, end)
  return submenu.length > 0 ? [{ label: 'Connect to', submenu }] : []
}

/** Connects to a picked row of `connectMenuItems`; false for any other id. */
export function runConnectMenuItem(workspaceId: string, end: RelationEnd, id: string): boolean {
  if (!id.startsWith(TARGET)) return false
  connect(workspaceId, end, panelEnd(id.slice(TARGET.length)))
  return true
}

/** Whether a click on the port has anything to offer. */
export function hasConnectTargets(workspaceId: string, end: RelationEnd): boolean {
  return connectTargets(workspaceId, end).length > 0
}

/** The targets as a menu under `anchor` (the port); connects to the pick. */
export async function connectToExisting(workspaceId: string, end: RelationEnd, anchor?: MenuAnchor): Promise<void> {
  const items = targetItems(workspaceId, end)
  if (items.length === 0) return
  const id = await relationUiPort().showMenu(items, { anchor })
  if (id) runConnectMenuItem(workspaceId, end, id)
}
