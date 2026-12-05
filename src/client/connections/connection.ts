// One connection per open workspace runtime (12.1). It owns the rpc client,
// the typed runtime proxy, reconnecting with backoff and the connection state
// the UI shows. Only this object knows its transport: `dialLoopback` is where
// local and network differ, and callers never ask which one it is.

import {
  type AnyCapability,
  type ByteDuplex,
  type CapabilityProxy,
  type ClientFeature,
  type RuntimeProxy,
} from '@kernel/rpc/contract'
import { RpcClient, createCapabilityProxy, createRuntimeProxy, type RpcClientState } from '@kernel/rpc/client'
import { framePortOver } from '@kernel/rpc/contract'
import { nestedRefusalOf } from '@runtime/daemon/contract'
import { FRAME_MODE, isUnpairedRefusal } from '@runtime/transports/contract'
import type { ClientIdentity } from './identity'
import { SessionSubscriptions, type SessionHandle } from './session'
import type { ConnectionKind, ConnectionTarget, ShellTransports } from './transports'
import { tunnelDuplex } from './tunnel'
import { cachedWorkspaceRoot, readWorkspaceRoot } from './workspaceRoot'

export type ConnectionState =
  | { kind: 'connecting' }
  | { kind: 'connected'; runtimeVersion?: string }
  /** `lastSeen` is when the runtime was last connected (null: never). */
  | { kind: 'offline'; lastSeen: number | null; retrying: boolean; error?: string }
  /** The runtime uses an incompatible protocol: nothing but `runtime.info` and
   *  `runtime.update` answers (7.10). */
  | { kind: 'incompatible'; runtimeVersion: string }
  /** Someone stopped the runtime on purpose: no reconnecting until
   *  `retryNow` (which starts it again where the transport can). */
  | { kind: 'stopped' }
  /** The runtime refused this client: an unknown or revoked device
   *  (`unpaired`), its folder overlapping a workspace running on the same
   *  machine (`overlaps`: that one's root, and whether this folder lies
   *  inside it), or another reason in `message`. */
  | { kind: 'refused'; message: string; overlaps?: { root: string; inside: boolean }; unpaired?: boolean }
  | { kind: 'closed' }

export interface Backoff {
  initialMs: number
  maxMs: number
  factor: number
}

export const DEFAULT_BACKOFF: Backoff = { initialMs: 250, maxMs: 30_000, factor: 2 }

/** How often a workspace refused for overlapping a running one tries again:
 *  it opens by itself once that one has stopped. */
export const OVERLAP_RETRY_MS = 20_000

const waitingForOverlap = (state: ConnectionState) => state.kind === 'refused' && !!state.overlaps

export interface WorkspaceConnectionOptions {
  workspaceId: string
  target: ConnectionTarget
  transports: ShellTransports
  /** Background observation may attach to a running runtime only. */
  observeOnly?: boolean
  identity: ClientIdentity
  /** App version, sent in `hello` for diagnostics and updates. */
  version: string
  backoff?: Partial<Backoff>
  now?: () => number
  /** How long a released panel session stays open; default `SESSION_LINGER_MS`. */
  sessionLingerMs?: number
  /** Defaults to every declared capability. */
  /** The capabilities of the runtime proxy (`RUNTIME_CAPABILITIES`). */
  capabilities: readonly AnyCapability[]
}

export class WorkspaceConnection {
  readonly workspaceId: string
  /** How it dials, for diagnostics (presence, e2e). Nothing outside this
   *  module branches on it: every workspace works the same over either. */
  readonly kind: ConnectionKind
  private _target: ConnectionTarget
  readonly rpc: RpcClient
  /** Typed proxy over every declared capability. Calls queue while offline. */
  readonly runtime: RuntimeProxy
  private readonly transports: ShellTransports
  readonly identity: ClientIdentity
  private readonly backoff: Backoff
  private readonly now: () => number
  private readonly proxies = new Map<string, unknown>()
  private readonly sessions: SessionSubscriptions
  private readonly listeners = new Set<() => void>()
  private _state: ConnectionState = { kind: 'connecting' }
  private started = false
  private dialing = false
  private attempt = 0
  private lastSeen: number | null = null
  private retryTimer: ReturnType<typeof setTimeout> | null = null
  private closed = false
  private observeOnly: boolean
  /** The runtime said it is stopping on purpose. */
  private stopAnnounced = false

  constructor(opts: WorkspaceConnectionOptions) {
    this.workspaceId = opts.workspaceId
    this._target = opts.target
    this.kind = opts.target.kind
    this.transports = opts.transports
    this.observeOnly = opts.observeOnly ?? false
    this.identity = opts.identity
    this.backoff = { ...DEFAULT_BACKOFF, ...opts.backoff }
    this.now = opts.now ?? Date.now
    this.rpc = new RpcClient({
      version: opts.version,
      identity: {
        client: {
          clientId: opts.identity.clientId,
          device: opts.identity.device,
          features: [...opts.identity.features],
        },
      },
      nextOpCounter: opts.identity.nextCounter,
    })
    this.runtime = createRuntimeProxy(this.rpc, opts.capabilities)
    this.rpc.onStateChange((state) => this.onRpcState(state))
    this.rpc.onReady(() => {
      this.watchLifecycle()
      if (!this.workspaceRoot) void readWorkspaceRoot(this.runtime).then(() => this.notify(), () => {})
    })
    this.sessions = new SessionSubscriptions(this.runtime.session, opts.sessionLingerMs)
  }

  get clientId(): string { return this.identity.clientId }
  get target(): ConnectionTarget { return this._target }
  /** Dials `target` from the next attempt on: a paired runtime's addresses
   *  change with its network. Same kind only. */
  retarget(target: ConnectionTarget): void {
    if (target.kind === this.kind) this._target = target
  }
  /** Dialing starts the runtime when nothing answers (on this machine, or
   *  through a machine's bridge); a paired runtime is started only on its
   *  own machine. */
  get startsRuntime(): boolean { return !this.observeOnly && this.kind !== 'network' }
  get observing(): boolean { return this.observeOnly }
  get workspaceRoot(): string { return cachedWorkspaceRoot(this.runtime) }
  get state(): ConnectionState { return this._state }

  getState = (): ConnectionState => this._state

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  clientHas(feature: ClientFeature): boolean {
    return this.identity.features.has(feature)
  }

  /** A typed proxy for a declaration outside the runtime proxy (tests, a
   *  capability being added). */
  proxy<C extends AnyCapability>(cap: C): CapabilityProxy<C> {
    let proxy = this.proxies.get(cap.name) as CapabilityProxy<C> | undefined
    if (!proxy) {
      proxy = createCapabilityProxy(this.rpc, cap)
      this.proxies.set(cap.name, proxy)
    }
    return proxy
  }

  /** Starts connecting. Calls made before this queue. */
  start(): void {
    if (this.started || this.closed) return
    this.started = true
    this.dial()
  }

  /** A user opened a workspace this client was only observing. */
  activate(): void {
    if (!this.observeOnly) return
    this.observeOnly = false
    if (this._state.kind === 'offline' || this._state.kind === 'stopped' || this._state.kind === 'refused') this.retryNow()
    else this.setState({ ...this._state })
  }

  /** Skips the backoff wait, and retries after a refusal. */
  retryNow(): void {
    if (this.closed || !this.started) return
    if (this.rpc.state === 'ready' || this.rpc.state === 'connecting') return
    this.stopAnnounced = false
    this.attempt = 0
    // Background redials stay `offline`; an asked-for one shows it is trying.
    this.setState({ kind: 'connecting' })
    this.dial()
  }

  /** After sleep or a network change, when a connection may be dead without
   *  knowing it: one that does not answer within `timeoutMs` is dropped and
   *  dialed again; one that is down is dialed at once. */
  async checkAlive(timeoutMs = 5000): Promise<void> {
    if (this.closed || !this.started) return
    if (this._state.kind !== 'connected') {
      if (this._state.kind === 'offline') this.retryNow()
      return
    }
    let timer: ReturnType<typeof setTimeout> | undefined
    const answered = await Promise.race([
      this.runtime.runtime.info().then(() => true, () => false),
      new Promise<boolean>((resolve) => { timer = setTimeout(() => resolve(false), timeoutMs) }),
    ])
    clearTimeout(timer)
    if (!answered && !this.closed && this.rpc.state === 'ready') this.rpc.detach('The runtime stopped answering')
  }

  /** Whether the runtime is on this client's own network, so its pages may
   *  reach the client's private ranges (12.3): only over the local socket.
   *  A machine's runtime is on that machine's network, not this one's. */
  get reachesClientNetwork(): boolean { return this.kind === 'local' }

  /** A pipe to `port` on the runtime's machine (12.3): a TCP connection on
   *  this machine, through the runtime's tunnel otherwise. */
  dialLoopback(port: number): Promise<ByteDuplex> {
    if (this.kind === 'local') return this.transports.dialLoopbackTcp(port)
    return tunnelDuplex(this.runtime.tunnel.connect({ port }))
  }

  /** The panel's session channel, shared by every subscriber of this
   *  connection. Survives reconnects (it restarts with a snapshot). */
  subscribeSession<S = unknown>(panelId: string): SessionHandle<S> {
    return this.sessions.acquire<S>(panelId)
  }

  /** Closes, telling the runtime first that this device leaves on purpose
   *  (it closes the workspace or quits), so a runtime nobody else uses stops
   *  at once instead of after the grace period for dropped connections
   *  (7.4). A runtime that does not answer in time is just closed. */
  async leave(timeoutMs = 1500): Promise<void> {
    if (this.closed) return
    if (this._state.kind === 'connected') {
      let timer: ReturnType<typeof setTimeout> | undefined
      await Promise.race([
        this.runtime.runtime.leave().catch(() => {}),
        new Promise<void>((resolve) => { timer = setTimeout(resolve, timeoutMs) }),
      ])
      clearTimeout(timer)
    }
    this.close()
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.clearRetry()
    this.sessions.dispose()
    this.rpc.close('Workspace closed')
    this.setState({ kind: 'closed' })
    this.listeners.clear()
  }

  private dial(): void {
    if (this.closed || this.dialing) return
    this.clearRetry()
    this.dialing = true
    // Waiting for an overlapping workspace to stop redials quietly.
    if (this._state.kind !== 'offline' && this._state.kind !== 'connecting' && !waitingForOverlap(this._state)) this.setState({ kind: 'connecting' })
    const observing = this.observeOnly
    this.openPipe().then(
      (duplex) => {
        this.dialing = false
        if (this.closed) {
          duplex.close('Workspace closed')
          return
        }
        // The outcome arrives as rpc state changes.
        // A machine's bridge carries the runtime's local socket.
        this.rpc.attach(framePortOver(duplex, FRAME_MODE[this.kind === 'network' ? 'network' : 'local'])).catch(() => {})
      },
      (err: unknown) => {
        this.dialing = false
        if (this.closed) return
        if (observing && !this.observeOnly) { this.dial(); return }
        this.scheduleRetry(err instanceof Error ? err.message : String(err))
      },
    )
  }

  private openPipe(): Promise<ByteDuplex> {
    const target = this.target
    if (this.observeOnly) {
      // A machine's bridge starts a runtime that is not running: only reach
      // one there that is known to run (`WorkspaceConnections.reach`).
      if (target.kind === 'machine' && this.transports.dialMachine) return this.transports.dialMachine(target.machine, target.root)
      if (target.kind !== 'local' || !this.transports.attachLocal) return Promise.reject(new Error('This connection cannot observe a local runtime'))
      return this.transports.attachLocal(target.root)
    }
    if (target.kind === 'local') return this.transports.dialLocal(target.root)
    if (target.kind === 'machine') {
      if (!this.transports.dialMachine) return Promise.reject(new Error('This client cannot run commands on other machines'))
      return this.transports.dialMachine(target.machine, target.root)
    }
    if (!this.transports.dialNetwork) return Promise.reject(new Error('This client cannot reach network runtimes'))
    return this.transports.dialNetwork({ runtimeId: target.runtimeId, endpoints: target.endpoints })
  }

  private onRpcState(state: RpcClientState): void {
    if (this.closed) return
    switch (state) {
      case 'ready': {
        this.attempt = 0
        this.lastSeen = this.now()
        this.setState({ kind: 'connected', runtimeVersion: this.rpc.remote?.version })
        return
      }
      case 'incompatible':
        this.setState({ kind: 'incompatible', runtimeVersion: this.rpc.remote?.version ?? 'unknown' })
        return
      case 'refused': {
        const error = this.rpc.remote?.error
        const overlaps = nestedRefusalOf(error?.data)
        this.setState({
          kind: 'refused',
          message: error?.message ?? 'Runtime refused the connection',
          ...(overlaps ? { overlaps } : {}),
          ...(isUnpairedRefusal(error?.data) ? { unpaired: true } : {}),
        })
        // It opens by itself once the overlapping workspace has stopped.
        if (overlaps && !this.observeOnly && !this.retryTimer) {
          this.retryTimer = setTimeout(() => {
            this.retryTimer = null
            this.dial()
          }, OVERLAP_RETRY_MS)
        }
        return
      }
      case 'disconnected':
        if (this._state.kind === 'connected') this.lastSeen = this.now()
        if (this.stopAnnounced) {
          this.setState({ kind: 'stopped' })
          return
        }
        this.scheduleRetry()
        return
      default:
        return
    }
  }

  /** Learns whether the runtime goes away on purpose; resubscribed on every
   *  hello (a runtime without the stream just never says). */
  private watchLifecycle(): void {
    this.stopAnnounced = false
    const lifecycle = this.runtime.runtime?.lifecycle
    if (!lifecycle) return
    const sub = lifecycle()
    sub.onEvent((event) => { if (event.kind === 'stopping' && event.reason === 'stop') this.stopAnnounced = true })
    sub.done.catch(() => {})
  }

  private scheduleRetry(error?: string): void {
    if (this.closed || this.retryTimer) return
    const { initialMs, maxMs, factor } = this.backoff
    const delay = Math.min(maxMs, initialMs * factor ** this.attempt)
    this.attempt++
    this.setState({ kind: 'offline', lastSeen: this.lastSeen, retrying: true, ...(error ? { error } : {}) })
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null
      this.dial()
    }, delay)
  }

  private clearRetry(): void {
    if (this.retryTimer) clearTimeout(this.retryTimer)
    this.retryTimer = null
  }

  private setState(state: ConnectionState): void {
    this._state = state
    this.notify()
  }

  private notify(): void {
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}
