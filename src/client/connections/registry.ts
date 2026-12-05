// The open workspace connections of this client. It fills the kernel/rpc
// runtime slot, so `runtimeFor(workspaceId)` works for everything above.

import { notifyRuntimesChanged } from '@kernel/rpc/client'
import type { AnyCapability } from '@kernel/rpc/contract'
import { WorkspaceConnection, type Backoff } from './connection'
import type { ClientIdentity } from './identity'
import type { ConnectionTarget, ShellTransports } from './transports'

export interface WorkspaceConnectionsOptions {
  identity: ClientIdentity
  transports: ShellTransports
  /** The capabilities of each runtime proxy (`RUNTIME_CAPABILITIES`). */
  capabilities: readonly AnyCapability[]
  version: string
  backoff?: Partial<Backoff>
  now?: () => number
  /** How long a released panel session stays open (`SESSION_LINGER_MS`). */
  sessionLingerMs?: number
}

export class WorkspaceConnections {
  private readonly byId = new Map<string, WorkspaceConnection>()
  private readonly pendingObservations = new Map<string, WorkspaceConnection>()
  private readonly listeners = new Set<() => void>()
  private snapshot: readonly WorkspaceConnection[] = []
  constructor(private readonly opts: WorkspaceConnectionsOptions) {}

  /** Opens (and starts) the workspace's connection, or returns the open one. */
  open(workspaceId: string, target: ConnectionTarget): WorkspaceConnection {
    const existing = this.byId.get(workspaceId)
    if (existing) {
      existing.activate()
      return existing
    }
    this.close(workspaceId)
    const connection = new WorkspaceConnection({ ...this.opts, workspaceId, target })
    this.byId.set(workspaceId, connection)
    this.changed()
    connection.start()
    return connection
  }

  /** Publishes an observation only after the existing runtime answers and
   *  the caller accepts it. An explicit open can supersede it at any point. */
  async observe(
    workspaceId: string,
    target: ConnectionTarget,
    accept: (connection: WorkspaceConnection) => Promise<boolean>,
  ): Promise<void> {
    if (target.kind !== 'local' || !this.opts.transports.attachLocal || this.byId.has(workspaceId) || this.pendingObservations.has(workspaceId)) return
    const connection = new WorkspaceConnection({ ...this.opts, workspaceId, target, observeOnly: true })
    this.pendingObservations.set(workspaceId, connection)
    const accepted = await new Promise<boolean>((resolve) => {
      let checking = false
      const finish = (result: boolean) => { off(); resolve(result) }
      const off = connection.subscribe(() => {
        if (connection.state.kind === 'connecting') return
        if (connection.state.kind !== 'connected') { finish(false); return }
        if (checking) return
        checking = true
        void accept(connection).then(finish, () => finish(false))
      })
      connection.start()
    })
    if (this.pendingObservations.get(workspaceId) === connection) {
      this.pendingObservations.delete(workspaceId)
      if (accepted && connection.state.kind === 'connected') {
        this.byId.set(workspaceId, connection)
        this.changed()
        return
      }
    }
    connection.close()
  }

  /** Runs `run` over a short-lived connection to the running runtime at
   *  `target`, one this client does not show (another workspace on the same
   *  machine: one to stop, or to ask what it runs). It never starts a local
   *  runtime; a machine's is reached through its bridge. Fails when the
   *  runtime does not answer within `timeoutMs`. */
  async reach<T>(target: ConnectionTarget, run: (connection: WorkspaceConnection) => Promise<T>, timeoutMs = 10_000): Promise<T> {
    if (target.kind === 'network') throw new Error('Only a runtime on a machine this client runs on can be reached this way')
    const connection = new WorkspaceConnection({ ...this.opts, workspaceId: `reach:${target.root}`, target, observeOnly: true })
    try {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => { off(); reject(new Error('The workspace did not answer')) }, timeoutMs)
        const off = connection.subscribe(() => {
          const { state } = connection
          if (state.kind === 'connecting') return
          clearTimeout(timer)
          off()
          if (state.kind === 'connected') resolve()
          else reject(new Error(state.kind === 'refused' ? state.message : state.kind === 'offline' && state.error ? state.error : 'The workspace is not running'))
        })
        connection.start()
      })
      return await run(connection)
    } finally {
      connection.close()
    }
  }

  /** Closes the workspace's connection, telling its runtime first that this
   *  device leaves on purpose (`WorkspaceConnection.leave`). */
  async leave(workspaceId: string): Promise<void> {
    const pending = this.pendingObservations.get(workspaceId)
    if (pending) {
      this.pendingObservations.delete(workspaceId)
      pending.close()
    }
    const connection = this.byId.get(workspaceId)
    if (!connection) return
    this.byId.delete(workspaceId)
    this.changed()
    await connection.leave()
  }

  /** Leaves every workspace (quitting). */
  async leaveAll(): Promise<void> {
    await Promise.all([...new Set([...this.byId.keys(), ...this.pendingObservations.keys()])].map((id) => this.leave(id)))
  }

  get(workspaceId: string): WorkspaceConnection | undefined {
    return this.byId.get(workspaceId)
  }

  close(workspaceId: string): void {
    const pending = this.pendingObservations.get(workspaceId)
    if (pending) {
      this.pendingObservations.delete(workspaceId)
      pending.close()
    }
    const connection = this.byId.get(workspaceId)
    if (!connection) return
    this.byId.delete(workspaceId)
    this.changed()
    connection.close()
  }

  getSnapshot = (): readonly WorkspaceConnection[] => this.snapshot

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  /** `checkAlive` on every connection (after sleep, or when the network
   *  changed). */
  checkAll(): void {
    for (const connection of this.byId.values()) void connection.checkAlive()
  }

  dispose(): void {
    for (const id of this.pendingObservations.keys()) this.close(id)
    for (const id of [...this.byId.keys()]) this.close(id)
    this.listeners.clear()
  }

  private changed(): void {
    this.snapshot = [...this.byId.values()]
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
