// Closing a detached window removes its panels (`closeWindow`), so the view
// asks first: the bulk-close question for the window, then each panel's
// close guard.

import { MAIN_WINDOW, panelsInWindow, type WindowId } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { confirmBulkClose, confirmClose } from '@client/host'

/** Resolves true once the window's close went to the runtime. */
export async function closeDetachedWindow(workspaceId: string, windowId: WindowId): Promise<boolean> {
  const store = documentStoreFor(workspaceId)
  const doc = store?.getSnapshot()
  if (!store || !doc?.windows[windowId] || windowId === MAIN_WINDOW) return false
  const panels = panelsInWindow(doc, windowId)
  let discard: string[] = []
  if (panels.length > 0) {
    if (!(await confirmBulkClose(panels.length, 'this window'))) return false
    const confirmed = await confirmClose(workspaceId, panels)
    if (!confirmed) return false
    discard = confirmed.discard
  }
  if (!store.getSnapshot().windows[windowId]) return false
  return store.propose({ kind: 'closeWindow', windowId, ...(discard.length ? { discard } : {}) }).ok
}
