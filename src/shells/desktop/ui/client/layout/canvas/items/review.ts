// Opens a review of what the agents of an area changed: in the area's
// worktree, else the workspace root.

import { createPanel } from '@client/host'
import { documentStoreFor } from '@client/document'
import { areaWorktree, canvasPanelOf, type AreaId, type CanvasId, type PanelId } from '@workspace/document/contract'

export async function openAreaReview(workspaceId: string, canvasId: CanvasId, areaId: AreaId): Promise<PanelId | null> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const area = doc?.canvases[canvasId]?.areas[areaId]
  if (!doc || !area) return null
  const worktreeId = areaWorktree(doc, area)
  const repoPath = worktreeId ? doc.worktrees[worktreeId].path : ''
  return createPanel(workspaceId, 'review', {
    repoPath,
    request: { agentChanges: { areaId } },
    title: `${area.title || 'Area'} changes`,
    near: canvasPanelOf(doc, canvasId)?.id,
  })
}
