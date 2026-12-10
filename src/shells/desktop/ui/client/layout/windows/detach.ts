// Moving a panel into a new detached window: one rule for whether a window
// can open now and one move, used by the "Move Panel into New Window" action
// (palette, menus, a panel's context menu) and by a drag dropped outside the
// window.

import type { Rect } from '@workspace/canvas/contract'
import type { PanelId } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { newId, panelDefaultSize } from '@client/host'
import { windowsPort } from './ports'
import { openWindowAt } from './windowSync'

/** A new window can open now: false while the shell says not (a fullscreen
 *  main window would put it in another Space). */
export function canOpenWindow(): boolean {
  return windowsPort()?.canOpen?.() ?? true
}

/** Where a window opened from a menu goes on this device: just inside this
 *  window, at the panel's default size. */
function besideThisWindow(type: string): Rect {
  return { origin: { x: window.screenX + 60, y: window.screenY + 60 }, size: panelDefaultSize(type) }
}

/** Moves the panel into a new detached window (a placement op every client
 *  sees; a client without `windows` shows it as a stack). `bounds` place the
 *  window on this device (a drag's drop point), else it opens beside this
 *  window. False when no window can open or the move failed. */
export function moveIntoNewWindow(workspaceId: string, panelId: PanelId, bounds?: Rect): boolean {
  const store = documentStoreFor(workspaceId)
  const record = store?.getSnapshot().panels[panelId]
  if (!store || !record || !canOpenWindow()) return false
  const windowId = newId()
  openWindowAt(workspaceId, windowId, bounds ?? besideThisWindow(record.type))
  return store.propose({ kind: 'placePanel', id: panelId, at: { to: 'window', windowId, stackId: newId() } }).ok
}
