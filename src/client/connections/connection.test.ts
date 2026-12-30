import { afterEach, describe, expect, it, vi } from 'vitest'
import { RpcError, COMPATIBILITY_VERSION, type ByteDuplex } from '@kernel/rpc/contract'
import { workspaceFor, setWorkspaceResolver, tryWorkspaceFor } from '@kernel/rpc/client'
import type { CapabilityImpl, RpcServer } from '@kernel/rpc/runtime'
import { tunnelCapability } from '@runtime/tunnel/contract/capability'
import { Connections, watchForWake } from './registry'
import { OVERLAP_RETRY_MS } from './connection'
import { createClientIdentity, type ClientIdentity } from './identity'
import { sessionCapability } from '@panels/framework/contract/capability'
import type { MachineTarget, ShellTransports } from './transports'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { duplexPair } from '../../test/duplexPair'
import { FakeMachine, fakeWorkspace, type FakeMachineOptions } from '../../test/fakeMachine'

const identity: ClientIdentity = createClientIdentity({
  device: { name: 'test', publicKey: 'FP' },
  features: ['canvas', 'webview'],
})
/** A machine with the workspace `w1`. */
function fakeMachine(opts?: FakeMachineOptions): FakeMachine {
  const machine = new FakeMachine(opts)
  machine.workspaces.set('w1', fakeWorkspace())
  return machine
}

const capabilities = { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES }

let registry: Connections | null = null
// The client core installs the runtime slot over its connections; so do
// these tests.
let stopResolver = () => {}
afterEach(() => {
  stopResolver()
  registry?.dispose()
  registry = null
  vi.useRealTimers()
})

function connect(machine: FakeMachine, opts: { transports?: Partial<ShellTransports>; backoff?: { initialMs: number; maxMs: number; factor: number }; sessionLingerMs?: number; target?: MachineTarget } = {}) {
  const connections = registry = new Connections({
    capabilities, identity, version: '9.0.0',
    transports: { dialLocal: machine.dial, ...opts.transports },
    backoff: opts.backoff ?? { initialMs: 10, maxMs: 1000, factor: 2 },
    sessionLingerMs: opts.sessionLingerMs ?? 0,
  })
  stopResolver = setWorkspaceResolver((workspaceId) => connections.get(workspaceId)?.runtime ?? null)
  return connections.connect('m', opts.target ?? { kind: 'this' })
}

function openLocal(machine: FakeMachine, opts: Parameters<typeof connect>[1] = {}, id = 'w1') {
  const connected = registry?.machine('m') ?? connect(machine, opts)
  return registry!.open(`m/${id}`, connected, id)
}

const slow = { initialMs: 60_000, maxMs: 60_000, factor: 1 }

/** A session capability that counts its open channels. */
function countingSessions(counts: { opened: number; closed: number }): CapabilityImpl<typeof sessionCapability> {
  return {
    op: () => null,
    subscribe: ({ panelId }, sink) => {
      const n = ++counts.opened
      sink.emit({ kind: 'snapshot', rev: 0, snapshot: { panelId, n } })
      return () => { counts.closed++ }
    },
  }
}

describe('MachineConnection', () => {
  it('reaches another machine through its bridge, framed like the local socket', async () => {
    const machine = fakeMachine()
    const box = { kind: 'ssh' as const, target: { destination: 'u@box' } }
    const dialCommand = vi.fn(() => machine.dial())
    const connection = connect(machine, { transports: { dialCommand }, target: box })
    await expect(connection.api.runtime.info()).resolves.toMatchObject({ machineId: 'm1' })
    expect(dialCommand).toHaveBeenCalledWith(box)
    expect(connection.startsRuntime).toBe(true)
  })

  it('dials a machine it runs commands on again only for a workspace open there', async () => {
    const machine = fakeMachine()
    const connection = connect(machine, { transports: { dialCommand: () => machine.dial() }, target: { kind: 'wsl', distro: 'Ubuntu' } })
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
    machine.dropAll()
    await vi.waitFor(() => expect(connection.state).toMatchObject({ kind: 'offline', retrying: false }))
    registry!.checkAll()
    await new Promise((r) => setTimeout(r, 40))
    expect(machine.dials).toBe(1)

    const workspace = openLocal(machine)
    await vi.waitFor(() => expect(workspace.state.kind).toBe('connected'))
    machine.dropAll()
    await vi.waitFor(() => expect(machine.dials).toBe(3))
    await vi.waitFor(() => expect(workspace.state.kind).toBe('connected'))
  })

  it('drops a connection that stops answering and dials again', async () => {
    const machine = fakeMachine()
    const connection = connect(machine)
    await connection.api.runtime.info()
    await connection.checkAlive(50)
    expect(machine.dials).toBe(1)
    machine.answers = false
    await connection.checkAlive(50)
    await vi.waitFor(() => expect(machine.dials).toBe(2))
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
  })

  it('shows connecting while an asked-for retry dials', async () => {
    const machine = fakeMachine()
    machine.down = true
    const connection = connect(machine, { backoff: slow })
    await vi.waitFor(() => expect(connection.state.kind).toBe('offline'))
    connection.retryNow()
    expect(connection.state.kind).toBe('connecting')
    await vi.waitFor(() => expect(connection.state.kind).toBe('offline'))
    expect(machine.dials).toBe(2)
  })

  it('reconnects with backoff, queues calls while offline and keeps its clientId', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
    const machine = fakeMachine()
    const connection = openLocal(machine)
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state.kind).toBe('connected')
    const connectedAt = Date.now()

    machine.down = true
    machine.dropAll()
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state).toEqual({ kind: 'offline', lastSeen: connectedAt, retrying: true })

    const queued = connection.runtime.workspace.setTrust({ trusted: true })
    // 10 ms, then 20 ms, then 40 ms between dials.
    machine.dials = 0
    await vi.advanceTimersByTimeAsync(9)
    expect(machine.dials).toBe(0)
    await vi.advanceTimersByTimeAsync(1)
    expect(machine.dials).toBe(1)
    await vi.advanceTimersByTimeAsync(19)
    expect(machine.dials).toBe(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(machine.dials).toBe(2)
    expect(connection.state).toMatchObject({ kind: 'offline', retrying: true, error: 'ECONNREFUSED' })

    machine.down = false
    await vi.advanceTimersByTimeAsync(40)
    expect(machine.dials).toBe(3)
    await expect(queued).resolves.toEqual({ trusted: true, decidedAt: null })
    expect(connection.state.kind).toBe('connected')

    // Backoff starts over after a successful connection.
    machine.dropAll()
    await vi.advanceTimersByTimeAsync(10)
    expect(connection.state.kind).toBe('connected')
    expect(machine.helloClientIds).toEqual([identity.clientId, identity.clientId, identity.clientId])
  })

  it('connects across releases with the same compatibility version; rejects other protocols', async () => {
    const olderMachine = fakeMachine({ version: '8.9.0', compatibilityVersion: COMPATIBILITY_VERSION - 1 })
    const older = openLocal(olderMachine)
    await vi.waitFor(() => expect(older.state).toEqual({ kind: 'incompatible', runtimeVersion: '8.9.0' }))
    // Asked at any version, so it can be brought in line; its workspaces are not opened.
    await expect(older.machine.api.runtime.info()).resolves.toMatchObject({ machineId: 'm1' })
    expect(olderMachine.opened).toEqual([])
    registry!.dispose()
    registry = null

    const newer = connect(fakeMachine({ version: '9.0.1', compatibilityVersion: COMPATIBILITY_VERSION + 1 }))
    await vi.waitFor(() => expect(newer.state).toEqual({ kind: 'incompatible', runtimeVersion: '9.0.1' }))
    registry!.dispose()

    // Release and build numbers do not decide protocol compatibility.
    const same = connect(fakeMachine({ version: '9.1.0', build: '9.1.0+other' }))
    await vi.waitFor(() => expect(same.state).toEqual({ kind: 'connected', runtimeVersion: '9.1.0' }))
  })

  it('stops retrying when the machine refuses the client', async () => {
    const machine = fakeMachine({ refuse: () => new RpcError('rejected', 'unknown device') })
    const connection = openLocal(machine)
    await vi.waitFor(() => expect(connection.state).toEqual({ kind: 'refused', message: 'unknown device' }))
    await new Promise((r) => setTimeout(r, 40))
    expect(machine.dials).toBe(1)
  })

  it('stays stopped after someone stopped the runtime, until asked', async () => {
    const machine = fakeMachine()
    const connection = openLocal(machine)
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
    await connection.machine.api.runtime.info()
    machine.announceStop('stop')
    await connection.machine.api.runtime.info()
    machine.dropAll()
    await vi.waitFor(() => expect(connection.state.kind).toBe('stopped'))
    await new Promise((r) => setTimeout(r, 40))
    expect(machine.dials).toBe(1)
    connection.retryNow()
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
  })

  it('leaving says so for every workspace on it, and ends even when the machine does not answer', async () => {
    const machine = fakeMachine()
    machine.workspaces.set('w2', fakeWorkspace())
    const connection = openLocal(machine)
    const other = openLocal(machine, {}, 'w2')
    await Promise.all([connection.runtime.workspace.info(), other.runtime.workspace.info()])
    await registry!.leave('m')
    expect(machine.left.sort()).toEqual(['w1', 'w2'])
    expect(connection.machine.state.kind).toBe('closed')
    expect(connection.state.kind).toBe('closed')
    expect(registry!.getMachines()).toEqual([])

    machine.answers = false
    const stuck = registry!.connect('m', { kind: 'this' })
    await vi.waitFor(() => expect(stuck.state.kind).toBe('connected'))
    await stuck.leave(20)
    expect(stuck.state.kind).toBe('closed')
  })

  it('a client that goes away leaves nothing on purpose', async () => {
    const machine = fakeMachine()
    await openLocal(machine).runtime.workspace.info()
    registry!.dispose()
    await new Promise((r) => setTimeout(r, 10))
    expect(machine.left).toEqual([])
    expect(machine.server.connections()).toEqual([])
  })

  it('dials at once when asked to check a connection that is down, instead of waiting out its backoff', async () => {
    const machine = fakeMachine()
    machine.down = true
    const connection = connect(machine, { backoff: slow })
    await vi.waitFor(() => expect(connection.state.kind).toBe('offline'))
    machine.down = false
    registry!.checkAll()
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
  })

  it('notices that the computer slept', () => {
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
})

describe('WorkspaceConnection', () => {
  it('makes typed calls and fills the runtime slot', async () => {
    const connection = openLocal(fakeMachine())
    expect(workspaceFor('m/w1')).toBe(connection.runtime)
    await expect(connection.runtime.workspace.info()).resolves.toEqual({ workspaceId: 'w1', root: '/w', name: 'w' })
    await vi.waitFor(() => expect(connection.workspaceRoot).toBe('/w'))
    expect(connection.state).toMatchObject({ kind: 'connected', runtimeVersion: '9.0.0' })
    expect(connection.clientHas('canvas')).toBe(true)
    expect(connection.clientHas('camera')).toBe(false)
    registry!.close('m/w1')
    expect(tryWorkspaceFor('m/w1')).toBeNull()
    expect(connection.state.kind).toBe('closed')
  })

  it('several share one dial, and the sessions of each resume after a drop', async () => {
    const machine = fakeMachine()
    const counts = { a: { opened: 0, closed: 0 }, b: { opened: 0, closed: 0 } }
    const second = fakeWorkspace('/other')
    ;(machine.workspaces.get('w1') as RpcServer).register(sessionCapability, countingSessions(counts.a))
    second.register(sessionCapability, countingSessions(counts.b))
    machine.workspaces.set('w2', second)
    const a = openLocal(machine)
    const b = openLocal(machine, {}, 'w2')
    const sessionA = a.subscribeSession<{ n: number }>('p')
    const sessionB = b.subscribeSession<{ n: number }>('p')
    await vi.waitFor(() => expect([sessionA.getSnapshot()?.snapshot.n, sessionB.getSnapshot()?.snapshot.n]).toEqual([1, 1]))
    expect(machine.dials).toBe(1)

    machine.dropAll()
    await vi.waitFor(() => expect([sessionA.getSnapshot()?.snapshot.n, sessionB.getSnapshot()?.snapshot.n]).toEqual([2, 2]))
    expect(machine.dials).toBe(2)
    expect([a.state.kind, b.state.kind]).toEqual(['connected', 'connected'])
  })

  it('one closed for everyone stays stopped until opened again, then its sessions resume; the other goes on', async () => {
    const machine = fakeMachine()
    const counts = { opened: 0, closed: 0 }
    const first = machine.workspaces.get('w1') as RpcServer
    first.register(sessionCapability, countingSessions(counts))
    machine.workspaces.set('w2', fakeWorkspace('/other'))
    const connection = openLocal(machine)
    const other = openLocal(machine, {}, 'w2')
    const session = connection.subscribeSession<{ n: number }>('p')
    await vi.waitFor(() => expect(session.getSnapshot()?.snapshot.n).toBe(1))
    first.close('closed', new RpcError('gone', 'w was closed.'))
    await vi.waitFor(() => expect(connection.state).toEqual({ kind: 'stopped' }))
    await expect(other.runtime.workspace.info()).resolves.toMatchObject({ root: '/other' })

    // A reconnect of the machine does not start it either.
    machine.dropAll()
    await vi.waitFor(() => expect(machine.opened).toEqual(['w1', 'w2', 'w2']))
    await vi.waitFor(() => expect(other.state.kind).toBe('connected'))
    expect(connection.state.kind).toBe('stopped')

    connection.retryNow()
    await vi.waitFor(() => expect(connection.state.kind).toBe('connected'))
    await vi.waitFor(() => expect(session.getSnapshot()?.snapshot.n).toBe(2))
  })

  it('one refused leaves the other working, and opens when asked again', async () => {
    const machine = fakeMachine()
    machine.workspaces.set('w2', new RpcError('gone', 'The folder /w does not exist.'))
    const connection = openLocal(machine)
    const refused = openLocal(machine, {}, 'w2')
    await vi.waitFor(() => expect(refused.state).toEqual({ kind: 'refused', message: 'The folder /w does not exist.' }))
    await expect(connection.runtime.workspace.info()).resolves.toMatchObject({ root: '/w' })
    expect(connection.state.kind).toBe('connected')
    machine.workspaces.set('w2', fakeWorkspace('/back'))
    refused.retryNow()
    await expect(refused.runtime.workspace.info()).resolves.toMatchObject({ root: '/back' })
  })

  it('opens again by itself when its channel ends without a reason', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
    const machine = fakeMachine()
    const connection = openLocal(machine)
    await vi.advanceTimersByTimeAsync(0)
    ;(machine.workspaces.get('w1') as RpcServer).close('idle')
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state.kind).toBe('connecting')
    await vi.advanceTimersByTimeAsync(1_000)
    expect(connection.state.kind).toBe('connected')
    expect(machine.dials).toBe(1)
  })

  it('a folder overlapping an open workspace is tried again until that one is gone', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
    const machine = fakeMachine()
    machine.workspaces.set('w2', new RpcError('rejected', 'nested', { nested: { id: 'w1', root: '/', inside: true } }))
    const connection = openLocal(machine, {}, 'w2')
    await vi.advanceTimersByTimeAsync(0)
    expect(connection.state).toMatchObject({ kind: 'refused', overlaps: { id: 'w1', root: '/', inside: true } })
    await vi.advanceTimersByTimeAsync(OVERLAP_RETRY_MS)
    expect(machine.opened).toHaveLength(2)
    expect(connection.state.kind).toBe('refused')
    machine.workspaces.set('w2', fakeWorkspace())
    await vi.advanceTimersByTimeAsync(OVERLAP_RETRY_MS)
    expect(connection.state.kind).toBe('connected')
    expect(machine.dials).toBe(1)
  })

  it('closing one leaves it on purpose; its machine stays connected', async () => {
    const machine = fakeMachine()
    const connection = openLocal(machine)
    await connection.runtime.workspace.info()
    registry!.close('m/w1')
    await vi.waitFor(() => expect(machine.left).toEqual(['w1']))
    expect(connection.machine.state.kind).toBe('connected')
  })

  it('shares one session channel per panel and closes it with the last release', async () => {
    const machine = fakeMachine()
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
    ;(machine.workspaces.get('w1') as RpcServer).register(sessionCapability, sessionImpl)
    const connection = openLocal(machine)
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
    const machine = fakeMachine()
    let opened = 0
    let closed = 0
    ;(machine.workspaces.get('w1') as RpcServer).register(sessionCapability, {
      op: () => null,
      subscribe: ({ panelId }, sink) => {
        opened++
        sink.emit({ kind: 'snapshot', rev: 0, snapshot: { panelId } })
        return () => { closed++ }
      },
    } satisfies CapabilityImpl<typeof sessionCapability>)
    const connection = openLocal(machine, { sessionLingerMs: 60 })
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
  it('dials TCP on this computer for this machine', async () => {
    const [mine] = duplexPair()
    const dialLoopbackTcp = vi.fn(async () => mine)
    const connection = connect(fakeMachine(), { transports: { dialLoopbackTcp } })
    await expect(connection.dialLoopback(3000)).resolves.toBe(mine)
    expect(dialLoopbackTcp).toHaveBeenCalledWith(3000)
    expect(connection.reachesClientNetwork).toBe(true)
  })

  it('opens tunnel.connect inside the connection of a paired machine', async () => {
    const machine = fakeMachine()
    const ports: number[] = []
    const tunnelImpl: CapabilityImpl<typeof tunnelCapability> = {
      connect: ({ port }, sink) => {
        ports.push(port)
        sink.onInput((bytes) => sink.bytes(new Uint8Array([...bytes].map((b) => b + 1))))
        sink.emit({ kind: 'open' })
      },
    }
    machine.server.register(tunnelCapability, tunnelImpl)
    const dialLoopbackTcp = vi.fn(async (): Promise<ByteDuplex> => { throw new Error('must not dial TCP') })
    const connection = connect(machine, {
      target: { kind: 'paired', machineId: 'm2', endpoints: [{ kind: 'connect' }], publicKey: '00' },
      transports: {
        dialNetwork: () => machine.dial('message'),
        dialLoopbackTcp,
      },
    })
    expect(connection.reachesClientNetwork).toBe(false)
    expect(connection.startsRuntime).toBe(false)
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
