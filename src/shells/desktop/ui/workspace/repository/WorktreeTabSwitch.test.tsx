import { act } from 'react'
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest'
import { registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { installMockClientUi } from '../../../../../test/clientUi'
import type { PanelRecord } from '@workspace/document/contract'
import { WorktreeTabSwitch } from './WorktreeTabSwitch'
import { fakeHost, fakeVcs, installFakeRuntime, mount, type Mounted } from './testing'

let m: Mounted
let rt: ReturnType<typeof installFakeRuntime>
const menu = vi.fn<(items: unknown[], options?: { onHighlight?(id: string | null): void }) => Promise<string | null>>()
const terminal: PanelRecord = { id: 'panel', type: 'terminal', title: 'Terminal', worktreeId: 'main', fields: {} }
const worktrees = [
  { id: 'main', path: '/repo', color: 'green', status: 'ready' as const },
  { id: 'feature', path: '/feature', color: 'cyan', status: 'ready' as const },
]
beforeAll(() => registerPanelDefinitions(PANEL_DEFINITIONS))
beforeEach(() => {
  rt = installFakeRuntime(fakeVcs(() => ({
    worktrees: [
      { path: '/repo', branch: 'main', isBare: false, isCurrent: true },
      { path: '/feature', branch: 'feature', isBare: false, isCurrent: false },
    ],
  })))
  menu.mockReset().mockResolvedValue('feature')
  installMockClientUi({ showContextMenu: menu })
  m = mount()
})
afterEach(() => { m.unmount(); rt.uninstall() })

it('switches the panel to the picked worktree through the client', async () => {
  const host = fakeHost({ worktrees })
  await m.render(<WorktreeTabSwitch panel={terminal} />, host)
  await act(async () => m.host.querySelector('button')!.click())
  expect(host.switchPanelWorktree).toHaveBeenCalledWith('panel', 'feature')
})

it('shows on a surface the worktree the picked type will start in', async () => {
  const host = fakeHost({ worktrees })
  await m.render(<WorktreeTabSwitch panel={{ ...terminal, type: 'surface', worktreeId: undefined }} />, host)
  expect(m.host.querySelector('button')?.dataset.value).toBe('main')
  await act(async () => m.host.querySelector('button')!.click())
  expect(host.switchPanelWorktree).toHaveBeenCalledWith('panel', 'feature')
})

it('stays hidden for panel types that do not bind a worktree', async () => {
  await m.render(<WorktreeTabSwitch panel={{ ...terminal, type: 'browser' }} />, fakeHost({ worktrees }))
  expect(m.host.querySelector('button')).toBeNull()
})

it('selects the working path for an unbound panel and waits for a second ready checkout', async () => {
  const panel = { ...terminal, worktreeId: undefined, fields: { cwd: '/feature/subdir' } }
  const pending = [worktrees[0], { ...worktrees[1], status: 'creating' as const }]
  await m.render(<WorktreeTabSwitch panel={panel} />, fakeHost({ worktrees: pending }))
  expect(m.host.querySelector('button')).toBeNull()
  await m.render(<WorktreeTabSwitch panel={panel} />, fakeHost({ worktrees }))
  expect(m.host.querySelector('button')?.dataset.value).toBe('feature')
})

it('keeps canvas focus and hover highlighting on the tab', async () => {
  const host = fakeHost({ worktrees })
  await m.render(<WorktreeTabSwitch panel={terminal} />, host)
  const button = m.host.querySelector('button')!
  act(() => button.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })))
  expect(host.setHoveredWorktree).toHaveBeenLastCalledWith('main')
  menu.mockResolvedValue('__focus')
  await act(async () => button.click())
  expect(host.focusWorktree).toHaveBeenCalledWith('main')
  await m.render(null)
  expect(host.setHoveredWorktree).toHaveBeenLastCalledWith(null)
})

it('previews the highlighted worktree while the menu is open', async () => {
  const host = fakeHost({ worktrees })
  menu.mockImplementation(async (_items, options) => {
    options?.onHighlight?.('feature')
    return null
  })
  await m.render(<WorktreeTabSwitch panel={terminal} />, host)
  await act(async () => m.host.querySelector('button')!.click())
  expect(host.previewPanelWorktree).toHaveBeenCalledWith('panel', 'feature')
  expect(host.previewPanelWorktree).toHaveBeenLastCalledWith('panel', null)
  expect(host.switchPanelWorktree).not.toHaveBeenCalled()
})
