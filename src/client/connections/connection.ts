// One open workspace: a channel of its machine's connection, with the rpc
// client, the typed runtime proxy and the panel sessions in it. It opens the
// channel whenever the machine is connected, so calls and sessions resume
// after a drop; a workspace that is closed or refused leaves the others alone.

import type { AnyCapability, ClientFeature, FramePort, PortEnd, RuntimeProxy } from '@kernel/rpc/contract'
import { RpcError } from '@kernel/rpc/contract'
import { RpcClient, createRuntimeProxy } from '@kernel/rpc/client'
import { nestedRefusalOf } from '@runtime/workspaces/contract'
import type { ClientIdentity } from './identity'
import { clientHello, type MachineConnection } from './machineConnection'
import { SessionSubscriptions, type SessionHandle } from './session'
import type { ConnectionState } from './state'
import { cachedWorkspaceRoot, readWorkspaceRoot } from './workspaceRoot'

/** How often a workspace refused for overlapping an open one tries again: it
 *  opens by itself once that one has closed. */
export const OVERLAP_RETRY_MS = 20_000

/** When to open a channel again that ended without a reason. */
const REOPEN_MS = 1_000

/** The machine opens the workspace before it answers. */
const HELLO_TIMEOUT_MS = 60_000

export interface WorkspaceConnectionOptions {
  /** The workspace's address on this client. */
  workspaceId: string
  machine: MachineConnection
  /** Its id on the machine. */
  idOnMachine: string
  identity: ClientIdentity
  version: string
  /** `WORKSPACE_CAPABILITIES`. */
  capabilities: readonly AnyCapability[]
  /** How long a released panel session stays open; default `SESSION_LINGER_MS`. */
  sessionLingerMs?: number
}

export class WorkspaceConnection {
  readonly workspaceId: string
  readonly idOnMachine: string
  readonly machine: MachineConnection
  readonly identity: ClientIdentity
  readonly rpc: RpcClient
  /** Typed proxy over the workspace's capabilities. Calls queue while it is
   *  not connected. */
  readonly runtime: RuntimeProxy
  private readonly sessions: SessionSubscriptions
  private readonly listeners = new Set<() => void>()
  /** Its state while the machine is connected. */
  private own: ConnectionState = { kind: 'connecting' }
  private retryTimer: ReturnType<typeof setTimeout> | null = null
  private readonly stops: (() => void)[]

  constructor(opts: WorkspaceConnectionOptions) {
    this.workspaceId = opts.workspaceId
    this.idOnMachine = opts.idOnMachine
    this.machine = opts.machine
    this.identity = opts.identity
    this.rpc = new RpcClient({
      version: opts.version,
      identity: { client: clientHello(opts.identity) },
      nextOpCounter: opts.identity.nextCounter,
      helloTimeoutMs: HELLO_TIMEOUT_MS,
    })
    this.runtime = createRuntimeProxy(this.rpc, opts.capabilities)
    this.sessions = new SessionSubscriptions(this.runtime.session, opts.sessionLingerMs)
    this.rpc.onStateChange((state) => {
      if (state === 'ready') this.setOwn({ kind: 'connected', runtimeVersion: this.rpc.remote?.version })
    })
    this.rpc.onReady(() => {
      if (!this.workspaceRoot) void readWorkspaceRoot(this.runtime).then(() => this.notify(), () => {})
    })
    this.stops = [
      this.machine.hold(),
      this.machine.subscribe(() => {
        if (this.machine.state.kind !== 'connected') this.clearRetry()
        this.notify()
      }),
      this.machine.rpc.onReady(() => { if (this.own.kind !== 'stopped') this.openChannel() }),
    ]
    this.openChannel()
  }

  get clientId(): string { return this.identity.clientId }
  get workspaceRoot(): string { return cachedWorkspaceRoot(this.runtime) }
  get state(): ConnectionState {
    return this.own.kind === 'closed' || this.machine.state.kind === 'connected' ? this.own : this.machine.state
  }

  /** Trying again opens the workspace, even when nothing runs yet. */
  get startsRuntime(): boolean { return this.machine.startsRuntime || this.machine.state.kind === 'connected' }

  getState = (): ConnectionState => this.state

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  clientHas(feature: ClientFeature): boolean {
    return this.identity.features.has(feature)
  }

  /** Opens it again after it was stopped or refused, and skips the wait
   *  before the next try. */
  retryNow(): void {
    if (this.own.kind === 'closed') return
    if (this.machine.state.kind !== 'connected') {
      this.own = { kind: 'connecting' }
      this.machine.retryNow()
    } else if (this.rpc.state !== 'ready' && this.rpc.state !== 'connecting') {
      this.setOwn({ kind: 'connecting' })
      this.openChannel()
    }
  }

  /** The panel's session channel, shared by every subscriber of this
   *  connection. Survives reconnects (it restarts with a snapshot). */
  subscribeSession<S = unknown>(panelId: string): SessionHandle<S> {
    return this.sessions.acquire<S>(panelId)
  }

  /** Closes for good. This device leaves the workspace on purpose, so one
   *  nobody else uses closes at once instead of after the grace for dropped
   *  connections. */
  close(): void {
    if (this.own.kind === 'closed') return
    for (const stop of this.stops) stop()
    this.clearRetry()
    this.sessions.dispose()
    this.own = { kind: 'closed' }
    this.rpc.close('Workspace closed')
    this.notify()
    this.listeners.clear()
  }

  private openChannel(): void {
    const channel = this.machine.openChannel(this.idOnMachine)
    if (!channel) return
    this.clearRetry()
    // The rpc client sees every end as a dropped connection: a refused or
    // stopped workspace may open again, and its sessions resume then.
    const port: FramePort = {
      send: (frame) => channel.send(frame),
      onFrame: (listener) => channel.onFrame(listener),
      close: (reason, error) => channel.close(reason, error),
      onClose: (listener) => channel.onClose((reason, end) => {
        this.ended(end)
        listener(reason)
      }),
    }
    this.rpc.attach(port).catch(() => {})
  }

  private ended(end?: PortEnd): void {
    if (this.own.kind === 'closed') return
    // Its hello was refused, or it ended the channel with the reason.
    const error = this.rpc.state === 'refused' ? this.rpc.refusal : end?.error
    if (!error) {
      this.setOwn({ kind: 'connecting' })
      this.retryIn(REOPEN_MS)
    } else if (this.rpc.state === 'ready' && error instanceof RpcError && error.code === 'gone') {
      this.setOwn({ kind: 'stopped' })
    } else {
      const overlaps = nestedRefusalOf((error as { data?: unknown }).data)
      this.setOwn({ kind: 'refused', message: error.message, ...(overlaps ? { overlaps } : {}) })
      if (overlaps) this.retryIn(OVERLAP_RETRY_MS)
    }
  }

  private retryIn(ms: number): void {
    this.clearRetry()
    this.retryTimer = setTimeout(() => this.openChannel(), ms)
  }

  private clearRetry(): void {
    if (this.retryTimer) clearTimeout(this.retryTimer)
    this.retryTimer = null
  }

  private setOwn(state: ConnectionState): void {
    this.own = state
    this.notify()
  }

  private notify(): void {
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}
