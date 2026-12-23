import { act } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import type { JoinedWorktree } from '@workspace/repository/contract'
import { CreateWorktreeForm } from './CreateWorktreeForm'
import { installFakeRuntime, mount, type Mounted } from './testing'

let m: Mounted
let rt: ReturnType<typeof installFakeRuntime>
const branch = (name: string, isRemote = false) => ({ name, current: false, commit: 'a', label: '', isRemote })
const worktrees: JoinedWorktree[] = [
  { id: '/repo', path: '/repo', branch: 'main', isPrimary: true, isCurrent: true, isOrphan: false },
  { id: 'a', path: '/repo/.cate/worktrees/a', branch: 'feature-a', label: 'Feature A', isPrimary: false, isCurrent: false, isOrphan: false },
]
beforeEach(() => {
  rt = installFakeRuntime()
  rt.vcs.branchList.mockResolvedValue({
    current: 'main',
    branches: [branch('main'), branch('feature-a'), branch('remotes/origin/main', true), branch('remotes/origin/review', true), branch('remotes/origin/feature-a', true)],
  })
  rt.vcs.prList.mockResolvedValue([
    { number: 7, title: 'Review capture', headRefName: 'review', author: 'me', isFork: false },
    { number: 8, title: 'Feature A', headRefName: 'feature-a', author: 'me', isFork: false },
  ])
  m = mount()
})
afterEach(() => { m.unmount(); rt.uninstall() })

const props = (over: Partial<React.ComponentProps<typeof CreateWorktreeForm>> = {}) => ({
  onSubmit: vi.fn().mockResolvedValue(undefined),
  onOpenBranch: vi.fn().mockResolvedValue(undefined),
  onCheckoutPr: vi.fn().mockResolvedValue(undefined),
  onFocusWorktree: vi.fn(),
  onCancel: vi.fn(),
  defaultBaseBranch: 'origin/main',
  workspaceId: 'ws',
  rootPath: '/repo',
  worktrees,
  ...over,
})
const field = () => m.host.querySelector<HTMLInputElement>('input')!
const allOptions = () => [...m.host.querySelectorAll<HTMLButtonElement>('[role="option"]')]
/** The rows above "Back", which is always the last, without those of the groups. */
const options = () => allOptions().slice(0, -1).filter((o) => !o.hasAttribute('aria-expanded'))
const labels = () => options().map((o) => o.textContent)
const pick = (text: string) => act(async () => options().find((o) => o.textContent?.includes(text))!.click())
const enter = () => act(async () => { field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })) })
async function type(value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), value)
    field().dispatchEvent(new Event('input', { bubbles: true }))
  })
}

it('creates what is typed from the base on Enter', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  // The list has the focus, so its digits work; typing goes to the field.
  expect(document.activeElement!.getAttribute('aria-label')).toBe('New worktree')
  await type('fix login')
  expect(labels()).toEqual(['fix-login'])
  expect(m.host.textContent).toContain('New branch from origin/main')
  await enter()
  expect(p.onSubmit).toHaveBeenCalledWith('fix login', 'origin/main')
})

it('lists only branches and PRs without a worktree until something is typed', async () => {
  rt.vcs.branchList.mockResolvedValue({ current: 'main', branches: [branch('main'), branch('feature-a'), branch('old-idea'), branch('remotes/origin/old-idea', true), branch('remotes/origin/review', true), branch('remotes/origin/spike', true)] })
  await m.render(<CreateWorktreeForm {...props()} />)
  // PRs first, then local and remote; a remote twin is its local branch.
  expect(labels()).toEqual(['#7 Review capture', 'old-idea', 'origin/review#7', 'origin/spike'])
  // The groups' own rows are numbered with them: 1, 3 and 5.
  expect(options().map((o) => o.dataset.key)).toEqual(['2', '4', '6', '7'])
})

it('collapses a group, and still searches in it', async () => {
  await m.render(<CreateWorktreeForm {...props()} />)
  const header = () => [...m.host.querySelectorAll<HTMLButtonElement>('[aria-expanded]')].find((b) => b.textContent!.startsWith('Remote branches'))!
  expect(labels()).toEqual(['#7 Review capture', 'origin/review#7'])
  await act(async () => header().click())
  expect(header().getAttribute('aria-expanded')).toBe('false')
  expect(labels()).toEqual(['#7 Review capture'])
  await type('rev')
  expect(labels()).toEqual(['rev', '#7 Review capture', 'origin/review#7'])
})

it('opens and closes a group by its digit and with the arrows', async () => {
  await m.render(<CreateWorktreeForm {...props()} />)
  const key = (name: string) => act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true })) })
  const active = () => m.host.querySelector('[role=option][aria-selected=true]')!.textContent
  await key('1')
  expect(labels()).toEqual(['origin/review#7'])
  expect(active()).toBe('Pull requests1')
  await key('ArrowRight')
  expect(labels()).toEqual(['#7 Review capture', 'origin/review#7'])
  await key('ArrowLeft')
  expect(labels()).toEqual(['origin/review#7'])
})

it('opens an existing branch or PR as it is', async () => {
  rt.vcs.branchList.mockResolvedValue({ current: 'main', branches: [branch('main'), branch('remotes/origin/spike', true)] })
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await pick('origin/spike')
  expect(p.onOpenBranch).toHaveBeenCalledWith('origin/spike')
  await pick('#7')
  expect(p.onCheckoutPr).toHaveBeenCalledWith(expect.objectContaining({ number: 7 }))
})

it('offers the existing branch instead of a new one of the same name', async () => {
  rt.vcs.branchList.mockResolvedValue({ current: 'main', branches: [branch('main'), branch('remotes/origin/spike', true), branch('spike-2')] })
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await type('spike')
  expect(labels()).toEqual(['origin/spike', 'spike-2'])
  await enter()
  expect(p.onOpenBranch).toHaveBeenCalledWith('origin/spike')
  expect(p.onSubmit).not.toHaveBeenCalled()
})

it('goes to the worktree a branch or PR is already open in', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await type('feature')
  expect(labels()).toEqual(['feature', '#8 Feature Aopen here', 'feature-aopen here'])
  await pick('#8')
  expect(p.onFocusWorktree).toHaveBeenCalledWith(expect.objectContaining({ id: 'a' }))
  expect(p.onCheckoutPr).not.toHaveBeenCalled()
})

it('started from a worktree, only names a branch from that one', async () => {
  const p = props({ from: 'feature-a' })
  await m.render(<CreateWorktreeForm {...p} />)
  expect(labels()).toEqual([])
  await type('review')
  expect(labels()).toEqual(['origin/review#7'])
  await type('part two')
  expect(labels()).toEqual(['part-two'])
  await enter()
  expect(p.onSubmit).toHaveBeenCalledWith('part two', 'feature-a')
  expect(m.host.textContent).toContain('New branch from feature-a')
})

it('opens a pull request by its number, and never names a branch after it', async () => {
  const p = props({ worktrees: [] })
  await m.render(<CreateWorktreeForm {...p} />)
  await type('#7')
  expect(labels()).toEqual(['#7 Review capture'])
  await enter()
  expect(p.onCheckoutPr).toHaveBeenCalledWith(expect.objectContaining({ number: 7 }))
  await type('#70')
  await enter()
  expect(p.onSubmit).not.toHaveBeenCalled()
})

it('creates nothing until it knows the branches', async () => {
  let finish!: (value: unknown) => void
  rt.vcs.branchList.mockReturnValue(new Promise((resolve) => { finish = resolve }))
  rt.vcs.prList.mockReturnValue(new Promise(() => {}))
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await type('review')
  await enter()
  expect(p.onSubmit).not.toHaveBeenCalled()
  // The pull requests are still loading.
  await act(async () => finish({ current: 'main', branches: [branch('main'), branch('remotes/origin/review', true)] }))
  await enter()
  expect(p.onOpenBranch).toHaveBeenCalledWith('origin/review')
  expect(p.onSubmit).not.toHaveBeenCalled()
})

it('can create while pull requests are still loading', async () => {
  let finish!: (value: []) => void
  rt.vcs.prList.mockReturnValue(new Promise((resolve) => { finish = resolve }))
  await m.render(<CreateWorktreeForm {...props()} />)
  const loading = () => m.host.querySelector('[aria-label="Loading branches and pull requests"]')
  expect(loading()).not.toBeNull()
  await type('x')
  expect(labels()).toEqual(['x'])
  await act(async () => finish([]))
  expect(loading()).toBeNull()
})

it('keeps the typed name when creating fails', async () => {
  const p = props({ onSubmit: vi.fn().mockRejectedValue(new Error('disk full')) })
  await m.render(<CreateWorktreeForm {...p} />)
  await type('x')
  await enter()
  expect(m.host.querySelector('[role="alert"]')!.textContent).toContain('disk full')
  expect(field().value).toBe('x')
})

it('goes back from the last row, by its digit or with Escape', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  const back = allOptions().at(-1)!
  expect(back.textContent).toBe('BackEsc')
  expect(back.dataset.key).toBe('5')
  const key = (name: string) => act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true })) })
  await key('5')
  await key('Escape')
  expect(p.onCancel).toHaveBeenCalledTimes(2)
})
