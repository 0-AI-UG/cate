import type { WorktreeLosses } from '@workspace/repository/client'
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installMockClientUi } from '../../../../../test/clientUi'
import { ActionBar, HOVER_CLOSE_MS, HOVER_OPEN_MS } from '../../kernel/interaction'
import { WorktreeToolbarMenu } from './WorktreeToolbarMenu'
import type { PrStatusResult, WorktreeStatusResult } from '@workspace/repository/contract'
import { fakeHost, fakeVcs, installFakeRuntime, mount, type Mounted } from './testing'

const clean: WorktreeStatusResult = { branch: 'a', dirty: false, ahead: 0, behind: 0, staged: 0, unstaged: 0, untracked: 0, upstream: 'origin/a', unpublished: 0, atRisk: 0, base: { ref: 'origin/main', ahead: 0, behind: 0 } }
const pr = (number: number, state: string, extra: Partial<PrStatusResult> = {}): PrStatusResult => ({ number, state, url: `https://github.com/o/r/pull/${number}`, isDraft: false, checks: 'pass', ahead: 0, ...extra })
const settle = () => act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve() })

// The window's menu, as the client's.
vi.mock('./colorMenu', async () => {
  const { clientUi } = await import('@kernel/interaction')
  return { showColorMenu: (entries: (swatches: unknown) => never[], { anchor }: { anchor?: never }) => clientUi().showContextMenu(entries({ type: 'custom', key: 'color' }), { anchor }) }
})

let m: Mounted
let rt: ReturnType<typeof installFakeRuntime>
const trigger = ({ onClick }: { onClick: () => void }) =>
  <button onClick={onClick}>Parallel worktrees</button>

beforeEach(() => {
  rt = installFakeRuntime(fakeVcs(() => ({
    branch: 'main',
    worktrees: [
      { path: '/repo', branch: 'main', isBare: false, isCurrent: true },
      { path: '/repo/.cate/worktrees/a', branch: 'a', isBare: false, isCurrent: false },
    ],
  })))
  installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue(null) })
  m = mount()
})
afterEach(() => { m.unmount(); rt.uninstall(); document.body.innerHTML = '' })

it('lists worktrees and launches a terminal on this canvas', async () => {
  const host = fakeHost({
    worktrees: [{ id: 'a', path: '/repo/.cate/worktrees/a', color: 'cyan', label: 'Feature A', status: 'ready' }],
    panels: [{ id: 'c', type: 'terminal', title: 'C', worktreeId: 'a', fields: {} }],
  })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await act(async () => { await Promise.resolve() })
  expect(document.body.textContent).toContain('Feature A')
  expect(document.body.textContent).toContain('main')
  const terminals = document.body.querySelectorAll<HTMLElement>('[aria-label="Terminal"]')
  await act(async () => terminals[1].click())
  expect(host.launchInWorktree).toHaveBeenCalledWith(expect.objectContaining({ id: 'a' }), 'terminal', { canvasPanelId: 'canvas' })
})

it('offers git init outside a repository', async () => {
  rt.uninstall()
  rt = installFakeRuntime(fakeVcs(() => null))
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost())
  await act(async () => m.button('Parallel worktrees').click())
  const init = [...document.body.querySelectorAll('button')].find((b) => b.textContent === 'Initialize git repository')!
  await act(async () => init.click())
  expect(rt.vcs.init).toHaveBeenCalledWith({ cwd: '/repo' })
})


const worktreeRow = (label: string) => [...document.body.querySelectorAll<HTMLElement>('[aria-selected]')]
  .find((row) => [...row.querySelectorAll('span')].some((span) => span.textContent === label))!
const clickRow = (label: string, shiftKey = false) => act(async () => {
  worktreeRow(label).dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey }))
})

it('extends existing row selection with Shift and keeps all normal controls', async () => {
  const menu = vi.fn().mockResolvedValue(null)
  installMockClientUi({ showContextMenu: menu })
  const host = fakeHost({ worktrees: [{ id: 'a', path: '/repo/.cate/worktrees/a', color: 'cyan', label: 'Feature A', status: 'ready' }] })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await clickRow('main')
  await clickRow('Feature A', true)
  expect(worktreeRow('main').getAttribute('aria-selected')).toBe('true')
  expect(worktreeRow('Feature A').getAttribute('aria-selected')).toBe('true')
  expect(host.focusWorktree).toHaveBeenCalledTimes(1)
  expect(document.body.querySelectorAll('input[type="checkbox"]')).toHaveLength(0)
  expect(document.body.querySelectorAll('[aria-label="More actions"]')).toHaveLength(2)
  expect(document.body.textContent).toContain('New worktree…')
  expect(document.body.textContent).not.toContain('Cancel')
  await clickRow('Feature A')
  expect(worktreeRow('main').getAttribute('aria-selected')).toBe('false')
  expect(worktreeRow('Feature A').getAttribute('aria-selected')).toBe('true')
  await clickRow('Feature A')
  expect(worktreeRow('Feature A').getAttribute('aria-selected')).toBe('false')
})

it('Shift-selects a range and applies the existing discard action to the selection', async () => {
  rt.uninstall()
  rt = installFakeRuntime(fakeVcs(() => ({
    branch: 'main',
    worktrees: [
      { path: '/repo', branch: 'main', isBare: false, isCurrent: true },
      ...['a', 'b', 'c'].map((branch) => ({ path: `/repo/.cate/worktrees/${branch}`, branch, isBare: false, isCurrent: false })),
    ],
  })))
  const menu = vi.fn().mockResolvedValue('delete')
  const ui = installMockClientUi({ showContextMenu: menu })
  ui.confirm.mockResolvedValue(true)
  rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, branch: 'a' })
  rt.vcs.worktreeRemove.mockRejectedValueOnce(new Error('locked')).mockResolvedValue({})
  const host = fakeHost({ worktrees: ['a', 'b', 'c'].map((id) => ({ id, path: `/repo/.cate/worktrees/${id}`, color: 'cyan', status: 'ready' })) })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await clickRow('a')
  await clickRow('c', true)
  expect(['a', 'b', 'c'].every((id) => worktreeRow(id).getAttribute('aria-selected') === 'true')).toBe(true)
  await act(async () => worktreeRow('b').querySelector<HTMLButtonElement>('[aria-label="More actions"]')!.click())
  expect(menu).toHaveBeenCalledWith(expect.arrayContaining([expect.objectContaining({ id: 'delete', label: 'Discard selected work (3)…' })]), expect.objectContaining({ anchor: expect.any(Object) }))
  expect(ui.confirm).toHaveBeenCalledTimes(1)
  expect(rt.vcs.worktreeRemove.mock.calls.map(([args]) => args.worktreeId)).toEqual(['a', 'b', 'c'])
  expect(worktreeRow('a').getAttribute('aria-selected')).toBe('true')
  expect(worktreeRow('b').getAttribute('aria-selected')).toBe('false')
  expect(worktreeRow('c').getAttribute('aria-selected')).toBe('false')
  expect(ui.showError).toHaveBeenCalledExactlyOnceWith(expect.stringContaining('locked'))
})

it('silently completes removal when a leftover folder is preserved', async () => {
  const ui = installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue('delete') })
  ui.confirm.mockResolvedValue(true)
  rt.vcs.worktreeRemove.mockResolvedValue({ preservedPath: '/repo/.cate/worktrees/a' })
  const host = fakeHost({ worktrees: [{ id: 'a', path: '/repo/.cate/worktrees/a', color: 'cyan', label: 'Feature A', status: 'ready' }] })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await clickRow('Feature A')
  await act(async () => worktreeRow('Feature A').querySelector<HTMLButtonElement>('[aria-label="More actions"]')!.click())
  expect(document.body.textContent).not.toContain('Leftover folder')
  expect(document.body.querySelector('.text-danger')).toBeNull()
  expect(document.body.querySelector('[role="status"]')).toBeNull()
  expect(worktreeRow('Feature A').getAttribute('aria-selected')).toBe('false')
})


it('shows only a centered spinner until Git confirms whether this is a repository', async () => {
  rt.uninstall()
  let finish!: (status: null) => void
  rt = installFakeRuntime(fakeVcs(() => new Promise((resolve) => { finish = resolve })))
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost())
  await act(async () => m.button('Parallel worktrees').click())
  expect(document.body.querySelector('[aria-label="Loading worktrees"]')).not.toBeNull()
  expect(document.body.textContent).not.toContain('Initialize git repository')
  expect(document.body.textContent).not.toContain('New worktree')
  await act(async () => finish(null))
  expect(document.body.querySelector('[aria-label="Loading worktrees"]')).toBeNull()
  expect(document.body.textContent).toContain('Initialize git repository')
})


it('blocks panel launches and metadata edits while deletion is pending', async () => {
  const ui = installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue('delete') })
  ui.confirm.mockResolvedValue(true)
  rt.vcs.worktreeStatus.mockResolvedValue({ ...clean, branch: 'a' })
  let finish!: () => void
  const worktreeLosses = vi.fn(() => new Promise<WorktreeLosses>((resolve) => { finish = () => resolve({ count: 0, lost: null, discard: [] }) }))
  const host = fakeHost({ worktreeLosses, worktrees: [{ id: 'a', path: '/repo/.cate/worktrees/a', color: 'cyan', label: 'Feature A', status: 'ready' }] })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await clickRow('Feature A')
  await act(async () => worktreeRow('Feature A').querySelector<HTMLButtonElement>('[aria-label="More actions"]')!.click())
  // The selected row stays visible while its panels are asked about their work.
  const row = worktreeRow('Feature A')
  const launch = row.querySelector<HTMLElement>('[aria-label="Terminal"]')!
  expect(launch.getAttribute('aria-disabled')).toBe('true')
  expect(launch.draggable).toBe(false)
  await act(async () => launch.click())
  expect(host.launchInWorktree).not.toHaveBeenCalled()
  await act(async () => row.querySelector('span')!.dispatchEvent(new MouseEvent('dblclick', { bubbles: true })))
  expect(row.querySelector('input')).toBeNull()
  await act(async () => finish())
  expect(row.querySelector('[aria-label="Terminal"]')!.getAttribute('aria-disabled')).toBe('false')
})


const featureA = { id: 'a', path: '/repo/.cate/worktrees/a', color: 'cyan', label: 'Feature A', status: 'ready' as const }

it('says where the work stands, and reads it again after an action', async () => {
  const ui = installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue('publish') })
  rt.vcs.worktreeStatus.mockImplementation(async ({ path }: { path: string }) => path === '/repo'
    ? { ...clean, branch: 'main', upstream: 'origin/main' }
    : { ...clean, dirty: true, unstaged: 2, upstream: null, unpublished: 3, base: { ref: 'origin/main', ahead: 3, behind: 12 } })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost({ worktrees: [featureA] }))
  await act(async () => m.button('Parallel worktrees').click())
  await settle()
  const row = worktreeRow('Feature A')
  expect(row.textContent).toContain('2 uncommitted')
  expect(row.textContent).not.toContain('behind')
  expect(worktreeRow('main').textContent).toBe('mainbase')
  // The base checkout on the base branch is never asked about a PR.
  expect(rt.vcs.prStatus).toHaveBeenCalledTimes(1)
  await act(async () => row.querySelector<HTMLButtonElement>('[aria-label="More actions"]')!.click())
  await settle()
  expect(rt.vcs.push).toHaveBeenCalledWith({ cwd: '/repo/.cate/worktrees/a' })
  // The row is read again after the action.
  expect(rt.vcs.worktreeStatus.mock.calls.length).toBeGreaterThan(2)
  expect(ui.showContextMenu).toHaveBeenCalledWith(expect.arrayContaining([expect.objectContaining({ label: 'Update from origin/main · 12 behind' })]), expect.anything())
})

it('shows the PR with its checks, also for the base checkout on a feature branch', async () => {
  rt.uninstall()
  rt = installFakeRuntime(fakeVcs(() => ({
    branch: 'camera',
    worktrees: [
      { path: '/repo', branch: 'camera', isBare: false, isCurrent: true },
      { path: '/repo/.cate/worktrees/a', branch: 'a', isBare: false, isCurrent: false },
    ],
  })))
  rt.vcs.worktreeStatus.mockImplementation(async ({ path }: { path: string }) => ({ ...clean, branch: path === '/repo' ? 'camera' : 'a', ahead: path === '/repo' ? 0 : 2 }))
  rt.vcs.prStatus.mockImplementation(async ({ path }: { path: string }) => path === '/repo' ? pr(891, 'OPEN') : pr(889, 'OPEN', { checks: 'fail' }))
  installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue(null) })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost({ worktrees: [featureA] }))
  await act(async () => m.button('Parallel worktrees').click())
  await settle()
  expect(worktreeRow('camera').textContent).toContain('#891 open')
  expect(worktreeRow('Feature A').textContent).toContain('#889 checks failing')
})

it('says when GitHub could not be asked, and asks again from the menu', async () => {
  rt.vcs.worktreeStatus.mockResolvedValue(clean)
  rt.vcs.prStatus.mockRejectedValue(new Error('offline'))
  installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue('refresh') })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost({ worktrees: [featureA] }))
  await act(async () => m.button('Parallel worktrees').click())
  await settle()
  expect(worktreeRow('Feature A').textContent).toContain('PR unknown')
  const before = rt.vcs.prStatus.mock.calls.length
  await act(async () => worktreeRow('Feature A').querySelector<HTMLButtonElement>('[aria-label="More actions"]')!.click())
  await settle()
  expect(rt.vcs.prStatus.mock.calls.length).toBeGreaterThan(before)
})

it('collapses merged worktrees into one line that cleans them up', async () => {
  rt.uninstall()
  rt = installFakeRuntime(fakeVcs(() => ({
    branch: 'main',
    worktrees: [
      { path: '/repo', branch: 'main', isBare: false, isCurrent: true },
      ...['a', 'b', 'c'].map((b) => ({ path: `/repo/.cate/worktrees/${b}`, branch: b, isBare: false, isCurrent: false })),
    ],
  })))
  rt.vcs.worktreeStatus.mockImplementation(async ({ path }: { path: string }) => ({ ...clean, branch: path === '/repo' ? 'main' : path.slice(-1), upstream: path === '/repo' ? 'origin/main' : 'origin/x' }))
  rt.vcs.prStatus.mockImplementation(async ({ path }: { path: string }) => path.endsWith('/c') ? pr(5, 'OPEN') : pr(path.endsWith('/a') ? 3 : 4, 'MERGED'))
  const ui = installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue(null) })
  ui.confirm.mockResolvedValue(true)
  const host = fakeHost({ worktrees: ['a', 'b', 'c'].map((id) => ({ id, path: `/repo/.cate/worktrees/${id}`, color: 'cyan', status: 'ready' as const })) })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await settle()
  expect(worktreeRow('a')).toBeUndefined()
  expect(worktreeRow('c')).toBeDefined()
  expect(document.body.textContent).toContain('2 merged (#3, #4)')
  // A range over the collapsed rows leaves them out.
  await clickRow('main')
  await clickRow('c', true)
  await act(async () => [...document.body.querySelectorAll<HTMLButtonElement>('[aria-expanded="false"]')].find((b) => b.textContent!.includes('2 merged'))!.click())
  expect(['a', 'b', 'c'].map((name) => worktreeRow(name).getAttribute('aria-selected'))).toEqual(['false', 'false', 'true'])
  const cleanUp = [...document.body.querySelectorAll('button')].find((b) => b.textContent === 'Clean up')!
  await act(async () => cleanUp.click())
  await settle()
  expect(ui.confirm).toHaveBeenCalledTimes(1)
  expect(rt.vcs.worktreeRemove.mock.calls.map(([args]) => args.worktreeId)).toEqual(['a', 'b'])
})

it('says when the fetch failed and retries it', async () => {
  rt.vcs.worktreeStatus.mockResolvedValue(clean)
  rt.vcs.fetch.mockRejectedValueOnce(new Error('offline'))
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost({ root: '/other', worktrees: [featureA] }))
  await act(async () => m.button('Parallel worktrees').click())
  await settle()
  const retry = [...document.body.querySelectorAll('button')].find((b) => b.textContent === 'Retry')!
  await act(async () => retry.click())
  await settle()
  expect(rt.vcs.fetch).toHaveBeenCalledTimes(2)
  expect(document.body.textContent).not.toContain('Couldn’t fetch')
})

it('has every list\'s keys: arrows move, Enter picks, down to New worktree', async () => {
  const host = fakeHost({ worktrees: [featureA] })
  await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, host)
  await act(async () => m.button('Parallel worktrees').click())
  await settle()
  const key = (name: string) => act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true })) })
  expect(document.activeElement!.getAttribute('aria-label')).toBe('Worktrees')
  await key('ArrowDown')
  await key('ArrowDown')
  await key('Enter')
  expect(host.focusWorktree).toHaveBeenCalledWith('a')
  await key('End')
  await key('Enter')
  expect(document.activeElement!.getAttribute('aria-label')).toBe('New worktree')
})

describe('hovering', () => {
  afterEach(() => { vi.useRealTimers() })
  const over = (element: Element, type: 'mouseover' | 'mouseout') => act(async () => {
    element.dispatchEvent(new MouseEvent(type, { bubbles: true, relatedTarget: document.body }))
    await vi.advanceTimersByTimeAsync(Math.max(HOVER_OPEN_MS, HOVER_CLOSE_MS) + 1)
  })
  const menu = () => document.body.querySelector('[data-worktree-menu]')
  // The flyout slides back before it unmounts.
  const gone = () => act(async () => { await vi.advanceTimersByTimeAsync(300) })
  const open = async () => {
    vi.useFakeTimers()
    await m.render(<ActionBar><WorktreeToolbarMenu canvasPanelId="canvas" renderTrigger={trigger} /></ActionBar>, fakeHost({ worktrees: [featureA] }))
    await over(m.button('Parallel worktrees'), 'mouseover')
    await settle()
    expect(menu()).not.toBeNull()
    // Focus goes to the list, so its digits show and work at once.
    expect(document.activeElement!.getAttribute('aria-label')).toBe('Worktrees')
    expect([...document.body.querySelectorAll('[data-key]')].map((e) => e.getAttribute('data-key'))).toEqual(['1', '2', '3'])
  }

  it('shows a row\'s buttons only while it is pointed at', async () => {
    await open()
    const row = worktreeRow('Feature A')
    const shown = () => !row.querySelector('[aria-label="More actions"]')!.parentElement!.classList.contains('hidden')
    expect(shown()).toBe(false)
    await act(async () => { row.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })) })
    expect(shown()).toBe(true)
    await act(async () => { row.dispatchEvent(new MouseEvent('mouseout', { bubbles: true, relatedTarget: menu() })) })
    expect(shown()).toBe(false)
  })

  it('closes when left', async () => {
    await open()
    await over(menu()!, 'mouseout')
    await gone()
    expect(menu()).toBeNull()
  })

  it('stays open once a new worktree was started, even with the field unfocused', async () => {
    await open()
    await act(async () => [...document.body.querySelectorAll('button')].find((b) => b.textContent === 'New worktree…')!.click())
    await act(async () => (document.activeElement as HTMLElement).blur())
    await over(menu()!, 'mouseout')
    expect(menu()).not.toBeNull()
    await act(async () => { document.body.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })) })
    await gone()
    expect(menu()).toBeNull()
  })
})
