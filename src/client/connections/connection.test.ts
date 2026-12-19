import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  RpcError,
  COMPATIBILITY_VERSION,
  framePortOver,
  type ByteDuplex,
} from '@kernel/rpc/contract'
import { runtimeFor, setRuntimeResolver, tryRuntimeFor } from '@kernel/rpc/client'
import { RpcServer, type CapabilityImpl } from '@kernel/rpc/runtime'
import { workspaceCapability } from '@workspace/lifecycle/contract/capability'
import { tunnelCapability } from '@runtime/tunnel/contract/capability'
import { runtimeCapability } from '@runtime/daemon/contract'
import { WorkspaceConnections, watchForWake } from './registry'
import { OVERLAP_RETRY_MS } from './connection'
import { createClientIdentity, type ClientIdentity } from './identity'
import { sessionCapability } from '@panels/framework/contract/capability'
import type { ShellTransports } from './transports'
import { RUNTIME_CAPABILITIES } from '@panels/capabilities'
import { createLifecycleBus } from '@kernel/lifecycle/contract'

/** Two ends of an in-memory byte pipe; delivery is asynchronous. */
function bytePipe(): [ByteDuplex, ByteDuplex] {
  const data: ((b: Uint8Array) => void)[] = [() => {}, () => {}]
  const close: ((r?: string) => void)[][] = [[], []]
  // Writes already made still arrive, then the close.
  let closed = false
  let finished = false
  const end = (self: 0 | 1): ByteDuplex => ({
    write(bytes) {
      if (closed) return
      const copy = bytes.slice()
      queueMicrotask(() => { if (!finished) data[1 - self](copy) })
    },
    onData(listener) { data[self] = listener },
    onClose(listener) { close[self].push(listener) },
    close(reason) {
      if (closed) return
      closed = true
      queueMicrotask(() => {
        finished = true
        for (const l of [...close[0], ...close[1]]) l(reason)
      })
    },
  })
  return [end(0), end(1)]
}

interface FakeRuntime {
  server: RpcServer
  helloClientIds: string[]
  pipes: ByteDuplex[]
  down: boolean
  dials: number[]
  dropAll(): void
}

function fakeRuntime(opts: { version?: string; compatibilityVersion?: number; build?: string; refuse?: boolean | (() => RpcError | null) } = {}): FakeRuntime {
  const rt: FakeRuntime = {
    server: new RpcServer({
      lifecycle: createLifecycleBus(),
      version: opts.version ?? '9.0.0',
      compatibilityVersion: opts.compatibilityVersion,
      build: opts.build,
      acceptHello: (hello) => {
        if (hello.client) rt.helloClientIds.push(hello.client.clientId)
        if (typeof opts.refuse === 'function') {
          const refusal = opts.refuse()
          if (refusal) throw refusal
        } else if (opts.refuse) throw new RpcError('rejected', 'unknown device')
      },
    }),
    helloClientIds: [],
    pipes: [],
    down: false,
    dials: [],
    dropAll() {
      for (const pipe of rt.pipes.splice(0)) pipe.close('dropped')
    },
  }
  rt.server.register(workspaceCapability, {
    info: () => ({ runtimeId: 'r1', root: '/w', name: 'w' }),
    getTrust: () => ({ trusted: true, decidedAt: null }),
    setTrust: ({ trusted }) => ({ trusted, decidedAt: null }),
    watchTrust: () => {},
  })
  return rt
}

function transportsFor(rt: FakeRuntime, extra: Partial<ShellTransports> = {}): ShellTransports {
  return {
    dialLocal: async () => {
      rt.dials.push(Date.now())
      if (rt.down) throw new Error('ECONNREFUSED')
      const [client, server] = bytePipe()
      rt.pipes.push(server)
      rt.server.serve(framePortOver(server, 'stream'))
      return client
    },
    dialLoopbackTcp: async () => { throw new Error('not expected') },
    ...extra,
  }
}

const identity: ClientIdentity = createClientIdentity({
  device: { name: 'test', publicKey: 'FP' },
  features: ['canvas', 'webview'],
})

let registry: WorkspaceConnections | null = null
// The client core installs the runtime slot over its connections; so do
// these tests.
let stopResolver = () => {}
afterEach(() => {
  stopResolver()
  registry?.dispose()
  registry = null
  vi.useRealTimers()
})

function openLocal(rt: FakeRuntime, extra: Partial<ShellTransports> = {}, backoff = { initialMs: 10, maxMs: 1000, factor: 2 }, sessionLingerMs = 0) {
  registry = new WorkspaceConnections({
      capabilities: RUNTIME_CAPABILITIES, identity, transports: transportsFor(rt, extra), version: '9.0.0', backoff, sessionLingerMs })
  const opened = registry
  stopResolver = setRuntimeResolver((workspaceId) => opened.get(workspaceId)?.runtime ?? null)
  return registry.open('ws1', { kind: 'local', root: '/w' })
}

describe('WorkspaceConnection', () => {
  it('observes only an existing runtime and activates it on explicit open', async () => {
    const rt = fakeRuntime()
    const attachLocal = vi.fn(transportsFor(rt).dialLocal)
    const dialLocal = vi.fn(transportsFor(rt).dialLocal)
    const connections = registry = new WorkspaceConnections({
      capabilities: RUNTIME_CAPABILITIES, identity, transports: transportsFor(rt, { dialLocal, attachLocal }), version: '9.0.0',
      backoff: { initialMs: 60_000 },
    })
    const target = { kind: 'local', root: '/w' } as const
    const trusted = async (connection: ReturnType<typeof connections.open>) => (await connection.runtime.workspace.getTrust()).trusted
    rt.down = true
    await connections.observe('ws1', target, trusted)
    expect(connections.get('ws1')).toBeUndefined()
    expect(dialLocal).not.toHaveBeenCalled()

    rt.down = false
    await connections.observe('ws1', target, async () => false)
    expect(connections.get('ws1')).toBeUndefined()
    await connections.observe('ws1', target, trusted)
    const observed = connections.get('ws1')!
    expect(observed.observing).toBe(true)
    expect(observed.startsRuntime).toBe(false)

    rt.dropAll()
    await vi.waitFor(() => expect(observed.state.kind).toBe('offline'))
    observed.retryNow()
    await expect(observed.runtime.workspace.info()).resolves.toMatchObject({ runtimeId: 'r1' })
    expect(attachLocal).toHaveBeenCalledTimes(4)
    expect(dialLocal).not.toHaveBeenCalled()

    rt.dropAll()
    await vi.waitFor(() => expect(observed.state.kind).toBe('offline'))
    expect(connections.open('ws1', target)).toBe(observed)
    await expect(observed.runtime.workspace.info()).resolves.toMatchObject({ runtimeId: 'r1' })
    expect(observed.observing).toBe(false)
    expect(dialLocal).toHaveBeenCalledOnce()
  })

  it('lets an explicit open supersede an observation waiting for trust', async () => {
    const rt = fakeRuntime()
    const transports = transportsFor(rt)
    const connections = registry = new WorkspaceConnections({
      capabilities: RUNTIME_CAPABILITIES, identity, transports: { ...transports, attachLocal: transports.dialLocal }, version: '9.0.0',
    })
    const target = { kind: 'local', root: '/w' } as const
    let finishTrust!: (trusted: boolean) => void
    const accept = vi.fn(() => new Promise<boolean>((resolve) => { finishTrust = resolve }))
    const observation = connections.observe('ws1', target, accept)
    await vi.waitFor(() => expect(accept).toHaveBeenCalledOnce())
    expect(connections.get('ws1')).toBeUndefined()
    const opened = connections.open('ws1', target)
    finishTrust(true)
    await observation
    expect(connections.getSnapshot()).toEqual([opened])
    expect(opened.observing).toBe(false)
  })

  it('reaches a machine through its bridge, framed like the local socket', async () => {
    const rt = fakeRuntime()
    const local = transportsFor(rt)
    const dialMachine = vi.fn((_machine: unknown, _root: string) => local.dialLocal('/srv/app'))
    registry = new WorkspaceConnections({
      capabilities: RUNTIME_CAPABILITIES, identity, transports: { ...local, dialMachine }, version: '9.0.0' })
    const machine = { kind: 'ssh' as const, target: { destination: 'u@box' } }
    const connection = registry.open('ws1', { kind: 'machine', machine, root: '/srv/app' })
    await expect(connection.runtime.workspace.info()).resolves.toMatchObject({ runtimeId: 'r1' })
    expect(dialMachine).toHaveBeenCalledWith(machine, '/srv/app')
    expect(connection.startsRuntime).toBe(true)
  })

  it('drops a connection that stops answering and dials again', async () => {
    const rt = fakeRuntime()
    let answer = true
    const impl = new Proxy({
      info: () => answer ? { runtimeId: 'r1' } as never : new Promise<never>(() => {}),
    } as Record<string, unknown>, { get: (target, name: string) => target[name] ?? (() => { throw new Error('not here') }) })
    rt.server.register(runtimeCapability, impl as never)
    const connection = openLocal(rt)
    await connection.runtime.workspace.info()
    await connection.checkAlive(50)
    expect(rt.dials).toHaveLength(1)
    answer = false
    await connection.checkAlive(50)
    await vi.waitFor(() => expect(rt.dials).toHaveLength(2))
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
  })

  it('shows connecting while an asked-for retry dials', async () => {
    const rt = fakeRuntime()
    rt.down = true
    const connection = openLocal(rt, {}, { initialMs: 60_000, maxMs: 60_000, factor: 1 })
    await vi.waitFor(() => expect(connection.state.kind).toBe('offline'))
    connection.retryNow()
    expect(connection.state.kind).toBe('connecting')
    await vi.waitFor(() => expect(connection.state.kind).toBe('offline'))
    expect(rt.dials).toHaveLength(2)
  })

  it('makes typed calls and fills the runtime slot', async () => {
    const rt = fakeRuntime()
    const connection = openLocal(rt)
    expect(runtimeFor('ws1')).toBe(connection.runtime)
    await expect(connection.runtime.workspace.info()).resolves.toEqual({ runtimeId: 'r1', root: '/w', name: 'w' })
    await vi.waitFor(() => expect(connection.workspaceRoot).toBe('/w'))
    expect(connection.state).toMatchObject({ kind: 'connected', runtimeVersion: '9.0.0' })
    expect(connection.clientHas('canvas')).toBe(true)
    expect(connection.clientHas('camera')).toBe(false)
    registry!.close('ws1')
    expect(tryRuntimeFor('ws1')).toBeNull()
    expect(connection.state.kind).toBe('closed')
  })

  it('reconnects with backoff, queues calls while offline and keeps its clientId', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
    const rt = fakeRuntime()
    const connection = openLocal(rt)
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state.kind).toBe('connected')
    const connectedAt = Date.now()

    rt.down = true
    rt.dropAll()
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state).toEqual({ kind: 'offline', lastSeen: connectedAt, retrying: true })

    const queued = connection.runtime.workspace.setTrust({ trusted: true })
    // 10 ms, then 20 ms, then 40 ms between dials.
    rt.dials.length = 0
    await vi.advanceTimersByTimeAsync(9)
    expect(rt.dials).toHaveLength(0)
    await vi.advanceTimersByTimeAsync(1)
    expect(rt.dials).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(19)
    expect(rt.dials).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(rt.dials).toHaveLength(2)
    expect(connection.state).toMatchObject({ kind: 'offline', retrying: true, error: 'ECONNREFUSED' })

    rt.down = false
    await vi.advanceTimersByTimeAsync(40)
    expect(rt.dials).toHaveLength(3)
    await expect(queued).resolves.toEqual({ trusted: true, decidedAt: null })
    expect(connection.state.kind).toBe('connected')

    // Backoff starts over after a successful connection.
    rt.dropAll()
    await vi.advanceTimersByTimeAsync(10)
    expect(connection.state.kind).toBe('connected')
    expect(new Set(rt.helloClientIds)).toEqual(new Set([identity.clientId]))
    expect(rt.helloClientIds.length).toBe(3)
  })

  it('connects across releases with the same compatibility version; rejects other protocols', async () => {
    const older = openLocal(fakeRuntime({ version: '8.9.0', compatibilityVersion: COMPATIBILITY_VERSION - 1 }))
    await vi.waitFor(() => expect(older.state).toEqual({ kind: 'incompatible', runtimeVersion: '8.9.0' }))
    await expect(older.runtime.workspace.info()).rejects.toThrow(/8\.9\.0/)
    registry!.close('ws1')

    const newer = openLocal(fakeRuntime({ version: '9.0.1', compatibilityVersion: COMPATIBILITY_VERSION + 1 }))
    await vi.waitFor(() => expect(newer.state).toEqual({ kind: 'incompatible', runtimeVersion: '9.0.1' }))
    registry!.close('ws1')

    // Release and build numbers do not decide protocol compatibility.
    const same = openLocal(fakeRuntime({ version: '9.1.0', build: '9.1.0+other' }))
    await vi.waitFor(() => expect(same.state).toEqual({ kind: 'connected', runtimeVersion: '9.1.0' }))
    await expect(same.runtime.workspace.info()).resolves.toEqual({ runtimeId: 'r1', root: '/w', name: 'w' })
  })

  it('stops retrying when the runtime refuses the client', async () => {
    const rt = fakeRuntime({ refuse: true })
    const connection = openLocal(rt)
    await vi.waitFor(() => expect(connection.state).toEqual({ kind: 'refused', message: 'unknown device' }))
    await new Promise((r) => setTimeout(r, 40))
    expect(rt.dials).toHaveLength(1)
  })

  it('a folder overlapping a running workspace is tried again until that one is gone', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
    let overlaps = true
    const rt = fakeRuntime({ refuse: () => overlaps ? new RpcError('rejected', 'nested', { nested: { root: '/', inside: true } }) : null })
    const connection = openLocal(rt)
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state).toMatchObject({ kind: 'refused', overlaps: { root: '/', inside: true } })
    await vi.advanceTimersByTimeAsync(OVERLAP_RETRY_MS)
    expect(rt.dials).toHaveLength(2)
    expect(connection.state.kind).toBe('refused')
    overlaps = false
    await vi.advanceTimersByTimeAsync(OVERLAP_RETRY_MS)
    expect(connection.state.kind).toBe('connected')
  })

  it('leaving tells the runtime first, and closes even when the runtime does not answer', async () => {
    const rt = fakeRuntime()
    const leave = vi.fn((): Promise<void> => Promise.resolve())
    rt.server.register(runtimeCapability, new Proxy({ leave } as Record<string, unknown>, {
      get: (target, name: string) => target[name] ?? (() => { throw new Error('not here') }),
    }) as never)
    const connection = openLocal(rt)
    await connection.runtime.workspace.info()
    await registry!.leave('ws1')
    expect(leave).toHaveBeenCalledOnce()
    expect(connection.state.kind).toBe('closed')

    leave.mockImplementation(() => new Promise<void>(() => {}))
    const stuck = registry!.open('ws1', { kind: 'local', root: '/w' })
    await stuck.runtime.workspace.info()
    await stuck.leave(20)
    expect(leave).toHaveBeenCalledTimes(2)
    expect(stuck.state.kind).toBe('closed')
  })

  it('dials at once when asked to check a connection that is down, instead of waiting out its backoff', async () => {
    const rt = fakeRuntime()
    rt.down = true
    const connection = openLocal(rt, {}, { initialMs: 60_000, maxMs: 60_000, factor: 1 })
    await vi.waitFor(() => expect(connection.state.kind).toBe('offline'))
    rt.down = false
    registry!.checkAll()
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
  })

  it('notices that the machine slept', () => {
    vi.useFakeTimers()
    let now = 0
    const onWake = vi.fn()
    const stop = watchForWake(onWake, { intervalMs: 1_000, now: () => now })
    for (let i = 0; i < 5; i++) { now += 1_000; vi.advanceTimersByTime(1_000) }
    expect(onWake).not.toHaveBeenCalled()
    now += 60_000
    vi.advanceTimersByTime(1_000)
    expect(onWake).toHaveBeenCalledOnce()
    stop()
  })

  it('shares one session channel per panel and closes it with the last release', async () => {
    const rt = fakeRuntime()
    let opened = 0
    let closed = 0
    const sessionImpl: CapabilityImpl<typeof sessionCapability> = {
      op: () => null,
      subscribe: ({ panelId }, sink) => {
        opened++
        sink.emit({ kind: 'snapshot', rev: 0, snapshot: { panelId, n: 1 } })
        return () => { closed++ }
      },
    }
    rt.server.register(sessionCapability, sessionImpl)
    const connection = openLocal(rt)
    const a = connection.subscribeSession<{ panelId: string; n: number }>('p1')
    const b = connection.subscribeSession<{ panelId: string; n: number }>('p1')
    await vi.waitFor(() => expect(a.getSnapshot()?.snapshot).toEqual({ panelId: 'p1', n: 1 }))
    expect(b.getSnapshot()).toBe(a.getSnapshot())
    expect(opened).toBe(1)
    a.release()
    a.release()
    await new Promise((r) => setTimeout(r, 5))
    expect(closed).toBe(0)
    b.release()
    await vi.waitFor(() => expect(closed).toBe(1))
  })

  it('keeps a released session open for the next view of its panel until it lingered', async () => {
    const rt = fakeRuntime()
    let opened = 0
    let closed = 0
    rt.server.register(sessionCapability, {
      op: () => null,
      subscribe: ({ panelId }, sink) => {
        opened++
        sink.emit({ kind: 'snapshot', rev: 0, snapshot: { panelId } })
        return () => { closed++ }
      },
    } satisfies CapabilityImpl<typeof sessionCapability>)
    const connection = openLocal(rt, {}, undefined, 60)
    const a = connection.subscribeSession('p1')
    await vi.waitFor(() => expect(a.getSnapshot()).not.toBeNull())
    a.release()
    await new Promise((r) => setTimeout(r, 20))
    const b = connection.subscribeSession('p1')
    // Back within the linger: the snapshot is there at once, same channel.
    expect(b.getSnapshot()?.snapshot).toEqual({ panelId: 'p1' })
    await new Promise((r) => setTimeout(r, 80))
    expect(opened).toBe(1)
    expect(closed).toBe(0)
    b.release()
    await vi.waitFor(() => expect(closed).toBe(1))
  })
})

describe('dialLoopback', () => {
  it('dials TCP on this machine for a local connection', async () => {
    const rt = fakeRuntime()
    const [mine] = bytePipe()
    const dialLoopbackTcp = vi.fn(async () => mine)
    const connection = openLocal(rt, { dialLoopbackTcp })
    await expect(connection.dialLoopback(3000)).resolves.toBe(mine)
    expect(dialLoopbackTcp).toHaveBeenCalledWith(3000)
  })

  it('opens tunnel.connect inside the connection for a network connection', async () => {
    const rt = fakeRuntime()
    const ports: number[] = []
    const tunnelImpl: CapabilityImpl<typeof tunnelCapability> = {
      connect: ({ port }, sink) => {
        ports.push(port)
        sink.onInput((bytes) => sink.bytes(new Uint8Array([...bytes].map((b) => b + 1))))
        sink.emit({ kind: 'open' })
      },
    }
    rt.server.register(tunnelCapability, tunnelImpl)
    const dialLoopbackTcp = vi.fn(async (): Promise<ByteDuplex> => { throw new Error('must not dial TCP') })
    registry = new WorkspaceConnections({
      capabilities: RUNTIME_CAPABILITIES,
      identity,
      version: '9.0.0',
      transports: {
        dialLocal: async () => { throw new Error('must not dial the local socket') },
        dialNetwork: async () => {
          const [client, server] = bytePipe()
          rt.server.serve(framePortOver(server, 'message'))
          return client
        },
        dialLoopbackTcp,
      },
    })
    const connection = registry.open('ws2', { kind: 'network', runtimeId: 'r2', endpoints: [{ kind: 'connect' }] })
    const pipe = await connection.dialLoopback(5173)
    const received: number[] = []
    pipe.onData((bytes) => received.push(...bytes))
    pipe.write(new Uint8Array([1, 2, 3]))
    await vi.waitFor(() => expect(received).toEqual([2, 3, 4]))
    expect(ports).toEqual([5173])
    expect(dialLoopbackTcp).not.toHaveBeenCalled()
    const closedWith = new Promise<string | undefined>((resolve) => pipe.onClose(resolve))
    pipe.close('done')
    await expect(closedWith).resolves.toBe('done')
  })
})
