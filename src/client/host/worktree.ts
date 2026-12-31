// Moving panels to another checkout of their workspace: one from any shell's
// worktree picker, or all of an area bound to a worktree
// (`switchPanelsWorktree` does the asking and the ops).

import { tryWorkspaceFor } from '@kernel/rpc/client'
import { areaWorktreePanels, type AreaId, type CanvasId, type PanelId } from '@workspace/document/contract'
import { samePath, worktreeForPanel } from '@workspace/repository/contract'
import { switchPanelsWorktree } from '@workspace/repository/client'
import { readWorkspaceRoot } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { holdsWorktree } from '@panels/framework/contract'
import { panelCheckoutHooks, panelDefinition } from './definitions'

/** Moves `panelId` to the checkout `picked` (a worktree id, or the
 *  workspace `root` for the primary checkout). A type that switches does it
 *  through its session, asking when that would stop work; others rebind. */
export async function movePanelToWorktree(workspaceId: string, panelId: PanelId, picked: string, root: string): Promise<void> {
  await movePanels(workspaceId, [panelId], picked, root)
}

/** Moves the panels of an area into the worktree it is bound to. Left alone:
 *  types that hold no worktree, panels already there, and ones working outside
 *  every checkout (a file from elsewhere). */
export async function moveAreaPanels(workspaceId: string, canvasId: CanvasId, areaId: AreaId): Promise<void> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const runtime = tryWorkspaceFor(workspaceId)
  if (!doc || !runtime) return
  const panelIds = areaWorktreePanels(doc, canvasId, areaId)
  if (!panelIds.length) return
  const picked = doc.canvases[canvasId].areas[areaId].worktreeId!
  const target = doc.worktrees[picked]
  const root = await readWorkspaceRoot(runtime)
  const worktrees = Object.values(doc.worktrees)
  const elsewhere = panelIds.filter((panelId) => {
    const record = doc.panels[panelId]
    const definition = panelDefinition(record.type)
    if (!definition || !holdsWorktree(definition)) return false
    const current = worktreeForPanel(record, worktrees, panelCheckoutHooks)
    if (current) return current.id !== picked
    return definition.checkoutPath?.(record) === undefined && !samePath(target.path, root)
  })
  await movePanels(workspaceId, elsewhere, picked, root)
}

async function movePanels(workspaceId: string, panelIds: readonly PanelId[], picked: string, root: string): Promise<void> {
  const store = documentStoreFor(workspaceId)
  const runtime = tryWorkspaceFor(workspaceId)
  if (!store || !runtime) return
  const panels = panelIds.flatMap((panelId) => {
    const record = store.getSnapshot().panels[panelId]
    return record ? [{ panelId, switches: panelDefinition(record.type)?.switchesWorktree === true }] : []
  })
  await switchPanelsWorktree({ panels, picked, root, runtime, propose: (change) => { store.propose(change) } })
}
