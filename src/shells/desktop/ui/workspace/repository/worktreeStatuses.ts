// The display-only per-worktree facts: git status (one `git status` per
// checkout) and PR state (one `gh` lookup per branch). Fetched only while a
// view that shows them is mounted: at once, again after a background
// `git fetch` (at most one a minute), and whenever the view asks (`refresh`,
// after its own actions).

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useWorkspace } from '../../kernel/rpc'
import type { JoinedWorktree, PrStatusResult, WorktreeStatusResult } from '@workspace/repository/contract'
import { fetchWorktreePrs, fetchWorktreeStatuses, type WorktreePr, type WorktreeState } from '@workspace/repository/client'

/** One short fact on a worktree row, with its tone class. */
export interface WorktreeFact {
  text: string
  tone: string
}

/** A pull request's state and checks in words, for rows and menus. */
export function prWords(pr: PrStatusResult): { state: string; checks: string } {
  if (pr.state === 'MERGED') return { state: 'merged', checks: '' }
  if (pr.state === 'CLOSED') return { state: 'closed', checks: '' }
  return {
    state: pr.isDraft ? 'draft' : 'open',
    checks: pr.checks === 'fail' ? 'checks failing' : pr.checks === 'pending' ? 'checks running' : pr.checks === 'pass' ? 'checks pass' : '',
  }
}

/** The one fact a row shows: its PR when there is one, else uncommitted
 *  files, else commits to pull, push or publish. The rest is in its menu. */
export function worktreeFact(status: WorktreeStatusResult | undefined, state: WorktreeState): WorktreeFact | null {
  const { pr } = state
  if (pr) {
    const words = prWords(pr)
    return {
      text: `#${pr.number} ${(pr.checks !== 'pass' && words.checks) || words.state}`,
      tone: pr.state === 'MERGED' ? 'text-git-renamed' : pr.state === 'CLOSED' || pr.checks === 'fail' ? 'text-danger' : 'text-success',
    }
  }
  if (status?.dirty) {
    const files = status.staged + status.unstaged + status.untracked
    return { text: files > 0 ? `${files} uncommitted` : 'uncommitted changes', tone: 'text-git-modified' }
  }
  if (status && status.behind > 0) return { text: `${status.behind} to pull`, tone: 'text-accent' }
  if (state.stage === 'unpublished') return { text: 'not published', tone: 'text-muted' }
  if (state.toPush > 0) return { text: `${state.toPush} to push`, tone: 'text-success' }
  if (state.stage === 'pr-unknown') return { text: 'PR unknown', tone: 'text-muted' }
  return null
}

export interface WorktreeStatuses {
  statusByPath: Record<string, WorktreeStatusResult>
  /** Missing until loaded. */
  prByPath: Record<string, WorktreePr>
  fetching: boolean
  /** The last `git fetch` failed (offline). */
  fetchFailed: boolean
  /** Re-reads status and PRs; with `fetch`, fetches from the remote first. */
  refresh: (opts?: { fetch?: boolean }) => void
}

/** Last successful `git fetch` per repository root, across openings. */
const lastFetch = new Map<string, number>()
const FETCH_FRESH_MS = 60_000

export function useWorktreeStatuses(workspaceId: string, root: string, live: JoinedWorktree[]): WorktreeStatuses {
  const runtime = useWorkspace(workspaceId)
  const [statusByPath, setStatusByPath] = useState<Record<string, WorktreeStatusResult>>({})
  const [prByPath, setPrByPath] = useState<Record<string, WorktreePr>>({})
  const [fetchFailed, setFetchFailed] = useState(false)
  const [fetching, setFetching] = useState(false)
  const liveRef = useRef(live)
  liveRef.current = live
  // Answers of an older read never overwrite a newer one.
  const generation = useRef(0)

  const read = useCallback(async () => {
    if (!runtime) return
    const worktrees = liveRef.current
    const mine = ++generation.current
    const statuses = await fetchWorktreeStatuses(runtime.vcs, worktrees)
    if (mine !== generation.current) return
    setStatusByPath(statuses)
    const prs = await fetchWorktreePrs(runtime.vcs, worktrees, statuses)
    if (mine === generation.current) setPrByPath(prs)
  }, [runtime])

  const refresh = useCallback((opts?: { fetch?: boolean }) => {
    if (!runtime) return
    if (!opts?.fetch) { void read(); return }
    setFetching(true)
    void runtime.vcs.fetch({ cwd: root })
      .then(() => { lastFetch.set(root, Date.now()); setFetchFailed(false) }, () => setFetchFailed(true))
      .then(() => read())
      .finally(() => setFetching(false))
  }, [read, root, runtime])

  const key = useMemo(() => live.map((w) => `${w.path}:${w.prNumber ?? ''}:${w.branch}`).join('|'), [live])
  useEffect(() => {
    if (!runtime || live.length === 0) { setStatusByPath({}); setPrByPath({}); return }
    void read()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runtime, key])

  // One background fetch per opening, so "behind" and the PR state are current.
  useEffect(() => {
    if (!runtime || !root) return
    const at = lastFetch.get(root)
    if (at === undefined || Date.now() - at > FETCH_FRESH_MS) refresh({ fetch: true })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runtime, root])

  return { statusByPath, prByPath, fetching, fetchFailed, refresh }
}
