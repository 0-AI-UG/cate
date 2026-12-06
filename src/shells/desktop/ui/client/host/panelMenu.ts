// Shows a panel's context menu (client/host's `panelMenuItems`; the menu
// shows each action item's current key) and runs the pick. The dock's tabs and the
// sidebar's panel rows both open it.

import type { ContextMenuItem } from '@kernel/interaction/contract'
import { clientUi } from '@kernel/interaction'
import type { PanelId } from '@workspace/document/contract'
import { panelMenuItems, runPanelMenuItem } from '@client/host'

/** Shows the panel's menu with the surface's `extra` groups last. Resolves
 *  with a picked `extra` id for the surface to run, else null (dismissed, or
 *  a panel item that ran). `rename` edits the title in place on the surface. */
export async function showPanelMenu(
  workspaceId: string,
  panelId: PanelId,
  options: { extra?: readonly ContextMenuItem[][]; rename?: () => void } = {},
): Promise<string | null> {
  const items = panelMenuItems(workspaceId, panelId, options.extra)
  if (items.length === 0) return null
  const id = await clientUi().showContextMenu(items)
  if (!id || await runPanelMenuItem(workspaceId, panelId, id, { rename: options.rename })) return null
  return id
}
