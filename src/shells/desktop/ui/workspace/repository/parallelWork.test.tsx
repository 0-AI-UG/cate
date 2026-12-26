import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import { installMockClientUi } from '../../../../../test/clientUi'
import type { JoinedWorktree, PrStatusResult, WorktreeStatusResult } from '@workspace/repository/contract'
import { worktreeState, type RepositoryHost, type WorktreePr } from '@workspace/repository/client'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { runWorktreeContextMenu, useParallelWork, worktreeMenuItems, type ParallelWork, type WorktreeMenuContext } from './parallelWork'
import type { MenuRow } from '../../kernel/interaction'
import { fakeHost, installFakeRuntime, mount, type Mounted } from './testing'

// The window's menu, as the client's.
vi.mock('./colorMenu', async () => {
  const { clientUi } = await import('@kernel/interaction')
  return { showColorMenu: (entries: (swatches: unknown) => never[], { anchor }: { anchor?: never }) => clientUi().showContextMenu(entries({ type: 'custom', key: 'color' }), { anchor }) }
})

let m: Mounted
let rt: ReturnType<typeof installFakeRuntime>
let ui: ReturnType<typeof installMockClientUi>
const menu = vi.fn<(items: ContextMenuItem[]) => Promise<string | null>>()
const confirmText = (i = 0) => String(ui.confirm.mock.calls[i]?.[0 as never])
let api: ParallelWork
const setError = vi.fn()
const setBusy = vi.fn()
const onChanged = vi.fn()
const clean: WorktreeStatusResult = { branch: 'feat', dirty: false, ahead: 0, behind: 0, staged: 0, unstaged: 0, untracked: 0, upstream: 'origin/feat', unpublished: 0, atRisk: 0, base: { ref: 'origin/main', ahead: 0, behind: 0 } }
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
    rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, dirty: true, ahead: 2, atRisk: 2, unstaged: 1 })
    ui.confirm.mockResolvedValue(true)
    await render(fakeHost({ worktreeLosses: vi.fn(async () => ({ count: 2, lost: '1 running program', discard: ['t'] })) }))
    await act(async () => { await api.handleDeleteSelected([wt]) })
    const message = confirmText()
    expect(message).toContain('Its 2 open panels will be closed.')
    expect(message).toContain('uncommitted changes')
    expect(message).toContain('2 unpublished commit(s)')
    expect(message).toContain('WARNING: 1 running program will be lost.')
    // The one question covers the panels: their work goes with the removal.
    expect(ui.confirm).toHaveBeenCalledTimes(1)
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: true, discard: ['t'] })
    expect(setBusy).toHaveBeenLastCalledWith(null)
  })

  it('warns about exactly the commits that are nowhere else', async () => {
    ui.confirm.mockResolvedValue(false)
    await render()
    const warning = async (status: Partial<WorktreeStatusResult>, p: PrStatusResult | Error | null) => {
      ui.confirm.mockClear()
      rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, upstream: null, ...status })
      if (p instanceof Error) rt.vcs.prStatus.mockRejectedValue(p)
      else rt.vcs.prStatus.mockResolvedValue(p)
      await api.handleDeleteSelected([wt])
      return /WARNING: .*/.exec(confirmText())?.[0] ?? null
    }
    expect(await warning({ unpublished: 4, atRisk: 4 }, null)).toBe('WARNING: 4 unpublished commit(s) will be lost.')
    // Local commits of the base are on the base's branch too.
    expect(await warning({ unpublished: 4, atRisk: 0 }, null)).toBeNull()
    // Squash merged: git sees them nowhere, the PR has them.
    expect(await warning({ unpublished: 3, atRisk: 3 }, pr('MERGED', { ahead: 0 }))).toBeNull()
    expect(await warning({ unpublished: 3, atRisk: 3 }, pr('MERGED', { ahead: 1 }))).toBe('WARNING: 1 unpublished commit(s) will be lost.')
    // Without evidence it warns.
    expect(await warning({ unpublished: 3, atRisk: 3 }, pr('MERGED', { ahead: null }))).toContain('3 unpublished')
    expect(await warning({ unpublished: 3, atRisk: 3 }, new Error('offline'))).toContain('3 unpublished')
    expect(await warning({ atRisk: null }, null)).toContain('could not be checked')
  })

  it('does nothing when the person cancels', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue(clean)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })

  it('removes nothing when the work in its panels cannot be read', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue(clean)
    ui.confirm.mockResolvedValue(true)
    await render(fakeHost({ worktreeLosses: vi.fn().mockRejectedValue(new Error('offline')) }))
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(ui.confirm).not.toHaveBeenCalled()
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
    expect(setError).toHaveBeenLastCalledWith(expect.stringContaining('offline'))
  })

  it('reports a branch that could not be deleted', async () => {
    rt.vcs.worktreeStatus.mockResolvedValue(clean)
    rt.vcs.worktreeRemove.mockResolvedValue({ branchDeleteError: 'not merged' })
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false, discard: [] })
    expect(setError).toHaveBeenLastCalledWith('Removed, but branch feat could not be deleted: not merged')
  })

  it('offers cleanup of a missing folder', async () => {
    rt.file.stat.mockRejectedValue(new RpcError('gone', 'ENOENT'))
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(confirmText()).toContain('The worktree folder is missing.')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false, discard: [] })
  })

  it('offers removal with an explicit warning when status is unavailable', async () => {
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { await api.handleDeleteSelected([wt]) })
    expect(confirmText()).toContain('Git status could not be read')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: true, discard: [] })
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
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false, discard: [] })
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
  it('writes rename and recolor as metadata, and leaves a checkout the runtime has not added yet to it', async () => {
    const host = await render(fakeHost({ worktrees: [{ id: 'wt', path: wt.path, color: 'cyan', label: 'old', status: 'ready' }] }))
    act(() => api.makeCallbacks(wt, null).onRename(undefined))
    expect(host.setWorktree).toHaveBeenLastCalledWith({ id: 'wt', path: wt.path, color: 'cyan', status: 'ready' })
    act(() => api.makeCallbacks(wt, null).onRecolor('magenta'))
    expect(host.setWorktree).toHaveBeenLastCalledWith({ id: 'wt', path: wt.path, color: 'magenta', label: 'old', status: 'ready' })
    act(() => api.makeCallbacks({ ...wt, id: '/other', path: '/other' }, null).onRename('New'))
    expect(host.setWorktree).toHaveBeenCalledTimes(2)
    expect(setError).toHaveBeenLastCalledWith(expect.stringContaining('still adding this worktree'))
  })

  it('refreshes after every action that ran', async () => {
    await render()
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onPublish() })
    await vi.waitFor(() => expect(onChanged).toHaveBeenCalled())
    expect(rt.vcs.push).toHaveBeenCalledWith({ cwd: wt.path })
  })

  it('updates from the base ref and merges into its local branch', async () => {
    ui.confirm.mockResolvedValue(true)
    await render()
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onUpdateFromBase() })
    await vi.waitFor(() => expect(rt.vcs.worktreeUpdateFrom).toHaveBeenCalledWith({ path: wt.path, from: 'origin/main' }))
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onMerge() })
    await vi.waitFor(() => expect(rt.vcs.worktreeMergeTo).toHaveBeenCalledWith({ cwd: '/repo', from: 'feat', to: 'main' }))
    expect(confirmText()).toBe('Merge feat into main?')
  })

  describe('checking out the base', () => {
    const primary: JoinedWorktree = { ...wt, id: 'main', path: '/repo', isPrimary: true, isCurrent: true }
    const checkOut = async () => {
      menu.mockResolvedValue('checkoutBase')
      await render()
      await runWorktreeContextMenu({ ctx: ctx(clean, null, { primary: true }), cb: api.makeCallbacks(primary, 'origin/main'), beginRename: vi.fn(), beginBranch: vi.fn() })
      await vi.waitFor(() => expect(setBusy).toHaveBeenLastCalledWith(null))
    }

    it('switches the main checkout to the local base branch and brings it up to the remote', async () => {
      rt.vcs.worktreeStatus.mockResolvedValue(clean)
      await checkOut()
      expect(rt.vcs.checkout).toHaveBeenCalledWith({ cwd: '/repo', branch: 'main' })
      expect(rt.vcs.worktreeUpdateFrom).toHaveBeenCalledWith({ path: '/repo', from: 'origin/main' })
      expect(setError).toHaveBeenLastCalledWith(null)
    })

    it('changes nothing while there are uncommitted changes', async () => {
      rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, dirty: true })
      await checkOut()
      expect(rt.vcs.checkout).not.toHaveBeenCalled()
      expect(setError).toHaveBeenLastCalledWith('Commit or stash changes before checking out origin/main.')
    })

    it('says why git refused, and does not update the branch it is still on', async () => {
      rt.vcs.worktreeStatus.mockResolvedValue(clean)
      rt.vcs.checkout.mockRejectedValue(new Error("'main' is already used by worktree at '/other'"))
      await checkOut()
      expect(rt.vcs.worktreeUpdateFrom).not.toHaveBeenCalled()
      expect(setError).toHaveBeenLastCalledWith(expect.stringContaining('already used by worktree'))
    })
  })

  it('updates the main checkout from the base while it is on another branch', async () => {
    await render()
    await act(async () => { api.makeCallbacks({ ...wt, path: '/repo', isPrimary: true }, 'origin/main').onUpdateFromBase() })
    await vi.waitFor(() => expect(rt.vcs.worktreeUpdateFrom).toHaveBeenCalledWith({ path: '/repo', from: 'origin/main' }))
  })

  it('says when a local merge has to switch the main checkout', async () => {
    rt.vcs.worktreeList.mockResolvedValue([
      { path: '/repo', branch: 'rootwork', isBare: false, isCurrent: true },
      { path: wt.path, branch: 'feat', isBare: false, isCurrent: false },
    ])
    await render()
    await act(async () => { api.makeCallbacks(wt, 'origin/main').onMerge() })
    await vi.waitFor(() => expect(confirmText()).toContain('the main checkout will switch to it from rootwork'))
    expect(rt.vcs.worktreeMergeTo).not.toHaveBeenCalled()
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
    await runWorktreeContextMenu({ ctx: ctx(clean, null), cb: api.makeCallbacks(wt, null), beginRename: vi.fn(), beginBranch: vi.fn() })
    expect(ui.writeClipboard).toHaveBeenCalledWith(wt.path)
  })
})

const pr = (state: string, extra: Partial<PrStatusResult> = {}): PrStatusResult => ({ number: 9, state, url: 'u', isDraft: false, checks: 'pass', ahead: 0, ...extra })
function ctx(status: WorktreeStatusResult | undefined, p: WorktreePr | undefined, over: Partial<WorktreeMenuContext> & { primary?: boolean } = {}): WorktreeMenuContext {
  const isPrimary = !!over.primary
  return { isPrimary, state: worktreeState({ isPrimary }, status, p), baseRef: 'origin/main', upstream: status?.upstream ?? null, canCopy: false, ...over }
}
const menuRows = (c: WorktreeMenuContext) => worktreeMenuItems(c, { type: 'custom', key: 'color', node: null }).filter((i): i is MenuRow => i.type === undefined)
const ids = (c: WorktreeMenuContext) => menuRows(c).filter((i) => i.enabled !== false).map((i) => i.id)
const labels = (c: WorktreeMenuContext) => menuRows(c).map((i) => i.label)

describe('row menu by state', () => {
  it('offers publishing for a branch never published', () => {
    const c = ctx({ ...clean, upstream: null, unpublished: 2 }, null)
    expect(ids(c)).toEqual(['publish', 'pr', 'update', 'merge', 'rename', 'delete'])
    expect(labels(c)).toContain('Publish and create pull request')
  })

  it('offers a PR, and a push only when there is something to push', () => {
    expect(ids(ctx(clean, null))).toEqual(['pr', 'update', 'merge', 'rename', 'delete'])
    expect(labels(ctx({ ...clean, ahead: 1 }, null))).toContain('Push 1 commit')
  })

  it('lands an open PR through the PR: no local merge', () => {
    const c = ctx({ ...clean, ahead: 3 }, pr('OPEN', { checks: 'fail' }))
    expect(ids(c)).toEqual(['publish', 'review', 'openPr', 'update', 'rename', 'delete'])
    expect(labels(c)[0]).toBe('#9 · open · checks failing')
    expect(labels(c)).toContain('Push 3 commits')
  })

  it('turns a merged PR into cleanup', () => {
    const c = ctx(clean, pr('MERGED'))
    expect(ids(c)).toEqual(['delete', 'openPr', 'rename'])
    expect(labels(c)).toContain('Remove worktree and branch…')
  })

  it('offers a new PR after a closed one', () => {
    expect(ids(ctx(clean, pr('CLOSED')))).toEqual(['openPr', 'pr', 'rename', 'delete'])
  })

  it('can still land the work when GitHub can not be asked', () => {
    expect(ids(ctx(clean, 'unknown'))).toEqual(['pr', 'refresh', 'update', 'merge', 'rename', 'delete'])
  })

  it('never offers a new PR for a checkout made from one', () => {
    for (const p of [null, 'unknown', pr('CLOSED')] as const) expect(ids(ctx(clean, p, { fromPr: true }))).not.toContain('pr')
  })

  it('counts what a push adds to a fork\'s PR, whose branch has no upstream here', () => {
    const fork = { ...clean, upstream: null, unpublished: 8 }
    expect(labels(ctx(fork, pr('OPEN', { ahead: 1 })))).toContain('Push 1 commit')
    expect(ids(ctx(fork, pr('OPEN', { ahead: 0 })))).not.toContain('publish')
  })

  it('does not take work past a merged PR for merged', () => {
    const c = ctx({ ...clean, upstream: null, unpublished: 1 }, pr('MERGED', { ahead: 1 }))
    expect(ids(c)).toEqual(['publish', 'pr', 'update', 'merge', 'rename', 'delete'])
  })

  it('only pulls in the base checkout on the base branch', () => {
    const c = ctx({ ...clean, branch: 'main', upstream: 'origin/main' }, undefined, { primary: true })
    expect(ids(c)).toEqual(['pull', 'rename'])
    expect(labels(c)).toContain('Pull origin/main')
  })

  it('treats the base checkout on a feature branch like any branch, without merge or discard', () => {
    const c = ctx({ ...clean, branch: 'canvas-camera' }, pr('OPEN'), { primary: true })
    expect(ids(c)).toEqual(['checkoutBase', 'review', 'openPr', 'update', 'rename'])
    expect(labels(c)).toContain('Check out origin/main')
  })

  it('offers checking out the base only in the base checkout, while it is on another branch', () => {
    const offered = (c: WorktreeMenuContext) => ids(c).includes('checkoutBase')
    for (const p of [null, 'unknown', pr('OPEN'), pr('MERGED'), pr('CLOSED')] as const) expect(offered(ctx(clean, p, { primary: true }))).toBe(true)
    expect(offered(ctx({ ...clean, branch: 'main' }, undefined, { primary: true }))).toBe(false)
    expect(offered(ctx(clean, null))).toBe(false)
    expect(offered(ctx(clean, null, { primary: true, baseRef: null }))).toBe(false)
  })

  it('hides base actions without a base and adds copy path when the client can', () => {
    const c = ctx({ ...clean, upstream: null }, null, { baseRef: null, canCopy: true })
    expect(ids(c)).toEqual(['publish', 'pr', 'rename', 'copyPath', 'delete'])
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
    rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, dirty: true, ahead: 2, atRisk: 2, unstaged: 1 })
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
    rt.vcs.worktreeStatus.mockResolvedValueOnce(clean).mockRejectedValueOnce(new Error('offline'))
    await render()
    expect(await api.handleDeleteSelected([wt, second])).toEqual(['wt', 'wt2'])
    expect(ui.confirm).toHaveBeenCalledTimes(1)
    expect(confirmText()).toContain('Git status could not be read')
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt2', force: true, discard: [] })
  })

  it('continues after a removal failure and returns only successful ids', async () => {
    rt.vcs.worktreeRemove.mockRejectedValueOnce(new Error('locked')).mockResolvedValueOnce({})
    await render()
    expect(await api.handleDeleteSelected([wt, second])).toEqual(['wt2'])
    expect(setError).toHaveBeenLastCalledWith(expect.stringContaining('locked'))
    expect(setBusy).toHaveBeenLastCalledWith(null)
  })

  it('cleans up a checkout that disappears while the confirmation is open', async () => {
    rt.vcs.worktreeStatus.mockResolvedValueOnce(clean).mockResolvedValueOnce(null)
    rt.file.stat.mockRejectedValue(new RpcError('gone', 'ENOENT'))
    await render()
    expect(await api.handleDeleteSelected([wt])).toEqual(['wt'])
    expect(rt.vcs.worktreeRemove).toHaveBeenCalledWith({ worktreeId: 'wt', force: false, discard: [] })
  })

  it('keeps a checkout if status disappears after confirmation', async () => {
    rt.vcs.worktreeStatus.mockResolvedValueOnce(clean).mockResolvedValueOnce(null)
    await render()
    expect(await api.handleDeleteSelected([wt])).toEqual([])
    expect(rt.vcs.worktreeRemove).not.toHaveBeenCalled()
  })
})
