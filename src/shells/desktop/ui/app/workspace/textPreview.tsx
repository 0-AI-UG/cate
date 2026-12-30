// Opens the relation context as an untitled panel beside its source: the type
// that opens `text` (an editor draft), whose session takes the text.

import { documentStoreFor } from '@client/document'
import { inheritedAt } from '@workspace/document/contract'
import { createPanel, inheritedCheckout, panelTypeOpening, pickNewPanelPlace, revealPanel } from '@client/host'
import { clientUi, errorMessage } from '@kernel/interaction'
import { tryWorkspaceFor } from '@kernel/rpc/client'

interface TextPreviewRequest {
  workspaceId: string
  sourcePanelId: string
  title: string
  content: string
}

export async function openTextPreview({ workspaceId, sourcePanelId, title, content }: TextPreviewRequest): Promise<string | null> {
  const type = panelTypeOpening('text')
  const runtime = tryWorkspaceFor(workspaceId)
  if (!type || !runtime) return null

  try {
    const at = await pickNewPanelPlace(workspaceId, type, sourcePanelId)
    if (!at) return null
    const { worktreeId } = inheritedCheckout(workspaceId, sourcePanelId)
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    if (!doc) return null
    const id = createPanel(workspaceId, type, { at, near: sourcePanelId, title, showTree: false, ...inheritedAt(doc, at, worktreeId ? { worktreeId } : {}) })
    if (!id) return null
    await runtime.session.op({ panelId: id, op: { kind: 'setText', text: content } })
    void revealPanel(workspaceId, id)
    return id
  } catch (error) {
    clientUi().showError(errorMessage(error, 'Could not open the sent context preview.'))
    return null
  }
}
