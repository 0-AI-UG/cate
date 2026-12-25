// The machines this device knows and the workspaces on them. A machine says
// which workspaces it has, their names and what runs in them (its
// `workspaces.watch`); this device keeps how to reach it, the last list to
// show while it is offline, and how its own sidebar is arranged.

import type { DeviceInfo } from '@kernel/rpc/contract'
import type { DeviceStore } from '@kernel/state/contract'
import type { Connections, ConnectionState, MachineConnection, MachineTarget, WorkspaceConnection } from '@client/connections'
import { machineLabel, type Machine, type RuntimeStatus } from '@runtime/daemon/contract'
import type { NetworkTarget } from '@runtime/transports/contract'
import type { RunningWork, WorkspaceEntry as MachineWorkspace } from '@runtime/workspaces/contract'
import { THIS_MACHINE, idOnMachine, keyOf, machineOf, workspaceIdOn } from './address'
import { MACHINES_DOCUMENT, readMachinesFile, type MachinesFile, type StoredMachine } from './machinesFile'

export interface ClientMachine {
  key: string
  kind: MachineTarget['kind']
  /** As lists name it: this computer, else its label or the name it reported. */
  name: string
  /** Null while this client is not connected to it and does not try. */
  state: ConnectionState | null
  /** Its workspaces are what it says now, not what it said last. */
  live: boolean
}

export interface WorkspaceEntry {
  /** Its id on this client. */
  id: string
  /** The key of its machine. */
  machine: string
  /** Canonical folder on its machine. */
  root: string
  name: string
  /** Epoch ms; 0 when it was never open. */
  lastOpenedAt: number
  /** Open on its machine, here or anywhere. False while that is not known. */
  open: boolean
  work: readonly RunningWork[]
  devices: readonly DeviceInfo[]
}

export interface MachineListSnapshot {
  machines: readonly ClientMachine[]
  /** The workspaces this device shows, in sidebar order. */
  entries: readonly WorkspaceEntry[]
  /** Every workspace, the hidden ones too, last opened first. */
  recent: readonly WorkspaceEntry[]
  /** Ids of the workspaces open in this client. */
  open: readonly string[]
}

export interface MachineListOptions {
  store: DeviceStore
  connections: Connections
  /** This device runs Cate itself. */
  runsHere: boolean
}

export class MachineList {
  private readonly store: DeviceStore
  private readonly connections: Connections
  private file: MachinesFile = readMachinesFile(undefined)
  /** What each connected machine says. */
  private readonly live = new Map<string, readonly MachineWorkspace[]>()
  private snapshot: MachineListSnapshot = { machines: [], entries: [], recent: [], open: [] }
  private started = false
  private readonly listeners = new Set<() => void>()
  private readonly stops: (() => void)[] = []

  constructor(private readonly opts: MachineListOptions) {
    this.store = opts.store
    this.connections = opts.connections
    this.stops.push(opts.connections.subscribe(() => this.refresh()))
  }

  /** Reads the file and follows changes made to it elsewhere (another window,
   *  a hand edit). */
  async load(): Promise<void> {
    this.read(await this.store.get(MACHINES_DOCUMENT))
    this.stops.push(this.store.subscribe(MACHINES_DOCUMENT, (value) => {
      this.read(value)
      for (const { key } of this.connections.getMachines()) if (!this.stored(key)) void this.connections.leave(key)
      this.closeUnlisted()
      if (this.started) this.start()
    }))
  }

  /** Connects to this computer and to the paired machines. A machine this
   *  device runs commands on may ask for a password: it is dialed when
   *  something of it is wanted. */
  start(): void {
    this.started = true
    for (const { target } of this.file.machines) {
      if ((target.kind === 'this' || target.kind === 'paired') && !this.connections.machine(keyOf(target))) this.connect(keyOf(target))
    }
  }

  getSnapshot = (): MachineListSnapshot => this.snapshot

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  /** A workspace of any machine, hidden or not. */
  get(id: string): WorkspaceEntry | undefined {
    return this.snapshot.recent.find((entry) => entry.id === id)
  }

  machine(key: string): ClientMachine | undefined {
    return this.snapshot.machines.find((machine) => machine.key === key)
  }

  // ---- Machines ---------------------------------------------------------------

  /** The connection to a machine, dialed at once when there is none or it is
   *  down. */
  connect(key: string): MachineConnection {
    const existing = this.connections.machine(key)
    if (existing) {
      existing.wake()
      return existing
    }
    const stored = this.stored(key)
    if (!stored) throw new Error(`Unknown machine ${key}`)
    const machine = this.connections.connect(key, stored.target)
    this.follow(machine)
    return machine
  }

  /** Adds a machine this device runs commands on. Returns its key. */
  async addMachine(machine: Machine): Promise<string> {
    const key = keyOf(machine)
    if (!this.stored(key)) await this.save({ machines: [...this.file.machines, { target: machine, workspaces: [] }] })
    return key
  }

  /** Adds the machine this device just paired with, and connects to it. */
  async addPaired(paired: NetworkTarget): Promise<string> {
    const target: MachineTarget = { kind: 'paired', ...paired }
    const key = keyOf(target)
    // Paired again: a connection refused before starts over; one that works
    // stays, with the workspaces open on it.
    if (this.connections.machine(key)?.state.kind !== 'connected') await this.connections.leave(key)
    const known = this.stored(key)
    await this.save({ machines: known
      ? this.file.machines.map((m) => (m === known ? { ...m, target } : m))
      : [...this.file.machines, { target, workspaces: [] }] })
    this.connect(key)
    return key
  }

  /** Leaves the machine and drops it with everything kept about it here. Its
   *  workspaces stay on it. */
  async forgetMachine(key: string): Promise<void> {
    const leaving = this.connections.leave(key)
    const elsewhere = (id: string) => machineOf(id) !== key
    await this.save({
      machines: this.file.machines.filter((m) => keyOf(m.target) !== key),
      order: this.file.order.filter(elsewhere),
      hidden: this.file.hidden.filter(elsewhere),
    })
    await leaving
  }

  // ---- Workspaces -------------------------------------------------------------

  /** Makes a folder of a machine a workspace there and shows it here. Returns
   *  its id. */
  async addFolder(machine: string, root: string): Promise<string> {
    // The machine sends the changed list before it answers.
    const { id } = await this.connect(machine).api.workspaces.add({ root })
    const added = workspaceIdOn(machine, id)
    await this.show(added)
    return added
  }

  /** Opens the workspace in this client. */
  async open(id: string): Promise<WorkspaceConnection> {
    const entry = this.get(id)
    if (!entry) throw new Error(`Unknown workspace ${id}`)
    const shown = this.show(id)
    const connection = this.connections.open(id, this.connect(entry.machine), idOnMachine(id))
    await shown
    return connection
  }

  /** Shows a hidden workspace again without opening it. */
  async show(id: string): Promise<void> {
    if (this.file.hidden.includes(id)) await this.save({ hidden: this.file.hidden.filter((hidden) => hidden !== id) })
  }

  /** Leaves the workspace and takes it out of this device's sidebar. Its
   *  machine keeps it, and closes it unless something holds it. */
  async hide(id: string): Promise<void> {
    this.connections.close(id)
    await this.save({ hidden: [...new Set([...this.file.hidden, id])], order: this.file.order.filter((other) => other !== id) })
  }

  /** Renames it for everyone. Like a removal, only while its machine is
   *  connected: neither waits to happen later. */
  async rename(id: string, name: string): Promise<void> {
    this.requireLive(id)
    await this.workspacesOf(id).rename({ id: idOnMachine(id), name })
  }

  /** What runs in it now. */
  async work(id: string): Promise<RunningWork[]> {
    return (await this.workspacesOf(id).whenLeft({ id: idOnMachine(id) })).work
  }

  /** Closes it on its machine for everyone; resolves once it is closed. */
  async stop(id: string): Promise<void> {
    await this.workspacesOf(id).close({ id: idOnMachine(id) })
  }

  /** Closes it for everyone and takes it off its machine's list. Its data
   *  stays on that machine's disk. */
  async remove(id: string): Promise<void> {
    this.requireLive(id)
    await this.workspacesOf(id).remove({ id: idOnMachine(id), stop: true })
    this.connections.close(id)
  }

  /** Sets the sidebar order. */
  async reorder(ids: readonly string[]): Promise<void> {
    await this.save({ order: [...new Set(ids)] })
  }

  dispose(): void {
    for (const stop of this.stops.splice(0)) stop()
    this.listeners.clear()
  }

  // ---- Internals --------------------------------------------------------------

  private stored(key: string): StoredMachine | undefined {
    return this.file.machines.find((m) => keyOf(m.target) === key)
  }

  private requireLive(id: string): void {
    if (!this.live.has(machineOf(id))) throw new Error('The computer is not connected.')
  }

  private workspacesOf(id: string) {
    return this.connect(machineOf(id)).api.workspaces
  }

  private follow(machine: MachineConnection): void {
    let watching = false
    const watch = () => {
      if (watching) return
      watching = true
      const list = machine.api.workspaces.watch(undefined, { resume: true })
      list.onEvent((workspaces) => this.received(machine.key, workspaces))
      const ended = () => { watching = false }
      list.done.then(ended, ended)
    }
    watch()
    machine.rpc.onReady(() => {
      // A runtime of another version or a refusal ended the stream.
      watch()
      machine.api.runtime.info().then((info) => this.learned(machine, info), () => {})
    })
    machine.subscribe(() => {
      if (machine.state.kind !== 'connected') this.live.delete(machine.key)
      this.refresh()
    })
  }

  private received(key: string, workspaces: readonly MachineWorkspace[]): void {
    this.live.set(key, workspaces)
    const listed = new Set(workspaces.map((w) => workspaceIdOn(key, w.id)))
    const stays = (id: string) => machineOf(id) !== key || listed.has(id)
    this.update(key, { workspaces: workspaces.map(({ id, root, name, lastOpenedAt }) => ({ id, root, name, lastOpenedAt })) }, {
      order: this.file.order.filter(stays),
      hidden: this.file.hidden.filter(stays),
    })
    this.closeUnlisted()
  }

  /** A paired machine's addresses change with its network: the next dial and
   *  the next launch use where it is now. */
  private learned(machine: MachineConnection, info: RuntimeStatus): void {
    const target: MachineTarget = machine.target.kind === 'paired' && info.endpoints.length > 0
      ? { ...machine.target, endpoints: info.endpoints }
      : machine.target
    machine.retarget(target)
    this.update(machine.key, { target, name: info.machineName })
  }

  /** Writes what changed; a machine says the same on every connect. */
  private update(key: string, change: Partial<StoredMachine>, rest: Partial<MachinesFile> = {}): void {
    const machines = this.file.machines.map((m) => (keyOf(m.target) === key ? { ...m, ...change } : m))
    if (JSON.stringify({ ...this.file, machines, ...rest }) === JSON.stringify(this.file)) this.refresh()
    else void this.save({ machines, ...rest })
  }

  /** Closes what this client has open but no longer shows: removed on its
   *  machine, or hidden in another window. */
  private closeUnlisted(): void {
    const listed = new Set(this.snapshot.entries.map((entry) => entry.id))
    for (const id of this.snapshot.open) if (!listed.has(id)) this.connections.close(id)
  }

  private read(value: unknown): void {
    this.file = readMachinesFile(value)
    if (this.opts.runsHere && !this.stored(THIS_MACHINE)) this.file.machines.unshift({ target: { kind: 'this' }, workspaces: [] })
    this.refresh()
  }

  private async save(change: Partial<MachinesFile>): Promise<void> {
    this.file = { ...this.file, ...change }
    this.refresh()
    await this.store.set(MACHINES_DOCUMENT, this.file)
  }

  private refresh(): void {
    const machines: ClientMachine[] = []
    const all: WorkspaceEntry[] = []
    for (const stored of this.file.machines) {
      const machine = keyOf(stored.target)
      const live = this.live.get(machine)
      machines.push({ key: machine, kind: stored.target.kind, name: nameOf(stored), state: this.connections.machine(machine)?.state ?? null, live: !!live })
      const workspaces = live ?? stored.workspaces.map((w) => ({ ...w, open: false, work: [], devices: [] }))
      all.push(...workspaces.map((w) => ({ ...w, id: workspaceIdOn(machine, w.id), machine })))
    }
    const hidden = new Set(this.file.hidden)
    const rank = new Map(this.file.order.map((id, i) => [id, i]))
    const place = (entry: WorkspaceEntry) => rank.get(entry.id) ?? Infinity
    this.snapshot = {
      machines,
      entries: all.filter((entry) => !hidden.has(entry.id)).sort((a, b) => (place(a) === place(b) ? 0 : place(a) - place(b))),
      recent: [...all].sort((a, b) => b.lastOpenedAt - a.lastOpenedAt),
      open: this.connections.getSnapshot().map((connection) => connection.workspaceId),
    }
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}

function nameOf({ target, name }: StoredMachine): string {
  if (target.kind === 'this') return 'This computer'
  return target.kind === 'paired' ? name ?? 'Remote computer' : machineLabel(target)
}

/** Where a workspace is, to show next to its name: its folder, with the
 *  machine when it is on another one. */
export function workspaceLocation(entry: WorkspaceEntry, machine: ClientMachine | undefined): string {
  return !machine || machine.kind === 'this' ? entry.root : `${machine.name}:${entry.root}`
}

/** Workspaces that run although this device does not show them, so a person
 *  can see what still runs and stop it. */
export function backgroundWorkspaces({ entries, recent }: MachineListSnapshot): WorkspaceEntry[] {
  return recent.filter((entry) => entry.open && !entries.includes(entry))
}

export interface MachineGroup {
  machine: ClientMachine
  /** In sidebar order. */
  entries: WorkspaceEntry[]
}

/** Every machine with its shown workspaces, this computer first. */
export function groupByMachine({ machines, entries }: Pick<MachineListSnapshot, 'machines' | 'entries'>): MachineGroup[] {
  return machines.map((machine) => ({ machine, entries: entries.filter((entry) => entry.machine === machine.key) }))
}
