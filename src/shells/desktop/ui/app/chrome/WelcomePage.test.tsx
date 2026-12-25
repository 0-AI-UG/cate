import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installClientApp, type ClientApp } from '../app'
import { installFakeApp, thisComputer } from '../../../../../test/fakeClientApp'
import { installDesktopPort, type DesktopPort } from '../desktop'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { WelcomePage } from './WelcomePage'

let host: HTMLDivElement
let root: Root
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
})
afterEach(async () => {
  await act(async () => root.unmount())
  host.remove()
  installDesktopPort(null)
  installClientApp(null)
  useUIStore.setState(INITIAL_UI_STATE)
  vi.unstubAllGlobals()
})

it('with no workspace, opens a folder or connects to a computer right from the page', async () => {
  installFakeApp({ app: { pair: {} as ClientApp['pair'] } })
  const pickFolder = vi.fn(async () => null)
  installDesktopPort({ pickFolder } as unknown as DesktopPort)
  const option = (name: string) => [...host.querySelectorAll<HTMLElement>('[role="option"]')].find((row) => row.textContent?.includes(name))!
  await act(async () => root.render(<WelcomePage />))
  expect(host.querySelector('[role="status"]')).toBeNull()
  await act(async () => option('Open Folder').click())
  expect(pickFolder).toHaveBeenCalledOnce()
  expect(useUIStore.getState().connectComputer).toBeNull()
  await act(async () => option('Connect to a Computer').click())
  expect(useUIStore.getState().connectComputer).not.toBeNull()
})

it('says why Cate does not answer on this computer, and tries again from there', async () => {
  const app = installFakeApp({ machines: [{ ...thisComputer, live: false, state: { kind: 'offline', lastSeen: null, retrying: false, error: 'no program' } }] })
  await act(async () => root.render(<WelcomePage />))
  expect(host.querySelector('[role="status"]')!.textContent).toBe('This computer is not connected. Cate did not start: no program.')
  await act(async () => [...host.querySelectorAll('button')].find((button) => button.textContent === 'Reconnect')!.click())
  expect(app.machines.connect).toHaveBeenCalledExactlyOnceWith('this')
})
