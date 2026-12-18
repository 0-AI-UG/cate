// Worktree reads a view makes on demand: the per-checkout dirty status and PR
// state (one `git status` and one `gh` lookup each, so only while a view that
// shows them is open). The live list itself is `joinWorktrees` over the
// document's metadata and the root's status snapshot.

import type { CapabilityProxy } from '@kernel/rpc/contract'
import { isLiveWorktree, type JoinedWorktree, type PrStatusResult, type VcsCapability, type WorktreeStatusResult } from '../contract'

export type WorktreeStatusClient = Pick<CapabilityProxy<VcsCapability>, 'worktreeStatus' | 'prStatus'>

/** Dirty status by checkout path; checkouts that fail are left out. */
export async function fetchWorktreeStatuses(
  vcs: WorktreeStatusClient,
  worktrees: readonly JoinedWorktree[],
): Promise<Record<string, WorktreeStatusResult>> {
  const entries = await Promise.all(worktrees.filter(isLiveWorktree).map(async (w) => {
    const status = await vcs.worktreeStatus({ path: w.path }).catch(() => null)
    return status ? [w.path, status] as const : null
  }))
  return Object.fromEntries(entries.filter((e) => e !== null))
}

/** A checkout's pull request as a view knows it: the PR, null when the
 *  branch has none, 'unknown' when GitHub could not be asked. */
export type WorktreePr = PrStatusResult | null | 'unknown'

/** PR state by checkout path, for checkouts on a branch (or created from a
 *  PR). The base checkout is asked only when it is not on the base branch. */
export async function fetchWorktreePrs(
  vcs: WorktreeStatusClient,
  worktrees: readonly JoinedWorktree[],
  statuses: Readonly<Record<string, WorktreeStatusResult>>,
): Promise<Record<string, WorktreePr>> {
  const targets = worktrees.filter((w) => isLiveWorktree(w) && (w.branch || w.prNumber) && !(w.isPrimary && onBaseBranch(statuses[w.path])))
  const entries = await Promise.all(targets.map(async (w) => {
    const pr: WorktreePr = await vcs.prStatus({ path: w.path, branch: w.prNumber ? String(w.prNumber) : w.branch })
      .catch(() => 'unknown' as const)
    return [w.path, pr] as const
  }))
  return Object.fromEntries(entries)
}

/** `origin/main` → `main`: the local branch of a `defaultBase` ref. */
export function localBranchOf(ref: string): string {
  return ref.replace(/^origin\//, '')
}

/** True for a checkout on the base branch itself, or one not read yet. */
export function onBaseBranch(status: WorktreeStatusResult | undefined): boolean {
  return !status?.base || status.branch === localBranchOf(status.base.ref)
}

/** Where a checkout's work stands. `base`: the base checkout on the base
 *  branch, which has nothing to land. */
export type WorktreeStage = 'base' | 'unpublished' | 'published' | 'pr-open' | 'pr-merged' | 'pr-closed' | 'pr-unknown'

export interface WorktreeState {
  stage: WorktreeStage
  /** Commits a push would send: ahead of the upstream, or all unpublished ones. */
  toPush: number
  /** The open, merged or closed PR, when known. */
  pr: PrStatusResult | null
}

export function worktreeState(
  wt: Pick<JoinedWorktree, 'isPrimary' | 'prNumber'>,
  status: WorktreeStatusResult | undefined,
  pr: WorktreePr | undefined,
): WorktreeState {
  const toPush = !status ? 0 : status.upstream ? status.ahead : status.unpublished
  const known = pr && pr !== 'unknown' ? pr : null
  const stage: WorktreeStage =
    wt.isPrimary && onBaseBranch(status) ? 'base'
      : known?.state === 'MERGED' ? 'pr-merged'
        : known?.state === 'CLOSED' ? 'pr-closed'
          : known ? 'pr-open'
            : status && !status.upstream && !wt.prNumber ? 'unpublished'
              : pr === 'unknown' ? 'pr-unknown'
                : 'published'
  return { stage, toPush, pr: known }
}

/** The one step a row offers as a button; null when there is nothing to do
 *  or it is not clear yet. */
export type WorktreeStep = 'publish' | 'push' | 'createPr'

export function nextWorktreeStep(state: WorktreeState, prLoaded: boolean): WorktreeStep | null {
  switch (state.stage) {
    case 'unpublished': return 'publish'
    case 'published': return state.toPush > 0 ? 'push' : prLoaded ? 'createPr' : null
    case 'pr-open':
    case 'pr-unknown': return state.toPush > 0 ? 'push' : null
    default: return null
  }
}
