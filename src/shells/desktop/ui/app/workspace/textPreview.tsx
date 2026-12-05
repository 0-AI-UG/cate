// Opens the relation context in a regular editor draft through panel placement.

import { documentStoreFor } from '@client/document'
import { createPanel, inheritedCheckout, newId, panelTypeOpening, pickNewPanelPlace, revealPanel } from '@client/host'
import { clientUi, errorMessage } from '@kernel/interaction'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { editorDraftPath } from '@panels/editor/contract'
import { acquireBufferText } from '@workspace/files/client'

interface TextPreviewRequest {
  workspaceId: string
  sourcePanelId: string
  title: string
  content: string
}

export async function openTextPreview({ workspaceId, sourcePanelId, title, content }: TextPreviewRequest): Promise<string | null> {
  const type = panelTypeOpening('file')
  const runtime = tryRuntimeFor(workspaceId)
  if (!type || !runtime) return null

  try {
    const at = await pickNewPanelPlace(workspaceId, type, sourcePanelId)
    if (!at) return null

    const { worktreeId } = inheritedCheckout(workspaceId, sourcePanelId)
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    const worktreeRoot = worktreeId ? doc?.worktrees[worktreeId]?.path : undefined
    const checkout = worktreeRoot ?? (await runtime.workspace.info()).root
    const filePath = editorDraftPath(checkout, newId())
    const buffer = acquireBufferText(workspaceId, filePath)
    try {
      await buffer.ready
      const id = createPanel(workspaceId, type, { at, near: sourcePanelId, title, filePath })
      if (!id) return null
      buffer.text.insert(0, content)
      void revealPanel(workspaceId, id)
      return id
    } finally {
      buffer.release()
    }
  } catch (error) {
    clientUi().showError(errorMessage(error, 'Could not open the sent context preview.'))
    return null
  }
}
