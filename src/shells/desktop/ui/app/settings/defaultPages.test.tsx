// Which settings the pages hold: every setting has one place, and a page
// writes a machine's settings to the machine it was given.

import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { machineSettingsTable } from '@panels/settings'
import { fakeStream } from '@services/agents/client/testing'
import { createClientSettingsStore } from '@kernel/settings/client'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { createShortcutRegistry, installShortcutRegistry } from '@kernel/interaction'
import { installMockClientUi } from '../../../../../test/clientUi'
import { clientSettingsTable } from '../../../settings'
import { installClientApp } from '../app'
import { installFakeApp, pairedComputer, thisComputer, workspaceEntry } from '../../../../../test/fakeClientApp'
import { DEFAULT_SETTINGS_PAGES } from './defaultPages'

const read = vi.hoisted(() => ({ keys: new Set<string>() }))
vi.mock('../../kernel/settings', async (original) => {
  const real = await original<typeof import('../../kernel/settings')>()
  const recording = <T extends object>(values: T): T => new Proxy(values, {
    get(target, key) { read.keys.add(String(key)); return Reflect.get(target, key) as unknown },
  })
  return {
    ...real,
    useClientSetting: (key: Parameters<typeof real.useClientSetting>[0]) => { read.keys.add(key); return real.useClientSetting(key) },
    useMachineSettings: (machine: string) => recording(real.useMachineSettings(machine)),
    useMachineSetting: (machine: string, key: Parameters<typeof real.useMachineSetting>[1]) => { read.keys.add(key); return real.useMachineSetting(machine, key) },
  }
})

let host: HTMLDivElement
let github: object
let root: Root
const set = { this: vi.fn(async () => {}), studio: vi.fn(async () => {}) }

/** The capabilities the pages read of a machine. */
const machineApi = (write: (typeof set)['this']) => {
  const settings = fakeStream<unknown>()
  return {
    settings: { set: write, subscribe: () => { queueMicrotask(() => settings.emit({ kind: 'snapshot', rev: 1, snapshot: { ...machineSettingsTable.defaults } })); return settings.sub } },
    runtime: { info: async () => ({ machineName: 'x', machineSleeps: true, clients: [], version: '1' }) },
    pairing: { watch: () => fakeStream().sub },
    power: { subscribe: () => fakeStream().sub, set: async () => {} },
  }
}

beforeEach(async () => {
  github = { status: 'signed-out', message: '' }
  installMockClientUi()
  installClientIdentity(createClientIdentity({ device: { name: 'Laptop', publicKey: 'bb' }, features: [] }))
  const store = createClientSettingsStore(createMemoryDeviceStore(), clientSettingsTable)
  await store.load()
  installShortcutRegistry(createShortcutRegistry(store))
  installFakeApp({
    machines: [thisComputer, pairedComputer('m', 'Studio')],
    entries: [workspaceEntry('paired:m/w')],
    open: ['paired:m/w'],
    api: { this: machineApi(set.this), 'paired:m': machineApi(set.studio) },
    runtime: { 'paired:m/w': { agents: { inspectHooks: async () => [], availability: () => fakeStream().sub }, workspace: { getTrust: async () => ({ trusted: true }) }, vcs: { githubConnection: async () => github } } },
  })
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installClientApp(null)
  installClientIdentity(null)
  vi.clearAllMocks()
})

const show = async (id: string, machine: string, workspaceId: string | null) => {
  const Page = DEFAULT_SETTINGS_PAGES.find((page) => page.id === id)!.component
  await act(async () => root.render(<Page key={id} machine={machine} workspaceId={workspaceId} />))
}

it('gives every setting one page, and every setting of a computer a page', async () => {
  const pagesOf = new Map<string, string[]>()
  for (const { id } of DEFAULT_SETTINGS_PAGES) {
    read.keys.clear()
    await show(id, 'paired:m', 'paired:m/w')
    for (const key of read.keys) pagesOf.set(key, [...pagesOf.get(key) ?? [], id])
  }
  expect([...pagesOf].filter(([, pages]) => pages.length > 1)).toEqual([])
  expect(machineSettingsTable.keys.filter((key) => !pagesOf.has(key))).toEqual([])
})

it('has one page per topic', () => {
  const titles = DEFAULT_SETTINGS_PAGES.map((page) => page.title)
  expect(new Set(titles).size).toBe(titles.length)
})

it('writes the settings of the picked computer to it', async () => {
  await show('source-control', 'paired:m', null)
  await act(async () => host.querySelector<HTMLButtonElement>('[role="switch"]')!.click())
  expect(set.studio).toHaveBeenCalledExactlyOnceWith({ key: 'closeWorktreePanelsOnDelete', value: !machineSettingsTable.defaults.closeWorktreePanelsOnDelete })
  expect(set.this).not.toHaveBeenCalled()
})

it('says which parts need an open workspace on the computer', async () => {
  await show('agents', 'this', null)
  expect(host.textContent).toContain('Open a workspace on the computer to see its agents.')
  await show('source-control', 'this', null)
  expect(host.textContent).toContain('Open a workspace on the computer to see its GitHub account.')
})

it('shows the pull requests of the workspace the page is about, not of the one on screen', async () => {
  github = { status: 'connected', account: 'me' }
  const { useUIStore } = await import('../state/uiStore')
  useUIStore.getState().setSelectedWorkspace('this/other')
  await show('source-control', 'paired:m', 'paired:m/w')
  await act(async () => [...host.querySelectorAll('button')].find((button) => button.textContent === 'Pull requests')!.click())
  expect(useUIStore.getState()).toMatchObject({ selectedWorkspaceId: 'paired:m/w', overlay: { view: 'pullRequests' } })
  useUIStore.getState().closeOverlay()
  useUIStore.getState().setSelectedWorkspace(null)
})

it('connects a device to the picked computer', async () => {
  await show('devices', 'paired:m', null)
  const { useUIStore } = await import('../state/uiStore')
  await act(async () => [...host.querySelectorAll('button')].find((button) => button.textContent === 'Connect a Device…')!.click())
  expect(useUIStore.getState().connectDevice).toBe('paired:m')
  useUIStore.getState().openConnectDevice(null)
})
