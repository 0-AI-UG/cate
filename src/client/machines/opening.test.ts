// Opening a workspace: the phase rule, and `openTrusted`, which keeps the
// workspace opening until its trust is settled.

import { beforeEach, describe, expect, it, vi } from 'vitest'
import { joinRunning, openTrusted, workspacePhase, workspacePhaseOf, type OpeningDeps } from './opening'
import { createTrustStore, type TrustApi, type TrustStore } from './trust'

// The workspace's document is in: only trust keeps it opening.
vi.mock('@client/document', () => ({
  documentStoreFor: () => ({ isSynced: () => true }),
  subscribeDocumentStores: () => () => {},
}))

describe('workspacePhase', () => {
  const connecting = { kind: 'connecting' } as const
  const connected = { kind: 'connected' } as const
  const offline = { kind: 'offline', lastSeen: null, retrying: true } as const

  it('is closed without a connection', () => {
    expect(workspacePhase({ state: null, synced: false, trusting: false })).toBe('closed')
    expect(workspacePhase({ state: { kind: 'closed' }, synced: true, trusting: false })).toBe('closed')
  })

  it('is opening until the first document and the trust answer are in', () => {
    expect(workspacePhase({ state: connecting, synced: false, trusting: true })).toBe('opening')
    // Connected, the document not here yet: no empty layout in between.
    expect(workspacePhase({ state: connected, synced: false, trusting: false })).toBe('opening')
    expect(workspacePhase({ state: connected, synced: true, trusting: true })).toBe('opening')
    expect(workspacePhase({ state: connected, synced: true, trusting: false })).toBe('ready')
  })

  it('stays ready over a dropped connection once it had its document', () => {
    expect(workspacePhase({ state: offline, synced: true, trusting: false })).toBe('ready')
    expect(workspacePhase({ state: { kind: 'stopped' }, synced: true, trusting: false })).toBe('ready')
  })

  it('is unavailable when the connection failed before the first document', () => {
    expect(workspacePhase({ state: offline, synced: false, trusting: false })).toBe('unavailable')
    expect(workspacePhase({ state: { kind: 'incompatible', runtimeVersion: '1' }, synced: false, trusting: true })).toBe('unavailable')
  })
})

let trusted: Set<string>
let store: TrustStore
let connections: Map<string, unknown>

const trustOf = (id: string) => ({
  getTrust: async () => ({ trusted: trusted.has(id), decidedAt: null }),
  setTrust: async ({ trusted: value }: { trusted: boolean }) => {
    if (value) trusted.add(id)
    return { trusted: value, decidedAt: null }
  },
}) as TrustApi

beforeEach(() => {
  trusted = new Set()
  connections = new Map()
  store = createTrustStore(trustOf)
})

const tick = () => new Promise((r) => setTimeout(r, 0))

function setup() {
  const opens = vi.fn()
  const hide = vi.fn()
  const listeners = new Set<() => void>()
  const entry = (id: string, open = false) => ({ id, machine: 'this', root: `/${id}`, name: id, lastOpenedAt: 0, open, work: [], devices: [] })
  const machine = { live: false, entries: [] as ReturnType<typeof entry>[] }
  const open = {
    get: (id: string) => connections.get(id),
    close: vi.fn((id: string) => { connections.delete(id) }),
  } as unknown as OpeningDeps['connections']
  const deps = {
    machines: {
      get: (id: string) => entry(id),
      machine: () => ({ key: 'this', kind: 'this', name: 'This computer', state: null, live: machine.live }),
      getSnapshot: () => ({ entries: machine.entries }),
      subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
      open: async (id: string) => {
        opens(id)
        connections.set(id, { state: { kind: 'connected' }, runtime: { workspace: trustOf(id) }, subscribe: () => () => {} })
      },
      hide,
    },
    connections: open,
    store,
  } as unknown as OpeningDeps
  const list = (...entries: ReturnType<typeof entry>[]) => {
    Object.assign(machine, { live: true, entries })
    for (const listener of [...listeners]) listener()
  }
  return { deps, opens, hide, close: open.close, entry, list }
}

describe('openTrusted', () => {
  it('shares one trust answer between concurrent explicit opens', async () => {
    const { deps, opens } = setup()
    const [first, second] = await Promise.all([openTrusted(deps, 'ws'), openTrusted(deps, 'ws')])
    await tick()
    expect(store.current()).toMatchObject({ workspaceId: 'ws', label: '/ws' })
    await store.answer(true)
    await expect(first.trusted).resolves.toBe(true)
    await expect(second.trusted).resolves.toBe(true)
    expect(opens).toHaveBeenCalledTimes(1)
  })

  it('opens, asks once its runtime answers, and only leaves a declined workspace', async () => {
    const { deps, hide, close } = setup()
    const opened = await openTrusted(deps, 'ws')
    await tick()
    expect(store.current()).toMatchObject({ workspaceId: 'ws' })
    await store.answer(false)
    await expect(opened.trusted).resolves.toBe(false)
    expect(close).toHaveBeenCalledWith('ws')
    expect(hide).not.toHaveBeenCalled()
  })

  it('is opening from the call until the trust answer, then ready', async () => {
    const { deps } = setup()
    const opened = await openTrusted(deps, 'ws')
    expect(workspacePhaseOf(deps.connections, 'ws')).toBe('opening')
    await tick()
    await store.answer(true)
    await opened.trusted
    expect(workspacePhaseOf(deps.connections, 'ws')).toBe('ready')
  })

  it('is ready at once for a trusted workspace once it answers', async () => {
    const { deps } = setup()
    trusted.add('ws')
    await (await openTrusted(deps, 'ws')).trusted
    expect(store.current()).toBeNull()
    expect(workspacePhaseOf(deps.connections, 'ws')).toBe('ready')
  })

  it('asks nothing for a workspace already open', async () => {
    const { deps, opens } = setup()
    trusted.add('ws')
    await (await openTrusted(deps, 'ws')).trusted
    await expect((await openTrusted(deps, 'ws')).trusted).resolves.toBe(true)
    expect(opens).toHaveBeenCalledOnce()
  })
})

describe('joinRunning', () => {
  it('joins the trusted workspaces that run once the list is there, and starts nothing', async () => {
    const { deps, opens, entry, list } = setup()
    trusted.add('a')
    joinRunning(deps, 'this')
    expect(opens).not.toHaveBeenCalled()
    list(entry('a', true), entry('b', true), entry('c'))
    await tick()
    expect(opens.mock.calls).toEqual([['a'], ['b']])
    // Not trusted: left without a question.
    await vi.waitFor(() => expect([...connections.keys()]).toEqual(['a']))
    expect(store.current()).toBeNull()
    // Only once: one that starts later is opened by who wants it.
    list(entry('a', true), entry('c', true))
    await tick()
    expect(opens).toHaveBeenCalledTimes(2)
  })

  it('a person who opens one being joined is asked about it', async () => {
    const { deps, entry, list } = setup()
    joinRunning(deps, 'this')
    list(entry('ws', true))
    const opened = await openTrusted(deps, 'ws')
    await tick()
    expect(store.current()).toMatchObject({ workspaceId: 'ws' })
    await store.answer(true)
    await expect(opened.trusted).resolves.toBe(true)
  })
})
