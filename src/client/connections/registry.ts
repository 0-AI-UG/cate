// The machines this client is connected to and the workspaces open on them.
// The client core fills the kernel/rpc slot from it, so `runtimeFor` and
// `machineFor` work for everything above.

import { notifyRuntimesChanged } from '@kernel/rpc/client'
import type { AnyCapability } from '@kernel/rpc/contract'
import { WorkspaceConnection } from './connection'
import type { ClientIdentity } from './identity'
import { MachineConnection, type Backoff } from './machineConnection'
import type { MachineTarget, ShellTransports } from './transports'

export interface ConnectionsOptions {
  identity: ClientIdentity
  transports: ShellTransports
  /** `MACHINE_CAPABILITIES` and `WORKSPACE_CAPABILITIES`. */
  capabilities: { machine: readonly AnyCapability[]; workspace: readonly AnyCapability[] }
  version: string
  backoff?: Partial<Backoff>
  now?: () => number
  /** How long a released panel session stays open (`SESSION_LINGER_MS`). */
  sessionLingerMs?: number
}

export class Connections {
  private readonly machines = new Map<string, MachineConnection>()
  private readonly workspaces = new Map<string, WorkspaceConnection>()
  private readonly listeners = new Set<() => void>()
  private snapshot: readonly WorkspaceConnection[] = []
  private machineSnapshot: readonly MachineConnection[] = []

  constructor(private readonly opts: ConnectionsOptions) {}

  /** Dials the machine, or returns the connection there is. */
  connect(machineKey: string, target: MachineTarget): MachineConnection {
    const existing = this.machines.get(machineKey)
    if (existing) return existing
    const machine = new MachineConnection({ ...this.opts, capabilities: this.opts.capabilities.machine, key: machineKey, target })
    this.machines.set(machineKey, machine)
    // What ended while it was refused or incompatible starts again.
    machine.rpc.onReady(() => notifyRuntimesChanged())
    this.changed()
    return machine
  }

  /** Opens a workspace of `machine`, or returns the open one. `workspaceId`
   *  is its address on this client, `idOnMachine` its id there. */
  open(workspaceId: string, machine: MachineConnection, idOnMachine: string): WorkspaceConnection {
    const existing = this.workspaces.get(workspaceId)
    if (existing) return existing
    const connection = new WorkspaceConnection({ ...this.opts, capabilities: this.opts.capabilities.workspace, workspaceId, machine, idOnMachine })
    this.workspaces.set(workspaceId, connection)
    this.changed()
    return connection
  }

  get(workspaceId: string): WorkspaceConnection | undefined {
    return this.workspaces.get(workspaceId)
  }

  machine(machineKey: string): MachineConnection | undefined {
    return this.machines.get(machineKey)
  }

  /** Leaves the workspace; its machine stays connected. */
  close(workspaceId: string): void {
    const connection = this.workspaces.get(workspaceId)
    if (!connection) return
    this.workspaces.delete(workspaceId)
    this.changed()
    connection.close()
  }

  /** Leaves the machine and every workspace open on it. */
  async leave(machineKey: string): Promise<void> {
    const machine = this.machines.get(machineKey)
    if (!machine) return
    for (const connection of this.snapshot) if (connection.machine === machine) this.close(connection.workspaceId)
    this.machines.delete(machineKey)
    this.changed()
    await machine.leave()
  }

  /** Leaves every machine (quitting). */
  async leaveAll(): Promise<void> {
    await Promise.all([...this.machines.keys()].map((key) => this.leave(key)))
  }

  /** The open workspaces. */
  getSnapshot = (): readonly WorkspaceConnection[] => this.snapshot

  getMachines = (): readonly MachineConnection[] => this.machineSnapshot

  /** Called when a workspace opened or closed, or a machine came or went. */
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  /** `checkAlive` on every machine (after sleep, or when the network
   *  changed). */
  checkAll(): void {
    for (const machine of this.machines.values()) void machine.checkAlive()
  }

  /** This client goes away; nobody left on purpose. */
  dispose(): void {
    const { machineSnapshot, snapshot } = this
    this.machines.clear()
    this.workspaces.clear()
    this.changed()
    this.listeners.clear()
    for (const machine of machineSnapshot) machine.drop()
    for (const connection of snapshot) connection.close()
  }

  private changed(): void {
    this.snapshot = [...this.workspaces.values()]
    this.machineSnapshot = [...this.machines.values()]
    notifyRuntimesChanged()
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}

/** Calls `onWake` when the machine seems to have slept: a timer that fires
 *  much later than asked. Returns the stop. */
export function watchForWake(onWake: () => void, opts: { intervalMs?: number; now?: () => number } = {}): () => void {
  const interval = opts.intervalMs ?? 10_000
  const now = opts.now ?? Date.now
  let last = now()
  const timer = setInterval(() => {
    const at = now()
    if (at - last > interval * 3) onWake()
    last = at
  }, interval)
  return () => clearInterval(timer)
}
