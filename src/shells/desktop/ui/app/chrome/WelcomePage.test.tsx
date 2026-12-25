import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { installClientApp, type ClientApp } from '../app'
import { installFakeApp } from '../../../../../test/fakeClientApp'
import { installDesktopPort, type DesktopPort } from '../desktop'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { WelcomePage } from './WelcomePage'

it('with no workspace, opens a folder or connects to a computer right from the page', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  installFakeApp({ app: { pair: {} as ClientApp['pair'] } })
  const pickFolder = vi.fn(async () => null)
  installDesktopPort({ pickFolder } as unknown as DesktopPort)
  const host = document.createElement('div')
  document.body.append(host)
  const root = createRoot(host)
  const option = (name: string) => [...host.querySelectorAll<HTMLElement>('[role="option"]')].find((row) => row.textContent?.includes(name))!
  try {
    await act(async () => root.render(<WelcomePage />))
    await act(async () => option('Open Folder').click())
    expect(pickFolder).toHaveBeenCalledOnce()
    expect(useUIStore.getState().connectComputer).toBeNull()
    await act(async () => option('Connect to a Computer').click())
    expect(useUIStore.getState().connectComputer).not.toBeNull()
  } finally {
    await act(async () => root.unmount())
    host.remove()
    installDesktopPort(null)
    installClientApp(null)
    useUIStore.setState(INITIAL_UI_STATE)
    vi.unstubAllGlobals()
  }
})
