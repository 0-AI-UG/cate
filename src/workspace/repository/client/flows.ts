// The repository flows every client runs: opening a pull request in Cate,
// publishing, updating, merging, discarding and pruning worktrees, cleaning
// up merged branches, and switching a panel to another checkout.

import { isRpcError, type RpcError, type WorkspaceProxy } from '@kernel/rpc/contract'
import { clientUi, errorMessage } from '@kernel/interaction'
import type { DocChange, PanelId } from '@workspace/document/contract'
import { boundWorktreeId, toBranchName, worktreeLabel, type JoinedWorktree, type PullRequestItem } from '../contract'
import type { RepositoryHost, WorktreeLosses } from './host'
import { commitsAtRisk, localBranchOf } from './worktrees'

// "Open in Cate" for a pull request: check it out into its own worktree in
// this workspace, make sure each worktree panel type runs there, and open a
// review of the PR's changes.

/** A new worktree on branch `rawName` (made a valid branch name; the name as
 *  typed stays its label when it differs), from `baseRef` when given. */
export function createWorktree(runtime: Pick<WorkspaceProxy, 'vcs'>, rawName: string, baseRef?: string) {
  const branch = toBranchName(rawName)
  if (!branch) throw new Error('Please enter a name')
  const label = rawName.trim() !== branch ? rawName.trim() : undefined
  return runtime.vcs.worktreeCreate({ branch, ...(baseRef ? { base: baseRef } : {}), ...(label ? { label } : {}) })
}

/** A new worktree on existing branch `branch` (local, or `origin/x`). */
export function openBranchWorktree(runtime: Pick<WorkspaceProxy, 'vcs'>, branch: string) {
  return runtime.vcs.worktreeCreate({ branch, existing: true })
}

/** A new worktree checking out pull request `pr`, labelled with its number. */
export function checkoutPullRequest(runtime: Pick<WorkspaceProxy, 'vcs'>, pr: { number: number; headRefName: string }) {
  return runtime.vcs.worktreeCreate({ branch: pr.headRefName, fromPr: pr.number, label: `#${pr.number} ${pr.headRefName}` })
}

/** Opens `pr` in the workspace. Resolves false when the workspace's origin is
 *  not the PR's repository (the client tries its other workspaces). */
export async function openPullRequest(
  pr: PullRequestItem,
  host: Pick<RepositoryHost, 'worktrees' | 'panels' | 'launchTypes' | 'launchInWorktree' | 'openReview'>,
  runtime: Pick<WorkspaceProxy, 'vcs'>,
): Promise<boolean> {
  const context = await runtime.vcs.prContext({ repository: pr.repository, number: pr.number })
  if (!context) return false
  const worktree = host.worktrees.find((wt) => wt.prNumber === pr.number)
    ?? await checkoutPullRequest(runtime, { number: pr.number, headRefName: context.headRefName })
  for (const { type } of host.launchTypes.filter((launch) => launch.onPullRequest)) {
    if (host.panels.some((panel) => panel.type === type && panel.worktreeId === worktree.id)) continue
    if (!(await host.launchInWorktree(worktree, type))) return true
  }
  await host.openReview({
    repoPath: worktree.path,
    spec: { kind: 'branch', base: context.baseOid, target: 'HEAD' },
    title: `#${pr.number} ${pr.title}`,
  })
  return true
}

export function pullRequestNotOpenMessage(pr: Pick<PullRequestItem, 'repository'>): string {
  return `Open your local ${pr.repository} workspace in Cate first, then try again. Its origin remote must point to this GitHub repository.`
}

const isMissing = (err: unknown) =>
  isRpcError(err, 'gone') || /\b(?:ENOENT|ENOTDIR)\b|no such file or directory/i.test(String(err))

/** Deletes one checkout and branch, with the same safeguards as bulk deletion. */
export async function discardWorktree(wt: JoinedWorktree, deps: DiscardWorktreeDeps): Promise<void> {
  await discardWorktrees([wt], deps)
}

interface DiscardWorktreeDeps {
  host: Pick<RepositoryHost, 'root' | 'worktreeLosses'>
  runtime: Pick<WorkspaceProxy, 'vcs' | 'file'>
  setError(message: string | null): void
  setBusy?(worktreeId: string | null): void
}

/** Verifies every selected checkout before one confirmation. Returns removed
 *  ids so a client can keep failed rows selected for retry. */
export async function discardWorktrees(
  worktrees: readonly JoinedWorktree[],
  { host, runtime, setError, setBusy }: DiscardWorktreeDeps,
): Promise<string[]> {
  const targets = [...new Map(worktrees.filter((wt) => !wt.isPrimary).map((wt) => [wt.id, wt])).values()]
  if (!host.root || targets.length === 0) return []
  setError(null)
  const checked = []
  const discarding = targets.map((wt) => wt.branch).filter(Boolean)
  for (const wt of targets) {
    const label = worktreeLabel(wt)
    const status = await runtime.vcs.worktreeStatus({ path: wt.path, discarding }).catch(() => null)
    let missing = false
    if (!status) {
      try {
        await runtime.file.stat({ path: wt.path })
      } catch (err: unknown) {
        missing = isMissing(err)
      }
    }
    const unknown = !status && !missing
    const dirty = !!status?.dirty
    // Commits that look lost may be in the merged PR, which a squash hides from git.
    const pr = status && status.atRisk !== 0 && wt.branch
      ? await runtime.vcs.prStatus({ path: wt.path, branch: wt.prNumber ? String(wt.prNumber) : wt.branch }).catch(() => null)
      : null
    const lost = status ? commitsAtRisk(status, pr) : 0
    let panels: WorktreeLosses
    try {
      panels = await host.worktreeLosses(wt.id)
    } catch (err: unknown) {
      setError(`Couldn’t check the panels of “${label}”: ${errorMessage(err, 'Nothing was removed.')}`)
      return []
    }
    const warning =
      (panels.count ? `\nIts ${panels.count} open ${panels.count === 1 ? 'panel' : 'panels'} will be closed.` : '') +
      (dirty ? '\nWARNING: uncommitted changes here will be lost.' : '') +
      (panels.lost ? `\nWARNING: ${panels.lost} will be lost.` : '') +
      (lost === null ? '\nWARNING: its commits could not be checked. Unpublished ones will be lost.'
        : lost > 0 ? `\nWARNING: ${lost} unpublished commit(s) will be lost.` : '') +
      (missing ? '\nThe worktree folder is missing. Its saved entry will be cleaned up.' : '') +
      (unknown ? '\nWARNING: Git status could not be read. Removing this worktree may lose uncommitted changes and unpublished commits. If Git no longer recognises it, Cate will remove its saved entry and keep any remaining files.' : '')
    checked.push({ wt, label, dirty, missing, unknown, panels, warning })
  }
  const message = checked.length === 1
    ? `Discard “${checked[0].label}”?\n\nThis deletes the parallel branch and everything in it.\n` + checked[0].warning
    : `Delete ${checked.length} worktrees?\n\nThis deletes their checkouts and branches and closes their panels.\n\n` + checked.map((entry) => `“${entry.label}”${entry.warning}`).join('\n\n')
  if (!(await clientUi().confirm(message))) return []
  const removed: string[] = []
  const errors: string[] = []
  for (const { wt, label, dirty, missing, unknown, panels } of checked) {
    setBusy?.(wt.id)
    try {
      // Work may have gone on in the checkout while the question was open.
      const fresh = missing ? null : await runtime.vcs.worktreeStatus({ path: wt.path }).catch(() => null)
      if (!missing && !unknown && !fresh) {
        // The checkout may have disappeared while the confirmation was open.
        let nowMissing = false
        try { await runtime.file.stat({ path: wt.path }) } catch (err) { nowMissing = isMissing(err) }
        if (!nowMissing) throw new Error(`Git status is unavailable for ${wt.path}. Try again to review removal with unknown status.`)
      }
      const result = await runtime.vcs.worktreeRemove({
        worktreeId: wt.id,
        force: unknown || dirty || !!fresh?.dirty,
        discard: panels.discard,
      })
      removed.push(wt.id)
      if (result.branchDeleteError && wt.branch) {
        errors.push(`Removed, but branch ${wt.branch} could not be deleted: ${result.branchDeleteError}`)
      }
    } catch (err: unknown) {
      errors.push(`Discard failed for “${label}”: ${errorMessage(err, 'The worktree was not removed.')}`)
    } finally {
      setBusy?.(null)
    }
  }
  if (errors.length) setError(errors.join('\n'))
  return removed
}

/** What the worktree flows report through: failures go to `setError` (null
 *  clears it); `setBusy` brackets a slow runtime call. */
interface WorktreeFlowDeps {
  runtime: Pick<WorkspaceProxy, 'vcs'>
  setError(message: string | null): void
  setBusy?(worktreeId: string | null): void
}

/** Publishes the worktree's branch, or pushes it to its upstream. */
export async function publishWorktree(wt: JoinedWorktree, deps: WorktreeFlowDeps): Promise<void> {
  const { runtime, setError, setBusy } = deps
  if (!wt.branch) return
  setError(null)
  setBusy?.(wt.id)
  try {
    await runtime.vcs.push({ cwd: wt.path })
  } catch (err: unknown) {
    setError(`Publish failed: ${errorMessage(err, 'Couldn’t publish this branch.')}`)
  } finally {
    setBusy?.(null)
  }
}

/** Creates a pull request for the worktree's branch and opens it. A worktree
 *  that already belongs to a PR is refused. */
export async function createWorktreePr(wt: JoinedWorktree, deps: WorktreeFlowDeps & { onPrCreated?(): void }): Promise<void> {
  const { runtime, setError, setBusy, onPrCreated } = deps
  if (!wt.branch) return
  if (wt.prNumber) {
    setError(`This worktree already belongs to PR #${wt.prNumber}. Open that pull request instead.`)
    return
  }
  setError(null)
  setBusy?.(wt.id)
  try {
    const res = await runtime.vcs.createPr({ path: wt.path, branch: wt.branch })
    if (res.ok) {
      clientUi().openExternal(res.url)
      onPrCreated?.()
    } else {
      setError(errorMessage(res.message, 'Couldn’t create the pull request.'))
    }
  } catch (err: unknown) {
    setError(`Couldn’t create pull request: ${errorMessage(err, 'The operation failed.')}`)
  } finally {
    setBusy?.(null)
  }
}

/** Pulls the base checkout's branch from its upstream. */
export async function pullBase(wt: JoinedWorktree, deps: WorktreeFlowDeps): Promise<void> {
  const { runtime, setError, setBusy } = deps
  setError(null)
  setBusy?.(wt.id)
  try {
    await runtime.vcs.pull({ cwd: wt.path })
  } catch (err: unknown) {
    setError(`Pull failed: ${errorMessage(err, 'Couldn’t pull.')}`)
  } finally {
    setBusy?.(null)
  }
}

/** Switches the checkout to the local branch of `base` (`origin/main`) and
 *  brings that up to `base`. Uncommitted changes stay where they are: with
 *  any, nothing happens. */
export async function checkoutBase(wt: JoinedWorktree, base: string, deps: WorktreeFlowDeps): Promise<void> {
  const { runtime, setError, setBusy } = deps
  setError(null)
  setBusy?.(wt.id)
  try {
    if ((await runtime.vcs.worktreeStatus({ path: wt.path }))?.dirty) {
      setError(`Commit or stash changes before checking out ${base}.`)
      return
    }
    await runtime.vcs.checkout({ cwd: wt.path, branch: localBranchOf(base) })
    const result = await runtime.vcs.worktreeUpdateFrom({ path: wt.path, from: base })
    if (!result.ok) {
      setError(result.conflict
        ? `${localBranchOf(base)} conflicts with ${base}. Open a terminal here to resolve it.`
        : `Update from ${base}: ${errorMessage(result.message, 'The update failed.')}`)
    }
  } catch (err: unknown) {
    setError(`Couldn’t check out ${base}: ${errorMessage(err, 'The checkout failed.')}`)
  } finally {
    setBusy?.(null)
  }
}

/** Brings branch `base` into the worktree; conflicts are left for the person
 *  to resolve there. */
export async function updateWorktreeFromBase(wt: JoinedWorktree, base: string, deps: WorktreeFlowDeps): Promise<void> {
  const { runtime, setError, setBusy } = deps
  if (!wt.branch) return
  if (!base) {
    setError('Could not resolve the base branch. Open Source Control once to refresh.')
    return
  }
  setBusy?.(wt.id)
  try {
    const result = await runtime.vcs.worktreeUpdateFrom({ path: wt.path, from: base })
    if (!result.ok) {
      setError(result.conflict
        ? `Conflicts updating from ${base} — open a terminal here to resolve them.`
        : `Update from ${base}: ${errorMessage(result.message, 'The update failed.')}`)
    } else {
      setError(null)
    }
  } catch (err: unknown) {
    setError(`Update failed: ${errorMessage(err, 'The operation failed.')}`)
  } finally {
    setBusy?.(null)
  }
}

/** Merges the worktree's branch into branch `base` after asking, in the
 *  checkout that is on it. With none, the main checkout has to switch. */
export async function mergeWorktree(
  wt: JoinedWorktree,
  base: string,
  deps: WorktreeFlowDeps & { host: Pick<RepositoryHost, 'root'> },
): Promise<void> {
  const { host, runtime, setError, setBusy } = deps
  if (!host.root || wt.isPrimary) return
  if (!wt.branch || !base) {
    setError('Could not resolve the base branch — open Source Control once to refresh.')
    return
  }
  const checkouts = await runtime.vcs.worktreeList({ cwd: host.root }).catch(() => [])
  const current = checkouts.find((checkout) => checkout.isCurrent)?.branch
  const switches = checkouts.some((checkout) => checkout.branch === base) ? ''
    : `\n\nNo checkout is on ${base}, so the main checkout will switch to it${current ? ` from ${current}` : ''}.`
  if (!(await clientUi().confirm(`Merge ${wt.branch} into ${base}?${switches}`))) return
  setBusy?.(wt.id)
  try {
    const result = await runtime.vcs.worktreeMergeTo({ cwd: host.root, from: wt.branch, to: base })
    if (!result.ok) setError(`Merge ${wt.branch} → ${base}: ${errorMessage(result.message, 'The merge failed.')}`)
    else setError(null)
  } catch (err: unknown) {
    setError(`Merge failed: ${errorMessage(err, 'The operation failed.')}`)
  } finally {
    setBusy?.(null)
  }
}

type OrphanDeps = Omit<WorktreeFlowDeps, 'setBusy'> & { host: Pick<RepositoryHost, 'worktreeLosses'> }

/** The panels of `worktreeIds` whose work goes with them, once the person
 *  agreed to lose it; null when they did not. Asks only when there is some. */
async function agreeToLose(worktreeIds: readonly string[], host: OrphanDeps['host'], question: string): Promise<PanelId[] | null> {
  const losses = await Promise.all(worktreeIds.map((id) => host.worktreeLosses(id)))
  const lost = losses.flatMap((loss) => loss.lost ?? [])
  if (lost.length && !(await clientUi().confirm(`${question}\n\nThis closes its panels. ${lost.join(' and ')} will be lost.`))) return null
  return losses.flatMap((loss) => loss.discard)
}

/** Drops the metadata of worktrees whose checkout is gone, with their bound
 *  panels. */
export async function pruneWorktrees(orphans: JoinedWorktree[], { host, runtime, setError }: OrphanDeps): Promise<void> {
  try {
    const discard = await agreeToLose(orphans.map((orphan) => orphan.id), host, orphans.length === 1 ? 'Remove the saved entry of 1 missing worktree?' : `Remove the saved entries of ${orphans.length} missing worktrees?`)
    if (discard) await runtime.vcs.worktreePrune({ discard })
  } catch (err: unknown) {
    setError(`Cleanup failed: ${errorMessage(err, 'No saved entries were removed.')}`)
  }
}

/** Drops one orphan's metadata and bound panels. */
export async function removeOrphanWorktree(worktreeId: string, { host, runtime, setError }: OrphanDeps): Promise<void> {
  try {
    const discard = await agreeToLose([worktreeId], host, 'Remove this saved entry?')
    if (discard) await runtime.vcs.worktreeRemove({ worktreeId, force: true, discard })
  } catch (err: unknown) {
    setError(`Couldn’t remove this entry: ${errorMessage(err, 'The operation failed.')}`)
  }
}

/** Deletes the local branches other than `current` after asking; git refuses
 *  unmerged or in-use ones, which are kept. Resolves how many were kept, or
 *  null when the person cancelled. */
export async function deleteMergedBranches(
  runtime: Pick<WorkspaceProxy, 'vcs'>,
  root: string,
  current: string,
  branches: readonly string[],
): Promise<number | null> {
  const candidates = branches.filter((name) => name !== current)
  if (candidates.length === 0) return 0
  if (!await clientUi().confirm(`Delete local branches already merged into ${current || 'the current checkout'}? Unmerged or in-use branches will be kept.`)) return null
  let kept = 0
  for (const name of candidates) {
    try {
      await runtime.vcs.branchDelete({ cwd: root, name })
    } catch {
      kept++
    }
  }
  return kept
}

/** Moves panels to the checkout at `picked`. A type that switches (`switches`,
 *  its definition's `switchesWorktree`) switches through its session, which may
 *  refuse with `dirty` (a running program, unsaved edits): the person is asked
 *  once for all that refused, and on yes those switches are sent again with
 *  `discard`. Others just rebind the record. A panel that fails does not keep
 *  the rest; its error is thrown at the end. */
export async function switchPanelsWorktree(deps: {
  panels: readonly { panelId: PanelId; switches: boolean }[]
  picked: string
  root: string
  runtime: Pick<WorkspaceProxy, 'session'>
  propose(change: DocChange): void
}): Promise<void> {
  const { runtime } = deps
  const worktreeId = boundWorktreeId(deps.picked, deps.root)
  const send = (panelId: PanelId, discard: boolean) =>
    runtime.session.op({ panelId, op: { kind: 'switchWorktree', worktreeId, ...(discard ? { discard } : {}) } })
  const refused: { panelId: PanelId; error: RpcError }[] = []
  const failures: unknown[] = []
  for (const { panelId, switches } of deps.panels) {
    if (!switches) {
      deps.propose({ kind: 'updatePanel', id: panelId, patch: { worktreeId } })
      continue
    }
    try {
      await send(panelId, false)
    } catch (error) {
      if (isRpcError(error, 'dirty')) refused.push({ panelId, error })
      else failures.push(error)
    }
  }
  if (refused.length && await clientUi().confirm(switchQuestion(refused.map(({ error }) => error)))) {
    for (const { panelId } of refused) {
      try { await send(panelId, true) } catch (error) { failures.push(error) }
    }
  }
  if (failures.length) throw failures[0]
}

function switchQuestion(refusals: readonly RpcError[]): string {
  const resumes = refusals.map((error) => (error.data as { resumes?: boolean } | undefined)?.resumes === true)
  const reasons = refusals.map((error) => `${error.message}.`).join(' ')
  if (refusals.length === 1) {
    return `${reasons} ${resumes[0] ? 'Interrupt it and continue its session in the other worktree?' : 'Switch the worktree anyway?'}`
  }
  const note = resumes.some(Boolean) ? ' Interrupted agents continue their session in the other worktree.' : ''
  return `${reasons} Switch these ${refusals.length} panels anyway?${note}`
}
