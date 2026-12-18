// Moving a canvas panel into the dock: it goes into the window of the canvas
// panel showing its canvas (one `placePanel` op), and on this client right
// after that canvas panel, in its stack, shown and focused.

import { dockTargetOf, type PanelId } from '@workspace/document/contract'
import { documentStoreFor, windowLayoutsFor } from '@client/document'
import { activatePanel } from './focus'

/** The panel sits on a canvas whose canvas panel is in a window. */
export function canMoveIntoDock(workspaceId: string, panelId: PanelId): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  return !!doc && !!dockTargetOf(doc, panelId)
}

export function moveIntoDock(workspaceId: string, panelId: PanelId): boolean {
  const store = documentStoreFor(workspaceId)
  const target = store ? dockTargetOf(store.getSnapshot(), panelId) : null
  if (!store || !target) return false
  windowLayoutsFor(workspaceId)?.place(target.windowId, panelId, { to: 'after', panelId: target.after })
  store.propose({ kind: 'placePanel', id: panelId, at: { to: 'window', windowId: target.windowId } })
  activatePanel(workspaceId, panelId)
  return true
}
