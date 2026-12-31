// Test support: a client app whose machines and workspaces are what the test
// says, with every change to them recorded.

import { vi } from 'vitest'
import type { ConnectionState, MachineConnection, WorkspaceConnection } from '@client/connections'
import { noRuntimeUpdates } from '@client/connections/testing'
import { machineOf, THIS_MACHINE, type ClientMachine, type MachineList, type MachineListSnapshot, type WorkspaceEntry } from '@client/machines'
import { setMachineResolver, setWorkspaceResolver } from '@kernel/rpc/client'
import { machineSettingsTable } from '@panels/settings'
import { installClientApp, type ClientApp } from '../shells/desktop/ui/app/app'

export const thisComputer: ClientMachine = { key: THIS_MACHINE, kind: 'this', name: 'This computer', state: { kind: 'connected' }, live: true }

export const pairedComputer = (id: string, name: string, state: ConnectionState = { kind: 'connected' }): ClientMachine =>
  ({ key: `paired:${id}`, kind: 'paired', name, state, live: state.kind === 'connected' })

export const workspaceEntry = (id: string, patch: Partial<WorkspaceEntry> = {}): WorkspaceEntry => {
  const name = patch.name ?? id.slice(id.lastIndexOf('/') + 1)
  return { id, machine: machineOf(id), root: `/p/${name}`, name, lastOpenedAt: 1, open: false, work: [], devices: [], ...patch }
}

export interface FakeAppOptions {
  machines?: ClientMachine[]
  entries?: WorkspaceEntry[]
  /** Ids of the workspaces open in this client. */
  open?: string[]
  /** Capabilities of a machine, by its key. */
  api?: Record<string, object>
  /** Capabilities of a workspace, by its id. Without any, no workspace has a
   *  runtime to ask. */
  runtime?: Record<string, object>
  app?: Partial<ClientApp>
  /** The devices connected to a machine, by its key. */
  clients?: Record<string, { name: string; publicKey: string }[]>
}

const clientsStream = (devices: { name: string; publicKey: string }[]) => ({
  onEvent: (listener: (event: unknown) => void) => {
    listener(devices.map((device, index) => ({ clientId: `c${index}`, device, features: [] })))
    return () => {}
  },
  cancel: () => {},
  done: new Promise(() => {}),
})

/** A machine whose settings are the defaults. */
const defaultSettings = {
  set: async () => {},
  subscribe: () => ({
    onEvent: (listener: (event: unknown) => void) => {
      listener({ kind: 'snapshot', rev: 0, snapshot: { ...machineSettingsTable.defaults } })
      return () => {}
    },
    cancel: () => {},
    done: new Promise(() => {}),
  }),
}

export function installFakeApp(options: FakeAppOptions = {}) {
  const entries = options.entries ?? []
  let snapshot: MachineListSnapshot = {
    machines: options.machines ?? [thisComputer],
    entries,
    recent: entries,
    open: options.open ?? [],
  }
  const listeners = new Set<() => void>()
  const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } }
  const set = (patch: Partial<MachineListSnapshot>) => {
    snapshot = { ...snapshot, ...patch }
    for (const l of [...listeners]) l()
  }
  const without = (list: readonly WorkspaceEntry[], id: string) => list.filter((entry) => entry.id !== id)

  const machineConnections = new Map<string, MachineConnection>()
  const machine = (key: string): MachineConnection | undefined => {
    const stateOf = () => snapshot.machines.find((m) => m.key === key)?.state ?? null
    if (!stateOf()) return undefined
    let connection = machineConnections.get(key)
    if (!connection) {
      connection = {
        key,
        get state() { return stateOf() },
        getState: stateOf,
        subscribe,
        startsRuntime: !key.startsWith('paired:'),
        reachesClientNetwork: key === THIS_MACHINE,
        retryNow: vi.fn(),
        wake: vi.fn(),
        api: { settings: defaultSettings, runtime: { clients: () => clientsStream(options.clients?.[key] ?? []) }, workspaces: { whenLeft: async () => ({ stops: false, otherDevices: [], work: [] }) }, ...options.api?.[key] },
      } as unknown as MachineConnection
      machineConnections.set(key, connection)
    }
    return connection
  }
  const workspaceConnections = new Map<string, WorkspaceConnection>()
  const get = (id: string): WorkspaceConnection | undefined => {
    if (!snapshot.open.includes(id)) return undefined
    let connection = workspaceConnections.get(id)
    if (!connection) {
      const its = machine(machineOf(id))!
      connection = {
        workspaceId: id,
        machine: its,
        get state() { return its.state },
        getState: its.getState,
        subscribe,
        startsRuntime: its.startsRuntime,
        retryNow: vi.fn(),
        runtime: options.runtime?.[id] ?? {},
      } as unknown as WorkspaceConnection
      workspaceConnections.set(id, connection)
    }
    return connection
  }

  const machines = {
    getSnapshot: () => snapshot,
    subscribe,
    get: (id: string) => snapshot.recent.find((entry) => entry.id === id),
    machine: (key: string) => snapshot.machines.find((m) => m.key === key),
    connect: vi.fn((key: string) => {
      if (!machine(key)) set({ machines: snapshot.machines.map((m) => (m.key === key ? { ...m, state: { kind: 'connecting' } } : m)) })
      return machine(key)!
    }),
    addMachine: vi.fn(async (_machine: unknown) => 'ssh:new'),
    addPaired: vi.fn(async (paired: { machineId: string }) => `paired:${paired.machineId}`),
    forgetMachine: vi.fn(async (key: string) => { set({ machines: snapshot.machines.filter((m) => m.key !== key) }) }),
    addFolder: vi.fn(async (key: string, root: string) => {
      const entry = workspaceEntry(`${key}/${root.split('/').pop()!}`, { root })
      set({ entries: [...without(snapshot.entries, entry.id), entry], recent: [...without(snapshot.recent, entry.id), entry] })
      return entry.id
    }),
    open: vi.fn(async (id: string) => { if (!snapshot.open.includes(id)) set({ open: [...snapshot.open, id] }) }),
    rename: vi.fn(async () => {}),
    work: vi.fn(async (id: string) => snapshot.recent.find((entry) => entry.id === id)?.work ?? []),
    stop: vi.fn(async (_id: string) => {}),
    remove: vi.fn(async (id: string) => { set({ entries: without(snapshot.entries, id), recent: without(snapshot.recent, id), open: snapshot.open.filter((o) => o !== id) }) }),
    reorder: vi.fn(async (_ids: string[]) => {}),
  }
  const connections = {
    get,
    machine,
    subscribe,
    getSnapshot: () => snapshot.open.map((id) => get(id)!),
    getMachines: () => snapshot.machines.map((m) => machine(m.key)).filter((m) => m !== undefined),
    close: vi.fn((id: string) => { set({ open: snapshot.open.filter((o) => o !== id) }) }),
  }
  setMachineResolver((key) => machine(key)?.api ?? null)
  setWorkspaceResolver(options.runtime ? (id) => get(id)?.runtime ?? null : null)
  installClientApp({
    machines: machines as unknown as MachineList,
    connections: connections as unknown as ClientApp['connections'],
    runtimeUpdates: noRuntimeUpdates,
    version: '2.1.0',
    ...options.app,
  })
  return { machines, connections, set }
}
