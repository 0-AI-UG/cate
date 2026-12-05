import { useMemo } from 'react'
import { panelCheckoutHooks } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import { panelCheckout, parallelWorktrees } from '@workspace/repository/contract'
import { useWorkspaceRoot } from '../../client/connections'
import { useDocument } from '../../client/document'

/** Checkouts that participate in panel colors and canvas highlighting. */
export function useParallelWorktrees(workspaceId: string | null | undefined) {
  const worktrees = useDocument(workspaceId, (doc) => doc.worktrees)
  return useMemo(() => parallelWorktrees(worktrees), [worktrees])
}

export function usePanelWorktrees(workspaceId: string | null | undefined) {
  const worktrees = useParallelWorktrees(workspaceId)
  const root = useWorkspaceRoot(workspaceId)
  return useMemo(() => ({
    worktrees,
    worktreeOf: (record: PanelRecord | undefined) => panelCheckout(record, worktrees, root, panelCheckoutHooks),
  }), [worktrees, root])
}
