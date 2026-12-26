import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState } from '@client/connections'
import { createTrustStore, openTrusted, trustStore, type TrustApi, type MachineList } from '@client/machines'
import { installClientApp, type ClientApp } from '../../app'
import { thisComputer, workspaceEntry } from '../../../../../../test/fakeClientApp'
import { DIALOG_TOP } from '../../../kernel/interaction'
import { WorkspaceGate } from './WorkspaceGate'
import { noRuntimeUpdates } from '@client/connections/testing'

// The workspace's document: synced (or not yet) as each test sets it.
const others = vi.hoisted(() => [])
const doc = vi.hoisted(() => {
  const listeners = new Set<() => void>()
  const store = {
    synced: true,
    isSynced: () => store.synced,
    getSnapshot: () => ({ panels: {} }),
    subscribe: (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } },
    set(synced: boolean) {
      store.synced = synced
      for (const l of [...listeners]) l()
    },
  }
  return store
})
vi.mock('@client/document', () => ({
  otherClientsOf: () => others,
  documentStoreFor: () => doc,
  documentStoresVersion: () => 0,
  subscribeDocumentStores: () => () => {},
}))

let host: HTMLDivElement
let root: Root

function fakeConnection(state: ConnectionState) {
  const listeners = new Set<() => void>()
  const connection = {
    workspaceId: 'this/ws',
    startsRuntime: true,
    state,
    getState: () => connection.state,
    subscribe: (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } },
    retryNow: vi.fn(),
    machine: { key: 'this' },
    set(next: ConnectionState) {
      connection.state = next
      for (const l of [...listeners]) l()
    },
  }
  return connection
}

const machines = {
  get: () => workspaceEntry('this/ws'),
  machine: () => thisComputer,
  getSnapshot: () => ({ machines: [thisComputer], entries: [], recent: [], open: [] }),
  open: async () => { opened.set(true) },
} as unknown as MachineList

/** Whether this client has the workspace open. */
const opened = {
  value: true,
  listeners: new Set<() => void>(),
  set(value: boolean) { opened.value = value; for (const l of [...opened.listeners]) l() },
}

function mount(connection: ReturnType<typeof fakeConnection>) {
  const connections = { get: () => (opened.value ? connection : undefined), subscribe: (l: () => void) => { opened.listeners.add(l); return () => { opened.listeners.delete(l) } } } as unknown as ClientApp['connections']
  installClientApp({ runtimeUpdates: noRuntimeUpdates, machines, connections, version: '2.0.5' })
  act(() => root.render(<WorkspaceGate workspaceId="this/ws"><button>panel</button></WorkspaceGate>))
  return connections
}

const cover = () => host.querySelector('[data-connection-blocker]')
const opening = () => host.querySelector('[data-workspace-opening]')

beforeEach(() => {
  doc.synced = true
  opened.value = true
  vi.useFakeTimers()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installClientApp(null)
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('WorkspaceGate', () => {
  it('shows a ready workspace at once', async () => {
    mount(fakeConnection({ kind: 'connected' }))
    await act(async () => {})
    expect(opening()).toBeNull()
    expect(host.textContent).toContain('panel')
  })

  it('puts its card where every dialog sits, at the top', () => {
    mount(fakeConnection({ kind: 'stopped' }))
    expect(cover()!.className).toContain(DIALOG_TOP)
    expect(cover()!.className).toContain('items-start')
  })

  it('shows what is opening at the height of the cards that may follow', () => {
    doc.synced = false
    mount(fakeConnection({ kind: 'connecting' } as ConnectionState))
    expect(host.querySelector('[data-opening-loader]')!.className).toContain(DIALOG_TOP)
  })

  it('shows neither the windows nor a card until the document is in, then the windows', async () => {
    doc.synced = false
    const connection = fakeConnection({ kind: 'connecting' } as ConnectionState)
    mount(connection)
    expect(opening()).not.toBeNull()
    expect(cover()).toBeNull()
    // Connected, the document not in yet: still no (empty) windows.
    act(() => connection.set({ kind: 'connected' }))
    expect(host.textContent).not.toContain('panel')
    await act(async () => doc.set(true))
    expect(opening()).toBeNull()
    expect(host.textContent).toContain('panel')
  })

  it('shows the status card after a grace and keeps it up long enough to read', async () => {
    doc.synced = false
    const connection = fakeConnection({ kind: 'connecting' } as ConnectionState)
    mount(connection)
    expect(cover()).toBeNull()
    act(() => { vi.advanceTimersByTime(400) })
    expect(cover()?.textContent).toContain('Starting Cate.')
    await act(async () => { connection.set({ kind: 'connected' }); doc.set(true) })
    expect(opening()).not.toBeNull()
    act(() => { vi.advanceTimersByTime(300) })
    expect(opening()).toBeNull()
    expect(host.textContent).toContain('panel')
  })

  it('a refused connection says so at once', () => {
    doc.synced = false
    mount(fakeConnection({ kind: 'refused', message: 'Runtime refused the connection' }))
    expect(cover()?.textContent).toContain('Connection refused')
  })

  it('asks about trust in the workspace\'s place and shows the workspace once answered', async () => {
    const store = createTrustStore(() => ({
      getTrust: async () => ({ trusted: false, decidedAt: null }),
      setTrust: async () => ({ trusted: true, decidedAt: null }),
    }) as unknown as TrustApi)
    vi.spyOn(trustStore, 'current').mockImplementation(() => store.current())
    vi.spyOn(trustStore, 'subscribe').mockImplementation((l) => store.subscribe(l))
    vi.spyOn(trustStore, 'answer').mockImplementation((t) => store.answer(t))
    opened.value = false
    const connections = mount(fakeConnection({ kind: 'connected' }))
    let result!: { trusted: Promise<boolean> }
    await act(async () => { result = await openTrusted({ machines, connections, store }, 'this/ws') })
    expect(host.textContent).toContain('Do you trust this workspace?')
    expect(host.textContent).not.toContain('panel')
    await act(async () => { [...host.querySelectorAll('button')].find((b) => b.textContent?.startsWith('Trust and open'))!.click() })
    await expect(result.trusted).resolves.toBe(true)
    await act(async () => { vi.advanceTimersByTime(300) })
    expect(host.textContent).toContain('panel')
  })
})
