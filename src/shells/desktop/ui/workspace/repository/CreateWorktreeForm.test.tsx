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
  onCancel: vi.fn(),
  defaultBaseBranch: 'origin/main',
  workspaceId: 'ws',
  rootPath: '/repo',
  worktrees,
  ...over,
})
const buttons = () => [...m.host.querySelectorAll<HTMLButtonElement>('button')]
const byText = (text: string) => buttons().find((b) => b.textContent?.includes(text))!
const tab = (label: string) => act(async () => buttons().find((b) => b.getAttribute('aria-pressed') !== null && b.textContent === label)!.click())
async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

it('names the branch it will create and starts it from the base', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await type(m.host.querySelector<HTMLInputElement>('[aria-label="What are you working on?"]')!, 'fix login')
  expect(m.host.textContent).toContain('Creates fix-login')
  expect(m.host.textContent).toContain('origin/main')
  await act(async () => byText('Create worktree').click())
  expect(p.onSubmit).toHaveBeenCalledWith('fix login', 'origin/main')
})

it('starts from another branch picked in the base list, and fetches from there', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await act(async () => m.host.querySelector<HTMLButtonElement>('[aria-expanded]')!.click())
  await act(async () => byText('feature-a').click())
  await type(m.host.querySelector<HTMLInputElement>('[aria-label="What are you working on?"]')!, 'x')
  await act(async () => byText('Create worktree').click())
  expect(p.onSubmit).toHaveBeenCalledWith('x', 'origin/feature-a')
  await act(async () => m.host.querySelector<HTMLButtonElement>('[aria-expanded]')!.click())
  await act(async () => m.host.querySelector<HTMLButtonElement>('[aria-label="Fetch and refresh"]')!.click())
  expect(rt.vcs.fetch).toHaveBeenCalledWith({ cwd: '/repo' })
  expect(rt.vcs.branchList).toHaveBeenCalledTimes(2)
})

it('opens an existing branch as it is, and disables one already checked out', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await tab('Existing')
  const checkedOut = byText('feature-a')
  expect(checkedOut.textContent).toContain('in Feature A')
  expect(checkedOut.disabled || checkedOut.getAttribute('aria-disabled') === 'true').toBe(true)
  // A remote branch with a local twin is listed once.
  expect(buttons().filter((b) => b.textContent?.startsWith('origin/feature-a'))).toHaveLength(0)
  const review = byText('origin/review')
  expect(review.textContent).toContain('#7')
  await act(async () => review.click())
  expect(p.onOpenBranch).toHaveBeenCalledWith('origin/review')
})

it('checks out a pull request, and disables one that already has a worktree', async () => {
  const p = props()
  await m.render(<CreateWorktreeForm {...p} />)
  await tab('Pull request')
  const open = byText('#8 Feature A')
  expect(open.textContent).toContain('in Feature A')
  await act(async () => byText('#7 Review capture').click())
  expect(p.onCheckoutPr).toHaveBeenCalledWith(expect.objectContaining({ number: 7 }))
})

it('waits for the lists instead of displaying No matches', async () => {
  let finish!: (value: []) => void
  rt.vcs.prList.mockReturnValue(new Promise((resolve) => { finish = resolve }))
  await m.render(<CreateWorktreeForm {...props()} />)
  await tab('Existing')
  expect(m.host.querySelector('[aria-label="Loading branches and pull requests"]')).not.toBeNull()
  expect(m.host.textContent).not.toContain('No matches')
  await act(async () => finish([]))
  expect(m.host.querySelector('[aria-label="Loading branches and pull requests"]')).toBeNull()
})
