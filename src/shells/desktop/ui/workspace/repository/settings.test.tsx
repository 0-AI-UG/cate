import { act } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installMockClientUi } from '../../../../../test/clientUi'
import { GitHubSettings } from './GitHubSettings'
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
  await m.render(<GitHubSettings machine="this" onShowPullRequests={onShow} />)
  expect(m.host.textContent).toContain('Authenticated as alice')
  await act(async () => m.button('Pull requests').click())
  expect(onShow).toHaveBeenCalled()
})

it('starts GitHub sign-in when signed out', async () => {
  rt.github.connection.mockResolvedValue({ status: 'signed-out', message: 'Not signed in' })
  rt.github.login.mockResolvedValue({ status: 'pending', code: 'ABCD-1234' })
  await m.render(<GitHubSettings machine="this" onShowPullRequests={vi.fn()} />)
  await act(async () => m.button('Sign in to GitHub').click())
  expect(rt.github.login).toHaveBeenCalledWith({ operation: 'start' })
  expect(m.host.textContent).toContain('ABCD-1234')
})
