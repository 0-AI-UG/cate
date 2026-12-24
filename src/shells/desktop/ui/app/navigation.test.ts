import { afterEach, expect, it, vi } from 'vitest'
import type { WorkspaceList } from '@client/workspaces'
import { installClientApp, type ClientApp } from './app'
import { closeWorkspace, installNavigationHooks, openUrl } from './navigation'
import { showMessage } from '../kernel/interaction'
import { INITIAL_UI_STATE, useUIStore } from './state/uiStore'
import { noRuntimeUpdates } from '@client/connections/testing'
import { registerPanelDefinitions } from '@client/host'
import { attachTestWorkspace, testPanelDefinitions } from '../../../../test/clientWorkspace'
import { installMockClientUi } from '../../../../test/clientUi'

vi.mock('../kernel/interaction', async (original) => ({ ...await original<object>(), showMessage: vi.fn() }))

afterEach(() => useUIStore.setState(INITIAL_UI_STATE))

it('a pairing link opened with the app fills in Join with a Code', () => {
  openUrl('cate://pair?r=abc&s=def')
  expect(useUIStore.getState().joinRequest).toEqual({ code: 'cate://pair?r=abc&s=def' })
})

it('a shown workspace that leaves the list is not shown any more', () => {
  let entries = [{ id: 'local:/a' }]
  const listeners = new Set<() => void>()
  installClientApp({
    runtimeUpdates: noRuntimeUpdates,
    workspaces: {
      get: (id: string) => entries.find((e) => e.id === id),
      subscribe: (l: () => void) => { listeners.add(l); return () => listeners.delete(l) },
      getSnapshot: () => ({ entries, open: [] }),
      close: () => {},
    } as unknown as WorkspaceList,
    connections: {} as ClientApp['connections'],
    version: '2.0.5',
  })
  const stop = installNavigationHooks()
  useUIStore.getState().setSelectedWorkspace('local:/a')
  entries = []
  for (const l of listeners) l()
  expect(useUIStore.getState().selectedWorkspaceId).toBeNull()
  stop()
  installClientApp(null)
})

it('a web URL opened with the app opens in the shown workspace, else outside Cate; a loopback URL never leaves it', async () => {
  registerPanelDefinitions(testPanelDefinitions())
  const ui = installMockClientUi()
  openUrl('http://localhost:3000/')
  expect(ui.openExternal).not.toHaveBeenCalled()
  openUrl('https://example.com/')
  expect(ui.openExternal).toHaveBeenCalledExactlyOnceWith('https://example.com/')

  const ws = attachTestWorkspace('w')
  try {
    useUIStore.getState().setSelectedWorkspace('w')
    openUrl('https://example.com/')
    await vi.waitFor(() => expect(Object.values(ws.confirmed().panels).map((panel) => panel.type)).toEqual(['browser']))
    expect(ui.openExternal).toHaveBeenCalledOnce()
  } finally {
    ws.detach()
  }
})

it('closing a workspace that stops with work running asks first, and Cancel keeps it', async () => {
  const entries = [{ id: 'local:/a', name: 'a' }]
  const close = vi.fn(async () => {})
  const connection = {
    state: { kind: 'connected' },
    startsRuntime: true,
    runtime: { runtime: { whenLeft: async () => ({ stops: true, otherDevices: [], work: [{ kind: 'commands', label: 'sleep' }] }) } },
  }
  installClientApp({
    runtimeUpdates: noRuntimeUpdates,
    workspaces: { get: (id: string) => entries.find((e) => e.id === id), getSnapshot: () => ({ entries, open: ['local:/a'] }), close } as unknown as WorkspaceList,
    connections: { get: () => connection } as unknown as ClientApp['connections'],
    version: '2.0.5',
  })
  try {
    vi.mocked(showMessage).mockResolvedValueOnce(1)
    expect(await closeWorkspace('local:/a')).toBe(false)
    expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      message: 'Closing stops a', detail: expect.stringContaining('Still running: sleep.'), buttons: ['Stop and Close', 'Cancel'],
    }))
    expect(close).not.toHaveBeenCalled()
    vi.mocked(showMessage).mockResolvedValueOnce(0)
    expect(await closeWorkspace('local:/a')).toBe(true)
    expect(close).toHaveBeenCalledExactlyOnceWith('local:/a')
  } finally {
    installClientApp(null)
  }
})
