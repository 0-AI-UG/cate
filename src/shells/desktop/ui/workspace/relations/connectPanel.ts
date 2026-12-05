// A keyboard-friendly alternative to dragging a connection handle: pick the
// target panel.

import { relationTargets } from '@workspace/relations/client'
import { addRelation } from './actions'
import { relationRoleOf, relationUiHost, relationsEnabled } from './host'
import { relationUiPort } from './port'

export async function connectPanelToExisting(workspaceId: string, sourcePanelId: string): Promise<void> {
  if (!relationsEnabled(workspaceId)) return
  const doc = relationUiHost().document(workspaceId)?.getSnapshot()
  const source = doc?.panels[sourcePanelId]
  if (!doc || !source) return
  const targets = relationTargets(doc, sourcePanelId, relationRoleOf)
  const menu = relationUiPort().showMenu
  if (targets.length === 0) {
    await menu([{ label: 'No panels available to connect', enabled: false }])
    return
  }

  const targetChoice = await menu(targets.map((panel) => ({ id: `target:${panel.id}`, label: `${panel.title}: ${panel.type}` })))
  const target = targetChoice?.startsWith('target:') ? doc.panels[targetChoice.slice('target:'.length)] : undefined
  if (!target) return

  addRelation(workspaceId, sourcePanelId, target.id)
}
