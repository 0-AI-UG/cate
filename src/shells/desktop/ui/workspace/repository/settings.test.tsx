import { act } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installMockClientUi } from '../../../../../test/clientUi'
import { setMachineResolver } from '@kernel/rpc/client'
import { machineSettingsTable } from '@panels/settings'
import { fakeStream } from '@services/agents/client/testing'
import { GitHubSettings } from './GitHubSettings'
import { WorktreeSettings } from './WorktreeSettings'
import { installFakeRuntime, mount, type Mounted } from './testing'

let m: Mounted
let rt: ReturnType<typeof installFakeRuntime>
beforeEach(() => {
  rt = installFakeRuntime()
  installMockClientUi()
  m = mount()
})
afterEach(() => { m.unmount(); rt.uninstall() })

it('shows the GitHub account and opens pull requests', async () => {
  const onShow = vi.fn()
  await m.render(<GitHubSettings workspaceId="ws" onShowPullRequests={onShow} />)
  expect(m.host.textContent).toContain('Authenticated as alice')
  await act(async () => m.button('Pull requests').click())
  expect(onShow).toHaveBeenCalled()
})

it('starts GitHub sign-in when signed out', async () => {
  rt.vcs.githubConnection.mockResolvedValue({ status: 'signed-out', message: 'Not signed in' })
  rt.vcs.githubLogin.mockResolvedValue({ status: 'pending', code: 'ABCD-1234' })
  await m.render(<GitHubSettings workspaceId="ws" onShowPullRequests={vi.fn()} />)
  await act(async () => m.button('Sign in to GitHub').click())
  expect(rt.vcs.githubLogin).toHaveBeenCalledWith({ operation: 'start' })
  expect(m.host.textContent).toContain('ABCD-1234')
})

it('toggles closeWorktreePanelsOnDelete of the machine', async () => {
  const stream = fakeStream<unknown>()
  const set = vi.fn(async ({ key, value }: { key: string; value: unknown }) => { stream.emit({ kind: 'change', rev: 2, change: { [key]: value } }) })
  const machine = { settings: { set, subscribe: () => stream.sub } }
  const stop = setMachineResolver((key) => (key === 'this' ? machine as never : null))
  try {
    await m.render(<WorktreeSettings machine="this" />)
    await act(async () => stream.emit({ kind: 'snapshot', rev: 1, snapshot: { ...machineSettingsTable.defaults, closeWorktreePanelsOnDelete: true } }))
    const toggle = m.host.querySelector<HTMLButtonElement>('[role="switch"]')!
    expect(toggle.getAttribute('aria-checked')).toBe('true')
    await act(async () => toggle.click())
    expect(set).toHaveBeenCalledExactlyOnceWith({ key: 'closeWorktreePanelsOnDelete', value: false })
    expect(toggle.getAttribute('aria-checked')).toBe('false')
  } finally {
    stop()
  }
})
