import { beforeEach, expect, it, vi } from 'vitest'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import type { JoinedWorktree, PullRequestItem } from '@workspace/repository/contract'
import { installMockClientUi } from '../../../test/clientUi'
import { createWorktreePr, deleteMergedBranches, openPullRequest, pruneWorktrees, removeOrphanWorktree } from './flows'
import type { RepositoryHost } from './host'

const fakeVcs = () => ({ prContext: vi.fn(), worktreeCreate: vi.fn() })
const fakeHost = (patch: Partial<RepositoryHost> = {}) => ({
  worktrees: [],
  panels: [],
  launchTypes: [{ type: 'terminal', label: 'Terminal', icon: 'terminal', onPullRequest: true }],
  launchInWorktree: vi.fn().mockResolvedValue(true),
  openReview: vi.fn().mockResolvedValue(undefined),
  ...patch,
}) as Pick<RepositoryHost, 'worktrees' | 'panels' | 'launchTypes' | 'launchInWorktree' | 'openReview'>

const pr = { number: 42, title: 'Fix startup', repository: 'org/repo', author: 'alice' } as PullRequestItem
let vcs: ReturnType<typeof fakeVcs>
beforeEach(() => {
  vcs = fakeVcs()
  vcs.prContext.mockResolvedValue({ headRefName: 'fix', baseOid: 'a'.repeat(40) })
  vcs.worktreeCreate.mockResolvedValue({ id: 'wt', path: '/repo/.cate/worktrees/pr-42-fix', color: 'green', status: 'ready' })
})
const runtime = () => ({ vcs }) as unknown as WorkspaceProxy

it('checks out the PR, opens a terminal there, and reviews it', async () => {
  const host = fakeHost()
  expect(await openPullRequest(pr, host, runtime())).toBe(true)
  expect(vcs.worktreeCreate).toHaveBeenCalledWith({ branch: 'fix', fromPr: 42, label: '#42 fix' })
  const wt = { id: 'wt', path: '/repo/.cate/worktrees/pr-42-fix', color: 'green', status: 'ready' }
  expect(host.launchInWorktree).toHaveBeenCalledWith(wt, 'terminal')
  expect(host.openReview).toHaveBeenCalledWith({
    repoPath: '/repo/.cate/worktrees/pr-42-fix',
    spec: { kind: 'branch', base: 'a'.repeat(40), target: 'HEAD' },
    title: '#42 Fix startup',
  })
})

it('reopens an existing PR without duplicating its worktree or panels', async () => {
  const host = fakeHost({
    worktrees: [{ id: 'wt', path: '/wt', prNumber: 42, color: 'green', status: 'ready' }],
    panels: [
      { id: 't', type: 'terminal', title: 'T', worktreeId: 'wt', fields: {} },
    ],
  })
  await openPullRequest(pr, host, runtime())
  expect(vcs.worktreeCreate).not.toHaveBeenCalled()
  expect(host.launchInWorktree).not.toHaveBeenCalled()
  expect(host.openReview).toHaveBeenCalled()
})

it('stops when the person cancels a panel placement', async () => {
  const host = fakeHost({ launchInWorktree: vi.fn().mockResolvedValue(false) })
  await openPullRequest(pr, host, runtime())
  expect(host.launchInWorktree).toHaveBeenCalledTimes(1)
  expect(host.openReview).not.toHaveBeenCalled()
})

it('resolves false when the workspace is not the PR repository', async () => {
  vcs.prContext.mockResolvedValue(null)
  const host = fakeHost()
  expect(await openPullRequest(pr, host, runtime())).toBe(false)
  expect(vcs.worktreeCreate).not.toHaveBeenCalled()
})

const wt: JoinedWorktree = { id: 'wt', path: '/repo/.cate/worktrees/feat', branch: 'feat', isPrimary: false, isCurrent: false, isOrphan: false, color: 'cyan' }

it('drops missing worktrees at once unless their panels would lose work, then asks once for all', async () => {
  const ui = installMockClientUi()
  const worktreePrune = vi.fn().mockResolvedValue(undefined)
  const worktreeRemove = vi.fn().mockResolvedValue({})
  const worktreeLosses = vi.fn(async (id: string) => ({ count: 1, lost: null as string | null, discard: id === 'wt2' ? ['t'] : [] }))
  const deps = { host: { worktreeLosses }, runtime: { vcs: { worktreePrune, worktreeRemove } } as unknown as WorkspaceProxy, setError: vi.fn() }
  await pruneWorktrees([wt], deps)
  expect(ui.confirm).not.toHaveBeenCalled()
  expect(worktreePrune).toHaveBeenCalledWith({ discard: [] })

  worktreePrune.mockClear()
  worktreeLosses.mockImplementation(async (id) => ({ count: 1, lost: id === 'wt2' ? '1 running program' : null, discard: id === 'wt2' ? ['t'] : [] }))
  await pruneWorktrees([wt, { ...wt, id: 'wt2' }], deps)
  await removeOrphanWorktree('wt2', deps)
  expect(worktreePrune).not.toHaveBeenCalled()
  expect(worktreeRemove).not.toHaveBeenCalled()
  expect(ui.confirm).toHaveBeenCalledTimes(2)
  expect(ui.confirm).toHaveBeenCalledWith(expect.stringContaining('1 running program will be lost'))

  ui.confirm.mockResolvedValue(true)
  await pruneWorktrees([wt, { ...wt, id: 'wt2' }], deps)
  await removeOrphanWorktree('wt2', deps)
  expect(worktreePrune).toHaveBeenCalledWith({ discard: ['t'] })
  expect(worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt2', force: true, discard: ['t'] })
})

it('refuses direct PR creation for a worktree that already belongs to a PR', async () => {
  const createPr = vi.fn()
  const setError = vi.fn()
  await createWorktreePr({ ...wt, prNumber: 9 }, { runtime: { vcs: { createPr } } as unknown as WorkspaceProxy, setError })
  expect(createPr).not.toHaveBeenCalled()
  expect(setError).toHaveBeenCalledWith('This worktree already belongs to PR #9. Open that pull request instead.')
})

it('deletes merged branches after asking, keeping the current one and counting refusals', async () => {
  const ui = installMockClientUi()
  const branchDelete = vi.fn(async ({ name }: { name: string }) => { if (name === 'wip') throw new Error('not merged') })
  const rt = { vcs: { branchDelete } } as unknown as WorkspaceProxy
  expect(await deleteMergedBranches(rt, '/repo', 'main', ['main', 'done', 'wip'])).toBeNull()
  expect(branchDelete).not.toHaveBeenCalled()
  ui.confirm.mockResolvedValue(true)
  expect(await deleteMergedBranches(rt, '/repo', 'main', ['main', 'done', 'wip'])).toBe(1)
  expect(branchDelete.mock.calls.map(([args]) => args)).toEqual([{ cwd: '/repo', name: 'done' }, { cwd: '/repo', name: 'wip' }])
})
