// "Connect to": the panels a panel can connect to, as a submenu of its panel
// menu and as the menu a click on its port opens. The keyboard-friendly
// alternative to dragging a connection. Offered only when there is a panel to
// connect to.

import type { ContextMenuItem, MenuAnchor } from '@kernel/interaction/contract'
import { addRelation } from './actions'
import { relationUiPort } from './port'
import { canConnectFrom, connectTargets } from './rules'

const TARGET = 'connect:'

/** The panels `sourcePanelId` can connect to, as menu rows. */
function targetItems(workspaceId: string, sourcePanelId: string): ContextMenuItem[] {
  if (!canConnectFrom(workspaceId, sourcePanelId)) return []
  return connectTargets(workspaceId, sourcePanelId).map((panel) => ({ id: `${TARGET}${panel.id}`, label: panel.title }))
}

/** "Connect to" with the targets as its submenu; none without targets. */
export function connectMenuItems(workspaceId: string, sourcePanelId: string): ContextMenuItem[] {
  const submenu = targetItems(workspaceId, sourcePanelId)
  return submenu.length > 0 ? [{ label: 'Connect to', submenu }] : []
}

/** Connects to a picked row of `connectMenuItems`; false for any other id. */
export function runConnectMenuItem(workspaceId: string, sourcePanelId: string, id: string): boolean {
  if (!id.startsWith(TARGET)) return false
  addRelation(workspaceId, sourcePanelId, id.slice(TARGET.length))
  return true
}

/** Whether a click on the port has anything to offer. */
export function hasConnectTargets(workspaceId: string, sourcePanelId: string): boolean {
  return targetItems(workspaceId, sourcePanelId).length > 0
}

/** The targets as a menu under `anchor` (the port); connects to the pick. */
export async function connectPanelToExisting(workspaceId: string, sourcePanelId: string, anchor?: MenuAnchor): Promise<void> {
  const items = targetItems(workspaceId, sourcePanelId)
  if (items.length === 0) return
  const id = await relationUiPort().showMenu(items, { anchor })
  if (id) runConnectMenuItem(workspaceId, sourcePanelId, id)
}
