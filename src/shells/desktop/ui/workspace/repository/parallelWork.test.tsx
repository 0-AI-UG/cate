import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import { installMockClientUi } from '../../../../../test/clientUi'
import type { JoinedWorktree, PrStatusResult, WorktreeStatusResult } from '@workspace/repository/contract'
import { worktreeState, type RepositoryHost, type WorktreePr } from '@workspace/repository/client'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { runWorktreeContextMenu, useParallelWork, worktreeMenuItems, type ParallelWork, type WorktreeMenuContext } from './parallelWork'
import { fakeHost, installFakeRuntime, mount, type Mounted } from './testing'

let m: Mounted
let rt: ReturnType<typeof installFakeRuntime>
let ui: ReturnType<typeof installMockClientUi>
const menu = vi.fn<(items: ContextMenuItem[]) => Promise<string | null>>()
const confirmText = (i = 0) => String(ui.confirm.mock.calls[i]?.[0 as never])
let api: ParallelWork
const setError = vi.fn()
const setBusy = vi.fn()
const onChanged = vi.fn()
const clean: WorktreeStatusResult = { branch: 'feat', dirty: false, ahead: 0, behind: 0, staged: 0, unstaged: 0, untracked: 0, upstream: 'origin/feat', unpublished: 0, base: { ref: 'origin/main', ahead: 0, behind: 0 } }
const wt: JoinedWorktree = { id: 'wt', path: '/repo/.cate/worktrees/feat', branch: 'feat', isPrimary: false, isCurrent: false, isOrphan: false, color: 'cyan' }

function Probe() {
  api = useParallelWork({ setError, setBusy, onChanged })
  return null
}
async function render(host: RepositoryHost = fakeHost()) {
  await m.render(<Probe />, host)
  return host
}

beforeEach(() => {
  rt = installFakeRuntime()
  menu.mockReset().mockResolvedValue(null)
  ui = installMockClientUi({ showContextMenu: menu })
  setError.mockReset()
  setBusy.mockReset()
  onChanged.mockReset()
  m = mount()
})
afterEach(() => { m.unmount(); rt.uninstall() })

describe('create', () => {
  it('sanitizes the branch and keeps the typed text as the label', async () => {
    await render()
    await act(async () => { await api.createWorktree('fix the login', 'develop') })
    expect(rt.vcs.worktreeCreate).toHaveBeenCalledWith({ branch: 'fix-the-login', base: 'develop', label: 'fix the login' })
  })

  it('rejects an empty sanitized name before calling the runtime', async () => {
    await render()
    await expect(api.createWorktree('  !! ')).rejects.toThrow('Please enter a name')
    expect(rt.vcs.worktreeCreate).not.toHaveBeenCalled()
  })

  it('checks out a PR by number', async () => {
    await render()
    await act(async () => { await api.checkoutPr({ number: 7, title: 't', headRefName: 'fix', author: 'a', isFork: false }) })
    expect(rt.vcs.worktreeCreate).toHaveBeenCalledWith({ branch: 'fix', fromPr: 7, label: '#7 fix' })
  })
})

describe('handleDelete', () => {
  it('uses fresh dirty status for the warning and force-removes', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, dirty: true, ahead: 2, unstaged: 1 })
    ui.confirm.mockResolvedValue(true)
    const host = await render(fakeHost({ worktreePanelSummary: vi.fn(() => ({ count: 2, hasDirtyEditor: false })) }))
    await act(async () => { await api.handleDeleteSelected([wt]) })
    const message = confirmText()
    expect(message).toContain('Its 2 open panels will be closed.')
    expect(message).toContain('uncommitted changes')
    expect(message).toContain('2 unpublished commit(s)')
    expect(host.prepareWorktreeClose).toHaveBeenCalledWith('wt')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: true })
    expect(setBusy).toHaveBeenLastCalledWith(null)
  })

  it('warns about commits of a branch never published', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, upstream: null, unpublished: 4 })
    ui.confirm.mockResolvedValue(false)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(confirmText()).toContain('4 unpublished commit(s)')
  })

  it('does nothing when the person cancels', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue(clean)
    const host = await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(host.prepareWorktreeClose).not.toHaveBeenCalled()
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })

  it('stops before removal when the unsaved-work gate is cancelled', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue(clean)
    ui.confirm.mockResolvedValue(true)
    await render(fakeHost({ prepareWorktreeClose: vi.fn().mockResolvedValue(false) }))
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })

  it('reports a branch that could not be deleted', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue(clean)
    rt.vcs.worktreeRemove.mockResolvedValue({ branchDeleteError: 'not merged' })
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false })
    expect(setError).toHaveBeenLastCalledWith('Removed, but branch feat could not be deleted: not merged')
  })

  it('offers cleanup of a missing folder', async () => {
    rt.file.stat.mockRejectedValue(new RpcError('gone', 'ENOENT'))
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(confirmText()).toContain('The worktree folder is missing.')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false })
  })

  it('offers removal with an explicit warning when status is unavailable', async () => {
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(confirmText()).toContain('Git status could not be read')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: true })
  })

  it('keeps files when the unknown-status warning is cancelled', async () => {
    await render()
    await api.handleDeleteSelected([wt])
    expect(ui.confirm).toHaveBeenCalledTimes(1)
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })

  it('cleans up a missing folder even when Git status throws', async () => {
    rt.vcs.worktreeStatus.mockRejectedValue(new Error('not a git repository'))
    rt.file.stat.mockRejectedValue(new RpcError('gone', 'ENOENT'))
    ui.confirm.mockResolvedValue(true)
    await render()
    await api.handleDeleteSelected([wt])
    expect(confirmText()).toContain('The worktree folder is missing.')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false })
  })

  it('does not treat a filesystem permission error as a missing folder', async () => {
    rt.file.stat.mockRejectedValue(new Error('EACCES'))
    await render()
    await api.handleDeleteSelected([wt])
    expect(confirmText()).toContain('Git status could not be read')
    expect(confirmText()).not.toContain('The worktree folder is missing.')
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })

  it('silently completes cleanup when an unregistered checkout’s files were preserved', async () => {
    rt.vcs.worktreeRemove.mockResolvedValue({ preservedPath: wt.path })
    ui.confirm.mockResolvedValue(true)
    await render()
    await api.handleDeleteSelected([wt])
    expect(setError).toHaveBeenLastCalledWith(null)
  })

})

describe('other actions', () => {
  it('writes rename and recolor as metadata, creating it for an untracked checkout', async () => {
    const host = await render(fakeHost({ worktrees: [{ id: 'wt', path: wt.path, color: 'cyan', label: 'old', status: 'ready' }] }))
    act(() => api.makeCallbacks(wt, null).onRename(undefined))
    expect(host.setWorktree).toHaveBeenLastCalledWith({ id: 'wt', path: wt.path, color: 'cyan', status: 'ready' })
    act(() => api.makeCallbacks(wt, null).onRecolor('magenta'))
    expect(host.setWorktree).toHaveBeenLastCalledWith({ id: 'wt', path: wt.path, color: 'magenta', label: 'old', status: 'ready' })
    act(() => api.makeCallbacks({ ...wt, id: '/other', path: '/other' }, null).onRename('New'))
    expect(host.setWorktree).toHaveBeenLastCalledWith(expect.objectContaining({ path: '/other', label: 'New', status: 'ready' }))
  })

  it('refreshes after every action that ran', async () => {
    await render()
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onPublish() })
    await vi.waitFor(() => expect(onChanged).toHaveBeenCalled())
    expect(rt.vcs.push).toHaveBeenCalledWith({ cwd: wt.path, remote: 'origin', branch: 'feat' })
  })

  it('updates from the base ref and merges into its local branch', async () => {
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onUpdateFromBase() })
    await vi.waitFor(() => expect(rt.vcs.worktreeUpdateFrom).toHaveBeenCalledWith({ path: wt.path, from: 'origin/main' }))
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onMerge() })
    await vi.waitFor(() => expect(rt.vcs.worktreeMergeTo).toHaveBeenCalledWith({ cwd: '/repo', from: 'feat', to: 'main' }))
  })

  it('opens an existing branch as it is', async () => {
    await render()
    await act(async () => { await api.openBranch('origin/review') })
    expect(rt.vcs.worktreeCreate).toHaveBeenCalledWith({ branch: 'origin/review', existing: true })
  })

  it('runs the picked menu item', async () => {
    menu.mockResolvedValue('copyPath')
    ui.writeClipboard = vi.fn().mockResolvedValue(undefined)
    await render()
    await runWorktreeContextMenu({ ctx: ctx(clean, null), cb: api.makeCallbacks(wt, null), beginRename: vi.fn(), beginRecolor: vi.fn(), beginBranch: vi.fn() })
    expect(ui.writeClipboard).toHaveBeenCalledWith(wt.path)
  })
})

const pr = (state: string, extra: Partial<PrStatusResult> = {}): PrStatusResult => ({ number: 9, state, url: 'u', isDraft: false, checks: 'pass', ...extra })
function ctx(status: WorktreeStatusResult | undefined, p: WorktreePr | undefined, over: Partial<WorktreeMenuContext> & { primary?: boolean } = {}): WorktreeMenuContext {
  const isPrimary = !!over.primary
  return { isPrimary, state: worktreeState({ isPrimary }, status, p), baseRef: 'origin/main', upstream: status?.upstream ?? null, canCopy: false, ...over }
}
const ids = (c: WorktreeMenuContext) => worktreeMenuItems(c).filter((i) => i.id).map((i) => i.id)
const labels = (c: WorktreeMenuContext) => worktreeMenuItems(c).filter((i) => i.label).map((i) => i.label)

describe('row menu by state', () => {
  it('offers publishing for a branch never published', () => {
    const c = ctx({ ...clean, upstream: null, unpublished: 2 }, null)
    expect(ids(c)).toEqual(['publish', 'pr', 'update', 'merge', 'rename', 'color', 'delete'])
    expect(labels(c)).toContain('Publish and create pull request')
  })

  it('offers a PR, and a push only when there is something to push', () => {
    expect(ids(ctx(clean, null))).toEqual(['pr', 'update', 'merge', 'rename', 'color', 'delete'])
    expect(labels(ctx({ ...clean, ahead: 1 }, null))).toContain('Push 1 commit')
  })

  it('lands an open PR through the PR: no local merge', () => {
    const c = ctx({ ...clean, ahead: 3 }, pr('OPEN', { checks: 'fail' }))
    expect(ids(c)).toEqual(['publish', 'review', 'openPr', 'update', 'rename', 'color', 'delete'])
    expect(labels(c)[0]).toBe('#9 · open · checks failing')
    expect(labels(c)).toContain('Push 3 commits')
  })

  it('turns a merged PR into cleanup', () => {
    const c = ctx(clean, pr('MERGED'))
    expect(ids(c)).toEqual(['delete', 'openPr', 'rename', 'color'])
    expect(labels(c)).toContain('Remove worktree and branch…')
  })

  it('offers a new PR after a closed one', () => {
    expect(ids(ctx(clean, pr('CLOSED')))).toEqual(['openPr', 'pr', 'rename', 'color', 'delete'])
  })

  it('asks GitHub again when the PR is unknown, and never offers a new one', () => {
    expect(ids(ctx(clean, 'unknown'))).toEqual(['refresh', 'update', 'merge', 'rename', 'color', 'delete'].filter((id) => id !== 'merge'))
  })

  it('only pulls in the base checkout on the base branch', () => {
    const c = ctx({ ...clean, branch: 'main', upstream: 'origin/main' }, undefined, { primary: true })
    expect(ids(c)).toEqual(['pull', 'rename', 'color'])
    expect(labels(c)).toContain('Pull origin/main')
  })

  it('treats the base checkout on a feature branch like any branch, without merge or discard', () => {
    const c = ctx({ ...clean, branch: 'canvas-camera' }, pr('OPEN'), { primary: true })
    expect(ids(c)).toEqual(['review', 'openPr', 'update', 'rename', 'color'])
  })

  it('hides base actions without a base and adds copy path when the client can', () => {
    const c = ctx({ ...clean, upstream: null }, null, { baseRef: null, canCopy: true })
    expect(ids(c)).toEqual(['publish', 'pr', 'rename', 'color', 'copyPath', 'delete'])
  })

  it('starts a new worktree from a branch, but not from the base', () => {
    expect(ids(ctx(clean, null, { canBranch: true }))).toContain('branch')
    expect(ids(ctx({ ...clean, branch: 'main', upstream: 'origin/main' }, undefined, { primary: true, canBranch: true }))).not.toContain('branch')
  })

  it('says how far behind the base an update would catch up', () => {
    expect(labels(ctx(clean, null, { behindBase: 12 }))).toContain('Update from origin/main · 12 behind')
  })

  it('counts a multi-selection in discard', () => {
    expect(labels(ctx(clean, null, { deleteCount: 3 }))).toContain('Discard selected work (3)…')
  })
})

describe('bulk deletion', () => {
  const second = { ...wt, id: 'wt2', branch: 'second', path: '/repo/.cate/worktrees/second' }
  beforeEach(() => {
    rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, dirty: true, ahead: 2, unstaged: 1 })
    ui.confirm.mockResolvedValue(true)
  })

  it('confirms once for all worktrees and excludes the primary checkout', async () => {
    await render()
    let removed: string[] = []
    await act(async () => { removed = await api.handleDeleteSelected([wt, second, { ...wt, id: 'main', isPrimary: true }, wt]) })
    expect(ui.confirm).toHaveBeenCalledTimes(1)
    expect(confirmText()).toContain('Delete 2 worktrees?')
    expect(confirmText()).toContain('“feat”')
    expect(confirmText()).toContain('“second”')
    expect(confirmText()).toContain('uncommitted changes')
    expect(confirmText()).toContain('2 unpublished commit(s)')
    expect(removed).toEqual(['wt', 'wt2'])
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledTimes(2)
  })

  it('includes unreadable checkouts in the combined warning instead of blocking the batch', async () => {
    rt.vcs.worktreeStatus.mockResolvedValueOnce({ dirty: false, ahead: 0 }).mockRejectedValueOnce(new Error('offline'))
    await render()
    expect(await api.handleDeleteSelected([wt, second])).toEqual(['wt', 'wt2'])
    expect(ui.confirm).toHaveBeenCalledTimes(1)
    expect(confirmText()).toContain('Git status could not be read')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt2', force: true })
  })

  it('removes nothing when any selected worktree’s close guard is cancelled', async () => {
    await render(fakeHost({ prepareWorktreeClose: vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(false) }))
    expect(await api.handleDeleteSelected([wt, second])).toEqual([])
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })

  it('continues after a removal failure and returns only successful ids', async () => {
    rt.vcs.worktreeRemove.mockRejectedValueOnce(new Error('locked')).mockResolvedValueOnce({})
    await render()
    expect(await api.handleDeleteSelected([wt, second])).toEqual(['wt2'])
    expect(setError).toHaveBeenLastCalledWith(expect.stringContaining('locked'))
    expect(setBusy).toHaveBeenLastCalledWith(null)
  })

  it('cleans up a checkout that disappears while the confirmation is open', async () => {
    rt.vcs.worktreeStatus.mockResolvedValueOnce({ dirty: false, ahead: 0 }).mockResolvedValueOnce(null)
    rt.file.stat.mockRejectedValue(new RpcError('gone', 'ENOENT'))
    await render()
    expect(await api.handleDeleteSelected([wt])).toEqual(['wt'])
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false })
  })

  it('keeps a checkout if status disappears after confirmation', async () => {
    rt.vcs.worktreeStatus.mockResolvedValueOnce({ dirty: false, ahead: 0 }).mockResolvedValueOnce(null)
    await render()
    expect(await api.handleDeleteSelected([wt])).toEqual([])
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })
})
