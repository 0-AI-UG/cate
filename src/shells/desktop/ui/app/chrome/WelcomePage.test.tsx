import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import type { WorkspaceList } from '@client/workspaces'
import { noRuntimeUpdates } from '@client/connections/testing'
import { installClientApp, type ClientApp } from '../app'
import { installDesktopPort, type DesktopPort } from '../desktop'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { WelcomePage } from './WelcomePage'

it('with no workspace, opens a folder or joins a workspace right from the page', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  const none = { entries: [], open: [] }
  const recent: never[] = []
  installClientApp({
    runtimeUpdates: noRuntimeUpdates,
    workspaces: { getSnapshot: () => none, getRecentSnapshot: () => recent, subscribe: () => () => {}, get: () => undefined } as unknown as WorkspaceList,
    connections: {} as ClientApp['connections'],
    pair: {} as ClientApp['pair'],
    version: '2.0.5',
  })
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
    expect(useUIStore.getState().joinRequest).toBeNull()
    await act(async () => option('Join Workspace').click())
    expect(useUIStore.getState().joinRequest).not.toBeNull()
  } finally {
    await act(async () => root.unmount())
    host.remove()
    installDesktopPort(null)
    installClientApp(null)
    useUIStore.setState(INITIAL_UI_STATE)
    vi.unstubAllGlobals()
  }
})
