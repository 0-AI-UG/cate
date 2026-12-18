// The display-only per-worktree facts: git status (one `git status` per
// checkout) and PR state (one `gh` lookup per branch). Fetched only while a
// view that shows them is mounted: at once, again after a background
// `git fetch` (at most one a minute), and whenever the view asks (`refresh`,
// after its own actions).

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useRuntime } from '../../kernel/rpc'
import type { JoinedWorktree, WorktreeStatusResult } from '@workspace/repository/contract'
import { fetchWorktreePrs, fetchWorktreeStatuses, onBaseBranch, type WorktreePr, type WorktreeState } from '@workspace/repository/client'

/** One short fact on a worktree row, with its tone class. */
export interface WorktreeFact {
  text: string
  tone: string
  /** `pr` opens the pull request; `pr-unknown` asks GitHub again. */
  kind?: 'pr' | 'pr-unknown'
}

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

/** A row's facts: local work, distance from the base, and the PR. */
export function worktreeFacts(status: WorktreeStatusResult | undefined, state: WorktreeState): WorktreeFact[] {
  const facts: WorktreeFact[] = []
  if (status) {
    const files = status.staged + status.unstaged + status.untracked
    if (status.dirty) facts.push({ text: files > 0 ? `${files} uncommitted` : 'uncommitted changes', tone: 'text-git-modified' })
    if (!status.upstream && state.stage !== 'base') {
      facts.push({ text: status.unpublished > 0 ? `not published · ${plural(status.unpublished, 'commit')}` : 'not published', tone: 'text-git-modified' })
    } else {
      if (status.ahead > 0) facts.push({ text: `${status.ahead} to push`, tone: 'text-success' })
      if (status.behind > 0) facts.push({ text: `${status.behind} to pull`, tone: 'text-accent' })
    }
    if (status.base && !onBaseBranch(status) && status.base.behind > 0) {
      facts.push({ text: `${status.base.behind} behind ${status.base.ref}`, tone: 'text-muted' })
    }
  }
  const pr = state.pr
  if (pr) {
    const what = pr.state === 'MERGED' ? 'merged' : pr.state === 'CLOSED' ? 'closed' : pr.isDraft ? 'draft' : 'open'
    const checks = pr.state !== 'OPEN' ? '' : pr.checks === 'fail' ? ' · checks failing' : pr.checks === 'pending' ? ' · checks running' : pr.checks === 'pass' ? ' · checks pass' : ''
    facts.push({
      kind: 'pr',
      text: `#${pr.number} ${what}${checks}`,
      tone: pr.state === 'MERGED' ? 'text-git-renamed' : pr.state === 'CLOSED' ? 'text-danger' : pr.checks === 'fail' ? 'text-danger' : 'text-success',
    })
  } else if (state.stage === 'pr-unknown') {
    facts.push({ kind: 'pr-unknown', text: 'PR unknown', tone: 'text-muted' })
  }
  if (status && facts.length === 0) facts.push({ text: 'up to date', tone: 'text-muted' })
  return facts
}

export interface WorktreeStatuses {
  statusByPath: Record<string, WorktreeStatusResult>
  /** Missing until loaded. */
  prByPath: Record<string, WorktreePr>
  /** When the last `git fetch` finished; null before the first. */
  fetchedAt: number | null
  fetching: boolean
  /** The last `git fetch` failed (offline, no remote). */
  fetchFailed: boolean
  /** Re-reads status and PRs; with `fetch`, fetches from the remote first. */
  refresh: (opts?: { fetch?: boolean }) => void
}

/** Last successful `git fetch` per repository root, across openings. */
const lastFetch = new Map<string, number>()
const FETCH_FRESH_MS = 60_000

export function useWorktreeStatuses(workspaceId: string, root: string, live: JoinedWorktree[]): WorktreeStatuses {
  const runtime = useRuntime(workspaceId)
  const [statusByPath, setStatusByPath] = useState<Record<string, WorktreeStatusResult>>({})
  const [prByPath, setPrByPath] = useState<Record<string, WorktreePr>>({})
  const [fetchedAt, setFetchedAt] = useState<number | null>(() => lastFetch.get(root) ?? null)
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
      .then(() => { const at = Date.now(); lastFetch.set(root, at); setFetchedAt(at); setFetchFailed(false) }, () => setFetchFailed(true))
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

  return { statusByPath, prByPath, fetchedAt, fetching, fetchFailed, refresh }
}

/** "just now", "3 min ago", "2 h ago". */
export function fetchedLabel(at: number | null, now: number): string {
  if (at === null) return ''
  const minutes = Math.floor((now - at) / 60_000)
  if (minutes < 1) return 'fetched just now'
  if (minutes < 60) return `fetched ${minutes} min ago`
  return `fetched ${Math.floor(minutes / 60)} h ago`
}
