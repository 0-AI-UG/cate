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

/** `origin/main` → `main`: the local branch of a base ref. */
export function localBranchOf(ref: string): string {
  return ref.replace(/^origin\//, '')
}

/** True for a checkout on the base branch itself, or one not read yet. */
function onBaseBranch(status: WorktreeStatusResult | undefined): boolean {
  return !status?.base || status.branch === localBranchOf(status.base.ref)
}

/** Where a checkout's work stands. `base`: the base checkout on the base
 *  branch, which has nothing to land. */
export type WorktreeStage = 'base' | 'unpublished' | 'published' | 'pr-open' | 'pr-merged' | 'pr-closed' | 'pr-unknown'

export interface WorktreeState {
  stage: WorktreeStage
  /** Commits a push would send. */
  toPush: number
  /** The open, merged or closed PR of this work, when known. */
  pr: PrStatusResult | null
}

/** Commits a push would send: ahead of the upstream, else past the open PR's
 *  head (a fork's branch has no upstream here), else all unpublished ones. */
function commitsToPush(status: WorktreeStatusResult, pr: PrStatusResult | null): number {
  if (status.upstream) return status.ahead
  return pr?.state === 'OPEN' && pr.ahead !== null ? pr.ahead : status.unpublished
}

/** The checkout's work is in the merged PR: it has nothing past the PR's head.
 *  Commits made since, or a new branch under an old PR's name, are not. */
function landed(pr: PrStatusResult): boolean {
  return pr.state === 'MERGED' && pr.ahead === 0
}

/** Commits deleting the checkout and its branch would lose; null when that is
 *  not known. What a merged PR holds is safe, however it was merged. */
export function commitsAtRisk(status: WorktreeStatusResult, pr: PrStatusResult | null): number | null {
  if (status.atRisk === null || pr?.state !== 'MERGED' || pr.ahead === null) return status.atRisk
  return Math.min(status.atRisk, pr.ahead)
}

export function worktreeState(
  wt: Pick<JoinedWorktree, 'isPrimary' | 'prNumber'>,
  status: WorktreeStatusResult | undefined,
  pr: WorktreePr | undefined,
): WorktreeState {
  const known = pr && pr !== 'unknown' && (pr.state !== 'MERGED' || landed(pr)) ? pr : null
  const toPush = status ? commitsToPush(status, known) : 0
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
