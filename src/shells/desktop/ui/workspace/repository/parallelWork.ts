// The shared "do something with a worktree" layer: create (new branch,
// existing branch or pull request), launch a panel in, publish or push, open
// or create a PR, review, update from the base, merge, pull, rename, recolor,
// discard and clean up. The canvas worktree menu and any other worktree
// surface bind their buttons to these; `worktreeMenuItems` decides which a
// row's menu offers for where its work stands.

import { useCallback } from 'react'
import {
  checkoutBase,
  checkoutPullRequest,
  createWorktree as createWorktreeIn,
  createWorktreePr,
  discardWorktree,
  discardWorktrees,
  localBranchOf,
  mergeWorktree,
  openBranchWorktree,
  publishWorktree,
  pruneWorktrees,
  pullBase,
  removeOrphanWorktree,
  updateWorktreeFromBase,
  type WorktreeState,
} from '@workspace/repository/client'
import { useWorkspace } from '../../kernel/rpc'
import type { MenuEntry } from '../../kernel/interaction'
import { clientUi } from '@kernel/interaction'
import type { WorktreeMeta } from '@workspace/document/contract'
import { samePath, worktreeLabel, type JoinedWorktree, type PrSummary } from '@workspace/repository/contract'
import { showColorMenu } from './colorMenu'
import { useRepositoryUi } from './context'
import { prWords } from './worktreeStatuses'
import type { MenuAnchor } from '@kernel/interaction/contract'

/** The per-worktree action set a row binds its buttons and menu to. */
export interface CardCallbacks {
  onLaunch: (type: string) => void
  /** Publishes the branch, or pushes it when it has an upstream. */
  onPublish: () => void
  onCreatePR: () => void
  onReview: () => void
  onUpdateFromBase: () => void
  onMerge: () => void
  onPull: () => void
  /** Switches the base checkout back to the base branch, up to date. */
  onCheckoutBase: () => void
  onDelete: () => void
  onRename: (label: string | undefined) => void
  onRecolor: (color: string) => void
  onOpenPr: (url?: string) => void
  onCopyPath: () => void
  /** Reads status and PR again. */
  onRefresh: () => void
  onError: (message: string) => void
}

/** What a row's menu is built from. */
export interface WorktreeMenuContext {
  isPrimary: boolean
  state: WorktreeState
  /** It was created from a pull request, so a new one is never offered. */
  fromPr?: boolean
  /** The base ref (`origin/main`); null when the repository has none. */
  baseRef: string | null
  /** The branch's upstream, for "Pull". */
  upstream: string | null
  /** Rows a "Discard" would remove (a multi-selection), when more than one. */
  deleteCount?: number
  canCopy: boolean
  color?: string
  /** Commits on the base the branch does not have. */
  behindBase?: number
  /** The checkout is on a branch a new one can start from. */
  canBranch?: boolean
}

const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? '' : 's'}`

/** A row's menu: only what does something for where its work stands. Once a
 *  PR exists, landing goes through it, so the local merge leaves the menu. */
export function worktreeMenuItems(ctx: WorktreeMenuContext, swatches: MenuEntry): MenuEntry[] {
  const { state, baseRef, isPrimary } = ctx
  const { stage, pr, toPush } = state
  const items: MenuEntry[] = []
  const add = (id: string, label: string) => items.push({ id, label })
  const push = () => { if (toPush > 0) add('publish', `Push ${plural(toPush, 'commit')}`) }
  const update = () => { if (baseRef) add('update', `Update from ${baseRef}${ctx.behindBase ? ` · ${ctx.behindBase} behind` : ''}`) }
  const merge = () => { if (baseRef && !isPrimary) add('merge', `Merge into ${localBranchOf(baseRef)} locally…`) }
  const newPr = (label: string) => { if (!ctx.fromPr) add('pr', label) }
  if (pr) {
    const { state: what, checks } = prWords(pr)
    items.push({ id: 'pr-state', label: [`#${pr.number}`, what, checks].filter(Boolean).join(' · '), enabled: false })
  }
  if (isPrimary && baseRef && stage !== 'base') add('checkoutBase', `Check out ${baseRef}`)
  switch (stage) {
    case 'base':
      add('pull', `Pull ${ctx.upstream ?? baseRef ?? ''}`.trim())
      break
    case 'unpublished':
      add('publish', 'Publish branch')
      newPr('Publish and create pull request')
      update(); merge()
      break
    case 'published':
      newPr('Create pull request')
      push(); update(); merge()
      break
    case 'pr-unknown':
      // GitHub may never answer here (no gh, another host): landing the work
      // stays possible, and an existing PR is opened instead of a second one.
      newPr('Create pull request')
      push()
      add('refresh', 'Check pull request again')
      update(); merge()
      break
    case 'pr-open':
      push()
      add('review', 'Review changes in Cate')
      add('openPr', `Open #${pr!.number} on GitHub`)
      update()
      break
    case 'pr-merged':
      if (!isPrimary) add('delete', 'Remove worktree and branch…')
      add('openPr', `Open #${pr!.number} on GitHub`)
      break
    case 'pr-closed':
      add('openPr', `Open #${pr!.number} on GitHub`)
      newPr('Create a new pull request')
      break
  }
  items.push({ type: 'separator' })
  if (ctx.canBranch && stage !== 'base') add('branch', 'New worktree from this branch…')
  add('rename', 'Rename…')
  if (ctx.canCopy) add('copyPath', 'Copy path')
  items.push({ type: 'separator' }, swatches)
  if (!isPrimary && stage !== 'pr-merged') {
    items.push({ type: 'separator' })
    add('delete', (ctx.deleteCount ?? 0) > 1 ? `Discard selected work (${ctx.deleteCount})…` : 'Discard this work…')
  }
  return items
}

/** Opens a worktree row's menu: at the pointer for a right click, under
 *  `anchor` for its "⋯". Rename and naming a new branch happen in
 *  the list itself, so the caller says how to begin them. */
export async function runWorktreeContextMenu(opts: {
  ctx: WorktreeMenuContext
  cb: CardCallbacks
  beginRename: () => void
  beginBranch: () => void
  anchor?: MenuAnchor
}): Promise<void> {
  const { cb } = opts
  const choice = await showColorMenu((swatches) => worktreeMenuItems(opts.ctx, swatches), {
    anchor: opts.anchor,
    color: opts.ctx.color,
    onColor: (color) => { if (color) cb.onRecolor(color) },
  })
  switch (choice) {
    case 'publish': cb.onPublish(); break
    case 'pr': cb.onCreatePR(); break
    case 'review': cb.onReview(); break
    case 'openPr': cb.onOpenPr(opts.ctx.state.pr?.url); break
    case 'update': cb.onUpdateFromBase(); break
    case 'merge': cb.onMerge(); break
    case 'pull': cb.onPull(); break
    case 'checkoutBase': cb.onCheckoutBase(); break
    case 'refresh': cb.onRefresh(); break
    case 'branch': opts.beginBranch(); break
    case 'rename': opts.beginRename(); break
    case 'copyPath': cb.onCopyPath(); break
    case 'delete': cb.onDelete(); break
  }
}

export interface ParallelWork {
  createWorktree: (rawName: string, baseRef?: string) => Promise<WorktreeMeta | null>
  /** A worktree on an existing branch (local, or `origin/x`). */
  openBranch: (branch: string) => Promise<WorktreeMeta | null>
  checkoutPr: (pr: PrSummary) => Promise<WorktreeMeta | null>
  /** Opens a terminal or chat bound to a worktree; `canvasPanelId` pins it to
   *  that canvas. */
  launchInWorktree: (wt: JoinedWorktree, type: string, canvasPanelId?: string) => Promise<boolean>
  handleDeleteSelected: (worktrees: JoinedWorktree[]) => Promise<string[]>
  /** Drops metadata whose checkout is gone (asks about their panels first). */
  handlePrune: (orphans: JoinedWorktree[]) => Promise<void>
  /** Drops one orphan's metadata and bound panels. */
  removeOrphan: (worktreeId: string) => Promise<void>
  /** `baseRef` is what update, merge and review measure against. */
  makeCallbacks: (wt: JoinedWorktree, baseRef: string | null) => CardCallbacks
}

export function useParallelWork(opts: {
  setError: (v: string | null) => void
  /** After any action that changed the checkout or its PR. */
  onChanged?: () => void
  /** A worktree id while a slow op runs on it, then null. */
  setBusy?: (id: string | null) => void
}): ParallelWork {
  const host = useRepositoryUi()
  const runtime = useWorkspace(host.workspaceId)
  const { setError, onChanged } = opts
  const setBusy = useCallback((id: string | null) => {
    opts.setBusy?.(id)
    if (id === null) onChanged?.()
  }, [opts.setBusy, onChanged]) // eslint-disable-line react-hooks/exhaustive-deps

  const createWorktree = useCallback(async (rawName: string, baseRef?: string) => {
    if (!runtime) return null
    return createWorktreeIn(runtime, rawName, baseRef)
  }, [runtime])

  const openBranch = useCallback(async (branch: string) => {
    if (!runtime) return null
    return openBranchWorktree(runtime, branch)
  }, [runtime])

  const checkoutPr = useCallback(async (pr: PrSummary) => {
    if (!runtime) return null
    return checkoutPullRequest(runtime, pr)
  }, [runtime])

  const launchInWorktree = useCallback(
    (wt: JoinedWorktree, type: string, canvasPanelId?: string) =>
      host.launchInWorktree(wt, type, canvasPanelId ? { canvasPanelId } : undefined),
    [host],
  )

  const handleDeleteSelected = useCallback(async (worktrees: JoinedWorktree[]) => {
    if (!runtime) return []
    return discardWorktrees(worktrees, { host, runtime, setError, setBusy })
  }, [host, runtime, setBusy, setError])

  const handlePrune = useCallback(async (orphans: JoinedWorktree[]) => {
    if (runtime) await pruneWorktrees(orphans, { host, runtime, setError })
  }, [host, runtime, setError])

  const removeOrphan = useCallback(async (worktreeId: string) => {
    if (runtime) await removeOrphanWorktree(worktreeId, { host, runtime, setError })
  }, [host, runtime, setError])

  const updateMeta = useCallback((wt: JoinedWorktree, patch: { color?: string; label?: string }) => {
    const base = host.worktrees.find((w) => w.id === wt.id || samePath(w.path, wt.path))
    // The runtime adds a checkout it finds, and gives it its color.
    if (!base) { setError('Cate is still adding this worktree. Try again in a moment.'); return }
    const next: WorktreeMeta = { ...base, ...('color' in patch ? { color: patch.color! } : {}) }
    if ('label' in patch) {
      if (patch.label) next.label = patch.label
      else delete next.label
    }
    host.setWorktree(next)
  }, [host, setError])

  const makeCallbacks = useCallback((wt: JoinedWorktree, baseRef: string | null): CardCallbacks => {
    const ui = clientUi()
    const deps = runtime ? { runtime, setError, setBusy } : null
    const label = worktreeLabel(wt)
    return {
      onLaunch: (type) => { void launchInWorktree(wt, type) },
      onPublish: () => { if (deps) void publishWorktree(wt, deps) },
      onCreatePR: () => { if (deps) void createWorktreePr(wt, deps) },
      onReview: () => {
        if (baseRef) void host.openReview({ repoPath: wt.path, spec: { kind: 'branch', base: baseRef, target: 'HEAD' }, title: label })
      },
      onUpdateFromBase: () => { if (deps && baseRef) void updateWorktreeFromBase(wt, baseRef, deps) },
      onMerge: () => { if (deps && baseRef) void mergeWorktree(wt, localBranchOf(baseRef), { ...deps, host }) },
      onPull: () => { if (deps) void pullBase(wt, deps) },
      onCheckoutBase: () => { if (deps && baseRef) void checkoutBase(wt, baseRef, deps) },
      onDelete: () => { if (runtime) void discardWorktree(wt, { host, runtime, setError, setBusy }) },
      onRename: (next) => updateMeta(wt, { label: next?.trim() || undefined }),
      onRecolor: (color) => updateMeta(wt, { color }),
      onOpenPr: (url) => {
        if (url) ui.openExternal(url)
        else setError(`Couldn’t load ${wt.prNumber ? `PR #${wt.prNumber}` : 'the pull request'}. Check your GitHub connection and try again.`)
      },
      onCopyPath: () => { void ui.writeClipboard?.(wt.path) },
      onRefresh: () => onChanged?.(),
      onError: setError,
    }
  }, [host, runtime, launchInWorktree, updateMeta, setBusy, setError, onChanged])

  return { createWorktree, openBranch, checkoutPr, launchInWorktree, handleDeleteSelected, handlePrune, removeOrphan, makeCallbacks }
}
