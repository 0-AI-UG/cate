// Closing a detached window removes its panels (`closeWindow`), so the view
// asks first, as every close does.

import { MAIN_WINDOW, type WindowId } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { askClose, sendClose } from '@client/host'

/** Resolves true once the window's close went to the runtime. */
export async function closeDetachedWindow(workspaceId: string, windowId: WindowId): Promise<boolean> {
  const store = documentStoreFor(workspaceId)
  const window = store?.getSnapshot().windows[windowId]
  if (!store || !window || windowId === MAIN_WINDOW) return false
  const agreed = window.panels.length > 0
    ? await askClose(workspaceId, { ids: window.panels, what: 'this window' })
    : { moves: [], discard: [] }
  if (!agreed || !store.getSnapshot().windows[windowId]) return false
  const { moves, discard } = agreed
  return sendClose(store, [...moves, { kind: 'closeWindow', windowId, ...(discard.length ? { discard } : {}) }])
}
