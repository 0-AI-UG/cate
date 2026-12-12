// Moving a panel to another checkout of its workspace, from any shell's
// worktree picker (`switchPanelWorktree` does the asking and the op).

import { tryRuntimeFor } from '@kernel/rpc/client'
import type { PanelId } from '@workspace/document/contract'
import { switchPanelWorktree } from '@workspace/repository/client'
import { documentStoreFor } from '@client/document'
import { panelDefinition } from './definitions'

/** Moves `panelId` to the checkout `picked` (a worktree id, or the
 *  workspace `root` for the primary checkout). A type that switches does it
 *  through its session, asking when that would stop work; others rebind. */
export async function movePanelToWorktree(workspaceId: string, panelId: PanelId, picked: string, root: string): Promise<void> {
  const store = documentStoreFor(workspaceId)
  const record = store?.getSnapshot().panels[panelId]
  const runtime = tryRuntimeFor(workspaceId)
  if (!store || !record || !runtime) return
  await switchPanelWorktree({
    panelId, picked, root, runtime,
    switches: panelDefinition(record.type)?.switchesWorktree === true,
    propose: (change) => { store.propose(change) },
  })
}
