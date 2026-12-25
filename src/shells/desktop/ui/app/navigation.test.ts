import { afterEach, expect, it, vi } from 'vitest'
import { installClientApp } from './app'
import { installFakeApp, pairedComputer, thisComputer, workspaceEntry } from '../../../../test/fakeClientApp'
import { cycleWorkspace, hideWorkspaces, installNavigationHooks, openFolder, openUrl, removeWorkspace } from './navigation'
import { showMessage } from '../kernel/interaction'
import { INITIAL_UI_STATE, useUIStore } from './state/uiStore'
import { registerPanelDefinitions } from '@client/host'
import { attachTestWorkspace, testPanelDefinitions } from '../../../../test/clientWorkspace'
import { installMockClientUi } from '../../../../test/clientUi'

vi.mock('../kernel/interaction', async (original) => ({ ...await original<object>(), showMessage: vi.fn() }))

afterEach(() => {
  useUIStore.setState(INITIAL_UI_STATE)
  installClientApp(null)
  vi.mocked(showMessage).mockReset()
})

it('a pairing link opened with the app fills in Connect to a Computer', () => {
  openUrl('cate://pair?r=abc&s=def')
  expect(useUIStore.getState().connectComputer).toEqual({ code: 'cate://pair?r=abc&s=def' })
})

it('a shown workspace that leaves the list is not shown any more', () => {
  const app = installFakeApp({ entries: [workspaceEntry('this/a')] })
  const stop = installNavigationHooks()
  useUIStore.getState().setSelectedWorkspace('this/a')
  app.set({ entries: [], recent: [] })
  expect(useUIStore.getState().selectedWorkspaceId).toBeNull()
  stop()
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

it('hiding a workspace that stops with work running asks first, and Cancel keeps it', async () => {
  const work = [{ kind: 'commands' as const, label: 'sleep' }]
  const app = installFakeApp({
    entries: [workspaceEntry('this/a', { work })],
    open: ['this/a'],
    api: { this: { workspaces: { whenLeft: async () => ({ stops: true, otherDevices: [], work }) } } },
  })
  vi.mocked(showMessage).mockResolvedValueOnce(1)
  expect(await hideWorkspaces(['this/a'])).toBe(false)
  expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    message: 'Hiding stops a', detail: expect.stringContaining('Still running: sleep.'), buttons: ['Stop and Hide', 'Cancel'],
  }))
  expect(app.machines.hide).not.toHaveBeenCalled()
  vi.mocked(showMessage).mockResolvedValueOnce(0)
  expect(await hideWorkspaces(['this/a'])).toBe(true)
  expect(app.machines.hide).toHaveBeenCalledExactlyOnceWith('this/a')
})

it('removing a workspace always asks, saying for whom and what stays', async () => {
  const app = installFakeApp({ entries: [workspaceEntry('this/a')] })
  vi.mocked(showMessage).mockResolvedValueOnce(1)
  await removeWorkspace('this/a')
  expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    message: 'Remove a from This computer?', detail: 'It is removed for every device. Its files stay where they are.',
  }))
  expect(app.machines.remove).not.toHaveBeenCalled()
  vi.mocked(showMessage).mockResolvedValueOnce(0)
  await removeWorkspace('this/a')
  expect(app.machines.remove).toHaveBeenCalledExactlyOnceWith('this/a')
})

const answering = { workspace: { getTrust: async () => ({ trusted: true }) } }

it('opens a folder on the machine it is on', async () => {
  const app = installFakeApp({ machines: [thisComputer, pairedComputer('m', 'Studio')], runtime: { 'paired:m/site': answering } })
  expect(await openFolder('paired:m', '/srv/site')).toBe(true)
  expect(app.machines.addFolder).toHaveBeenCalledExactlyOnceWith('paired:m', '/srv/site')
  expect(useUIStore.getState().selectedWorkspaceId).toBe('paired:m/site')
})

it('the next workspace is the next one in the sidebar, machine by machine', () => {
  installFakeApp({
    machines: [thisComputer, pairedComputer('m', 'Studio')],
    entries: [workspaceEntry('this/a'), workspaceEntry('paired:m/b'), workspaceEntry('this/c')],
    open: ['this/a', 'paired:m/b', 'this/c'],
  })
  useUIStore.getState().setSelectedWorkspace('this/a')
  const visited = [1, 1, 1].map(() => { cycleWorkspace(1); return useUIStore.getState().selectedWorkspaceId })
  expect(visited).toEqual(['this/c', 'paired:m/b', 'this/a'])
})
