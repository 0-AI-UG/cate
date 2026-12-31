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

const codex = { agentId: 'codex', displayName: 'Codex', downloadUrl: '', installation: { status: 'missing' }, authentication: { status: 'unknown' }, canLogin: true, canInstall: true }

/** The capabilities the pages read of a machine. */
const machineApi = (write: (typeof set)['this']) => {
  const settings = fakeStream<unknown>()
  return {
    settings: { set: write, subscribe: () => { queueMicrotask(() => settings.emit({ kind: 'snapshot', rev: 1, snapshot: { ...machineSettingsTable.defaults } })); return settings.sub } },
    runtime: { info: async () => ({ machineName: 'x', clients: [], version: '1' }), clients: () => fakeStream().sub },
    pairing: { watch: () => fakeStream().sub },
    power: { subscribe: () => fakeStream().sub, set: async () => {} },
    github: { connection: async () => github },
    agentClis: { state: () => { const clis = fakeStream<unknown>(); queueMicrotask(() => clis.emit({ kind: 'snapshot', rev: 0, snapshot: { agents: [codex], operations: [], error: null } })); return clis.sub } },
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
    runtime: { 'paired:m/w': { agents: { availability: () => fakeStream().sub }, workspace: { getTrust: async () => ({ trusted: true }) } } },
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

/** Settings of a computer whose switch is elsewhere: the Keep awake menu. */
const ELSEWHERE = ['keepScreenOn']

it('gives every setting one page, and every setting of a computer a place', async () => {
  const pagesOf = new Map<string, string[]>()
  for (const { id } of DEFAULT_SETTINGS_PAGES) {
    read.keys.clear()
    await show(id, 'paired:m', 'paired:m/w')
    for (const key of read.keys) pagesOf.set(key, [...pagesOf.get(key) ?? [], id])
  }
  expect([...pagesOf].filter(([, pages]) => pages.length > 1)).toEqual([])
  expect(machineSettingsTable.keys.filter((key) => !pagesOf.has(key))).toEqual(ELSEWHERE)
})

it('has one page per topic', () => {
  const titles = DEFAULT_SETTINGS_PAGES.map((page) => page.title)
  expect(new Set(titles).size).toBe(titles.length)
})

it('writes the settings of the picked computer to it', async () => {
  await show('agents', 'paired:m', null)
  await act(async () => [...host.querySelectorAll<HTMLElement>('[data-srow]')].find((row) => row.textContent?.includes('Agents can control Cate'))!.querySelector<HTMLButtonElement>('[role="switch"]')!.click())
  expect(set.studio).toHaveBeenCalledExactlyOnceWith({ key: 'cliEnabled', value: false })
  expect(set.this).not.toHaveBeenCalled()
})

it('shows the agents and the GitHub account of a computer without an open workspace', async () => {
  github = { status: 'connected', account: 'me' }
  await show('agents', 'this', null)
  expect(host.textContent).toContain('Not installed')
  await show('source-control', 'this', null)
  expect(host.textContent).toContain('Authenticated as me')
  // There is no workspace to open them in.
  expect(host.textContent).not.toContain('Pull requests')
})

it('has no page that mixes the personal settings with those of a computer', async () => {
  for (const { id, scope } of DEFAULT_SETTINGS_PAGES) {
    read.keys.clear()
    await show(id, 'paired:m', 'paired:m/w')
    const table: { keys: readonly string[] } = scope === 'client' ? machineSettingsTable : clientSettingsTable
    expect([id, [...read.keys].filter((key) => table.keys.includes(key))]).toEqual([id, []])
  }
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

it('opens the share dialog of the picked computer, which holds the choices', async () => {
  await show('sharing', 'paired:m', null)
  expect(host.textContent).toContain('Who can connect: Off')
  expect(host.querySelector('[role="radio"]')).toBeNull()
  const { useUIStore } = await import('../state/uiStore')
  await act(async () => [...host.querySelectorAll('button')].find((button) => button.textContent === 'Share…')!.click())
  expect(useUIStore.getState().shareComputer).toBe('paired:m')
  useUIStore.getState().openShareComputer(null)
})

it('offers agents sending notifications, off unless the person turns it on', async () => {
  await show('agents', 'paired:m', 'paired:m/w')
  const label = [...host.querySelectorAll('*')].find((node) => node.textContent === 'Agents can send notifications' && !node.children.length)!
  let row: Element = label
  while (!row.querySelector('[role="switch"]')) row = row.parentElement!
  const toggle = row.querySelector<HTMLElement>('[role="switch"]')!
  expect(toggle.getAttribute('aria-checked')).toBe('false')
  await act(async () => toggle.click())
  expect(set.studio).toHaveBeenCalledWith({ key: 'cliNotifyEnabled', value: true })
})
