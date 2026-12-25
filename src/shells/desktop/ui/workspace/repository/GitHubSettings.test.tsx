import { act } from 'react'
import { expect, it, vi } from 'vitest'
import type { GitHubConnection } from '@workspace/repository/contract'
import { setMachineResolver } from '@kernel/rpc/client'
import type { MachineProxy } from '@kernel/rpc/contract'
import { GitHubSettings } from './GitHubSettings'
import { fakeGithub, installFakeRuntime, mount } from './testing'

it('does not offer sign-in before the runtime answers the account check', async () => {
  const rt = installFakeRuntime()
  const m = mount()
  let finish!: (connection: GitHubConnection) => void
  rt.github.connection.mockReturnValue(new Promise((resolve) => { finish = resolve }))
  try {
    await m.render(<GitHubSettings machine="this" onShowPullRequests={vi.fn()} />)
    expect(m.host.textContent).toContain('Checking GitHub')
    expect(m.host.textContent).not.toContain('Sign in to GitHub')
    await act(async () => finish({ status: 'connected', account: 'alice' }))
    expect(m.host.textContent).toContain('Authenticated as alice')
  } finally {
    m.unmount()
    rt.uninstall()
  }
})

it('never shows the account or the sign-in of one computer as that of another', async () => {
  const mine = fakeGithub()
  const theirs = fakeGithub()
  mine.connection.mockResolvedValueOnce({ status: 'signed-out', message: 'Signed out here' })
  mine.login.mockResolvedValue({ status: 'pending', code: 'MINE-CODE' })
  let late!: (connection: GitHubConnection) => void
  theirs.connection.mockReturnValue(new Promise(() => {}))
  const stop = setMachineResolver((key) => ({ github: key === 'this' ? mine : theirs }) as unknown as MachineProxy)
  const m = mount()
  try {
    await m.render(<GitHubSettings machine="this" />)
    await act(async () => m.button('Sign in to GitHub').click())
    expect(m.host.textContent).toContain('MINE-CODE')
    mine.connection.mockReturnValue(new Promise((resolve) => { late = resolve }))
    await act(async () => m.host.querySelector<HTMLButtonElement>('[aria-label="Recheck GitHub connection"]')!.click())
    await m.render(<GitHubSettings machine="paired:b" />)
    expect(m.host.textContent).toContain('Checking GitHub')
    expect(m.host.textContent).not.toContain('MINE-CODE')
    // The answer of the computer shown before arrives late.
    await act(async () => late({ status: 'connected', account: 'alice' }))
    expect(m.host.textContent).toContain('Checking GitHub')
    expect(m.host.textContent).not.toContain('alice')
  } finally {
    m.unmount()
    stop()
  }
})
