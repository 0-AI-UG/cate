import { afterEach, describe, expect, it, vi } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import { setRuntimeResolver, tryRuntimeFor } from '@kernel/rpc/client'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import type { NetworkTarget } from '@runtime/transports/contract'
import { Connections, createClientIdentity, type ShellTransports } from '@client/connections'
import { FakeMachine, fakeEntry, fakeWorkspace } from '../../test/fakeMachine'
import { MachineList } from './machineList'
import { MACHINES_DOCUMENT, type MachinesFile } from './machinesFile'

const identity = createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] })
const box = { kind: 'ssh', target: { destination: 'u@box' } } as const
const BOX = 'ssh:ssh u@box'
const studio: NetworkTarget = { machineId: 'M2', endpoints: [{ kind: 'lan', address: '10.0.0.2', port: 4000 }], publicKey: 'ab' }

const cleanup: (() => void)[] = []
afterEach(() => { for (const fn of cleanup.splice(0)) fn() })

/** This computer, with the workspaces `a` and `b`. */
function computer(): FakeMachine {
  const machine = new FakeMachine()
  machine.list = [fakeEntry('a', '/home/me/alpha', { lastOpenedAt: 1 }), fakeEntry('b', '/home/me/beta', { lastOpenedAt: 2 })]
  for (const { id, root } of machine.list) machine.workspaces.set(id, fakeWorkspace(root))
  return machine
}

/** A client of this device: a window. */
async function client(machine: FakeMachine, store = createMemoryDeviceStore(), transports: ShellTransports = {}) {
  const connections = new Connections({
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
    identity, version: '9.0.0', backoff: { initialMs: 1 },
    transports: { dialLocal: machine.dial, ...transports },
  })
  const list = new MachineList({ store, connections, runsHere: true })
  // As the client core does.
  const stopResolver = setRuntimeResolver((workspaceId) => connections.get(workspaceId)?.runtime ?? null)
  cleanup.push(() => list.dispose(), () => connections.dispose(), stopResolver)
  await list.load()
  const ids = () => list.getSnapshot().entries.map((entry) => entry.id)
  return { store, connections, list, ids }
}

/** The client once this computer sent its list. */
async function connected(machine: FakeMachine, ...rest: [store?: ReturnType<typeof createMemoryDeviceStore>, transports?: ShellTransports]) {
  const c = await client(machine, ...rest)
  c.list.start()
  await vi.waitFor(() => expect(c.list.machine('this')?.live).toBe(true))
  return c
}

describe('MachineList', () => {
  it('shows the workspaces the machine lists, without opening any', async () => {
    const machine = computer()
    machine.list[1] = { ...machine.list[1], open: true, work: [{ kind: 'agents', label: 'Claude' }] }
    const { list, connections } = await connected(machine)
    expect(list.getSnapshot().entries).toEqual([
      { id: 'this/a', machine: 'this', root: '/home/me/alpha', name: 'alpha', lastOpenedAt: 1, open: false, work: [], devices: [] },
      { id: 'this/b', machine: 'this', root: '/home/me/beta', name: 'beta', lastOpenedAt: 2, open: true, work: [{ kind: 'agents', label: 'Claude' }], devices: [] },
    ])
    expect(list.getSnapshot().machines).toMatchObject([{ key: 'this', name: 'This computer', state: { kind: 'connected' } }])
    expect(list.getSnapshot().recent.map((entry) => entry.id)).toEqual(['this/b', 'this/a'])
    expect(connections.getSnapshot()).toEqual([])
    expect(machine.opened).toEqual([])
  })

  it('shows the last known workspaces while the machine is offline, as not running', async () => {
    const machine = computer()
    machine.setList([{ ...machine.list[0], open: true }, machine.list[1]])
    const { store } = await connected(machine)
    machine.down = true
    machine.dropAll()
    const again = await client(machine, store)
    expect(again.ids()).toEqual(['this/a', 'this/b'])
    again.list.start()
    await vi.waitFor(() => expect(again.list.machine('this')).toMatchObject({ live: false, state: { kind: 'offline' } }))
    expect(again.list.get('this/a')).toMatchObject({ name: 'alpha', root: '/home/me/alpha', open: false })

    machine.down = false
    await vi.waitFor(() => expect(again.list.get('this/a')?.open).toBe(true))
  })

  it('opens a workspace as a connection, and does not move it', async () => {
    const machine = computer()
    const { list, connections, ids } = await connected(machine)
    const connection = await list.open('this/b')
    expect(connections.get('this/b')).toBe(connection)
    expect(tryRuntimeFor('this/b')).toBe(connection.runtime)
    await expect(connection.runtime.workspace.info()).resolves.toMatchObject({ root: '/home/me/beta' })
    expect(list.getSnapshot().open).toEqual(['this/b'])
    expect(ids()).toEqual(['this/a', 'this/b'])
    await expect(list.open('this/nothing')).rejects.toThrow('Unknown workspace')
  })

  it('adds a folder on its machine; it joins last', async () => {
    const machine = computer()
    const { list, ids } = await connected(machine)
    await list.reorder(['this/b', 'this/a'])
    const id = await list.addFolder('this', '/srv/new')
    expect(list.get(id)).toMatchObject({ machine: 'this', root: '/srv/new', name: 'new' })
    expect(ids()).toEqual(['this/b', 'this/a', id])
    // The same folder again is the same workspace.
    expect(await list.addFolder('this', '/srv/new')).toBe(id)
    expect(ids()).toHaveLength(3)
  })

  it('keeps the sidebar order across loads', async () => {
    const machine = computer()
    const { list, store } = await connected(machine)
    await list.reorder(['this/b', 'this/a'])
    expect((await client(machine, store)).ids()).toEqual(['this/b', 'this/a'])
  })

  it('hiding affects only this device, a rename or a removal every client', async () => {
    const machine = computer()
    const here = await connected(machine)
    const phone = await connected(machine)
    await here.list.open('this/a')
    await phone.list.open('this/b')
    await vi.waitFor(() => expect(machine.opened).toEqual(['a', 'b']))

    await here.list.hide('this/a')
    expect(here.ids()).toEqual(['this/b'])
    expect(here.list.getSnapshot()).toMatchObject({ open: [] })
    expect(here.list.getSnapshot().recent.map((entry) => entry.id)).toEqual(['this/b', 'this/a'])
    await vi.waitFor(() => expect(machine.left).toEqual(['a']))
    expect(phone.ids()).toEqual(['this/a', 'this/b'])
    expect((await client(machine, here.store)).ids()).toEqual(['this/b'])

    await here.list.rename('this/b', 'Beta')
    await vi.waitFor(() => expect(phone.list.get('this/b')?.name).toBe('Beta'))
    await here.list.remove('this/b')
    await vi.waitFor(() => expect(phone.ids()).toEqual(['this/a']))
    // Nothing is left open of a removed workspace.
    expect(phone.list.getSnapshot().open).toEqual([])
    expect(here.ids()).toEqual([])
  })

  it('opening or adding a hidden workspace shows it again', async () => {
    const machine = computer()
    const { list, ids } = await connected(machine)
    await list.hide('this/a')
    await list.show('this/a')
    expect(ids()).toEqual(['this/a', 'this/b'])
    expect(list.getSnapshot().open).toEqual([])
    await list.hide('this/a')
    await list.open('this/a')
    expect(ids()).toContain('this/a')
    await list.hide('this/a')
    expect(await list.addFolder('this', '/home/me/alpha')).toBe('this/a')
    expect(ids()).toContain('this/a')
  })

  it('leaves a workspace another window hid', async () => {
    const machine = computer()
    const { list, store, ids } = await connected(machine)
    await list.open('this/a')
    store.change(MACHINES_DOCUMENT, { ...await store.get(MACHINES_DOCUMENT) as MachinesFile, hidden: ['this/a'] })
    expect(ids()).toEqual(['this/b'])
    expect(list.getSnapshot().open).toEqual([])
  })

  it('stops a workspace for everyone, open here or not', async () => {
    const machine = computer()
    machine.list = machine.list.map((w) => ({ ...w, open: true, work: [{ kind: 'commands', label: 'npm' }] }))
    const { list } = await connected(machine)
    expect(await list.work('this/a')).toEqual([{ kind: 'commands', label: 'npm' }])
    await list.stop('this/a')
    expect(list.get('this/a')).toMatchObject({ open: false, work: [] })
    expect(list.get('this/b')?.open).toBe(true)
  })

  it('dials a machine it runs commands on only when something of it is wanted', async () => {
    const machine = computer()
    const server = new FakeMachine()
    server.list = [fakeEntry('a', '/srv/app')]
    server.workspaces.set('a', fakeWorkspace('/srv/app'))
    const dialCommand = vi.fn(() => server.dial())
    const { list, store } = await connected(machine, undefined, { dialCommand })
    expect(await list.addMachine(box)).toBe(BOX)
    expect(await list.addMachine(box)).toBe(BOX)
    expect(dialCommand).not.toHaveBeenCalled()
    expect(list.machine(BOX)).toMatchObject({ name: 'u@box', state: null })
    // Something of it: its folders, for a picker.
    list.connect(BOX)
    await vi.waitFor(() => expect(list.get(`${BOX}/a`)).toMatchObject({ root: '/srv/app' }))
    expect(dialCommand).toHaveBeenCalledWith(box)

    const next = await connected(machine, store, { dialCommand })
    // The same folder id on two machines is two workspaces.
    expect(next.ids()).toEqual(['this/a', 'this/b', `${BOX}/a`])
    expect(dialCommand).toHaveBeenCalledOnce()
    const connection = await next.list.open(`${BOX}/a`)
    await expect(connection.runtime.workspace.info()).resolves.toMatchObject({ root: '/srv/app' })
    expect(dialCommand).toHaveBeenCalledTimes(2)
  })

  it('a paired machine is dialed next where it last said it is, once for all its workspaces', async () => {
    const moved = [{ kind: 'lan' as const, address: '10.0.0.9', port: 4000 }]
    const server = new FakeMachine({ info: { machineId: 'M2', machineName: 'studio', endpoints: moved } })
    server.list = [fakeEntry('a', '/srv/a'), fakeEntry('b', '/srv/b')]
    for (const { id, root } of server.list) server.workspaces.set(id, fakeWorkspace(root))
    const dialed: NetworkTarget[] = []
    const dialNetwork = (target: NetworkTarget) => { dialed.push(target); return server.dial('message') }
    const { list, store } = await connected(computer(), undefined, { dialNetwork })
    const key = await list.addPaired(studio)
    await vi.waitFor(() => expect(list.machine(key)).toMatchObject({ name: 'studio', live: true }))
    await list.open(`${key}/a`)
    await list.open(`${key}/b`)
    expect(dialed).toEqual([studio])
    server.dropAll()
    await vi.waitFor(() => expect(dialed).toEqual([studio, { ...studio, endpoints: moved }]))
    // And after a restart of the app, which dials it at start.
    await connected(computer(), store, { dialNetwork })
    await vi.waitFor(() => expect(dialed).toHaveLength(3))
    expect(dialed[2]).toEqual({ ...studio, endpoints: moved })
  })

  it('pairing again with a machine that refused this device connects anew', async () => {
    let paired = false
    const server = new FakeMachine({ refuse: () => (paired ? null : new RpcError('rejected', 'This device is not paired', { unpaired: true })) })
    server.list = [fakeEntry('a', '/srv/a')]
    const { list } = await connected(computer(), undefined, { dialNetwork: () => server.dial('message') })
    const key = await list.addPaired(studio)
    await vi.waitFor(() => expect(list.machine(key)?.state).toMatchObject({ kind: 'refused', unpaired: true }))
    paired = true
    expect(await list.addPaired(studio)).toBe(key)
    await vi.waitFor(() => expect(list.get(`${key}/a`)).toBeDefined())
    expect(list.getSnapshot().machines).toHaveLength(2)
  })

  it('pairing again with a connected machine keeps its connection and what is open on it', async () => {
    const server = new FakeMachine({ info: { machineId: 'M2' } })
    server.list = [fakeEntry('a', '/srv/a')]
    server.workspaces.set('a', fakeWorkspace('/srv/a'))
    const { list, store } = await connected(computer(), undefined, { dialNetwork: () => server.dial('message') })
    const key = await list.addPaired(studio)
    await vi.waitFor(() => expect(list.machine(key)?.live).toBe(true))
    await list.open(`${key}/a`)
    const moved = [{ kind: 'lan' as const, address: '10.0.0.9', port: 4000 }]
    await list.addPaired({ ...studio, endpoints: moved })
    expect(list.getSnapshot().open).toEqual([`${key}/a`])
    expect(server.dials).toBe(1)
    expect((await store.get(MACHINES_DOCUMENT) as MachinesFile).machines[1].target).toMatchObject({ endpoints: moved })
  })

  it('renames and removes only while the machine is connected, and keeps an open workspace whose removal failed', async () => {
    const machine = computer()
    const { list } = await connected(machine)
    await list.open('this/a')
    machine.list = machine.list.map((w) => ({ ...w, open: true }))
    const failing = vi.spyOn(machine, 'close').mockImplementationOnce(() => { throw new RpcError('rejected', 'busy') })
    await expect(list.remove('this/a')).rejects.toThrow('busy')
    expect(failing).toHaveBeenCalledOnce()
    expect(list.getSnapshot().open).toEqual(['this/a'])

    machine.down = true
    machine.dropAll()
    await vi.waitFor(() => expect(list.machine('this')?.live).toBe(false))
    await expect(list.rename('this/a', 'x')).rejects.toThrow('The computer is not connected.')
    await expect(list.remove('this/a')).rejects.toThrow('The computer is not connected.')
    expect(list.getSnapshot().open).toEqual(['this/a'])
  })

  it('forgetting a machine leaves it and drops its key and what was kept about it', async () => {
    const server = new FakeMachine()
    server.list = [fakeEntry('a', '/srv/a'), fakeEntry('b', '/srv/b')]
    const { list, store, connections, ids } = await connected(computer(), undefined, { dialNetwork: () => server.dial('message') })
    const key = await list.addPaired(studio)
    await vi.waitFor(() => expect(list.machine(key)?.live).toBe(true))
    await list.reorder([`${key}/a`, 'this/a'])
    await list.hide(`${key}/b`)
    await list.forgetMachine(key)
    expect(ids()).toEqual(['this/a', 'this/b'])
    expect(connections.machine(key)).toBeUndefined()
    const file = await store.get(MACHINES_DOCUMENT) as MachinesFile
    expect(file.machines.map((m) => m.target.kind)).toEqual(['this'])
    expect(file).toMatchObject({ order: ['this/a'], hidden: [] })
  })

  it('a machine paired in another window is connected here, one forgotten there is left', async () => {
    const server = new FakeMachine()
    const { list, store, connections } = await connected(computer(), undefined, { dialNetwork: () => server.dial('message') })
    const file = await store.get(MACHINES_DOCUMENT) as MachinesFile
    store.change(MACHINES_DOCUMENT, { ...file, machines: [...file.machines, { target: { kind: 'paired', ...studio }, workspaces: [] }] })
    await vi.waitFor(() => expect(list.machine('paired:M2')?.state?.kind).toBe('connected'))
    store.change(MACHINES_DOCUMENT, file)
    expect(connections.machine('paired:M2')).toBeUndefined()
  })

  it('ignores malformed parts of a hand-edited file', async () => {
    const store = createMemoryDeviceStore({
      [MACHINES_DOCUMENT]: {
        machines: [
          'junk',
          { target: { kind: 'ssh', target: { destination: '-oProxyCommand=x' } } },
          { target: { kind: 'paired', machineId: 'NOKEY' } },
          { target: { kind: 'paired', ...studio, endpoints: [{ kind: 'lan', address: 'h' }, { kind: 'connect' }] }, workspaces: [{ id: 'x', root: '/x' }, { name: 'no root' }] },
        ],
        order: ['paired:M2/x', 7],
      },
    })
    const { list, ids } = await client(computer(), store)
    expect(list.getSnapshot().machines.map((m) => [m.key, m.name])).toEqual([['this', 'This computer'], ['paired:M2', 'Remote computer']])
    expect(ids()).toEqual(['paired:M2/x'])
    list.connect('paired:M2')
    expect(list.get('paired:M2/x')).toMatchObject({ root: '/x', open: false })
  })
})
