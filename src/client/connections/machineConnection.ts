// The one connection to a machine, however many of its workspaces are open:
// a link whose machine channel this owns and whose workspace channels the
// `WorkspaceConnection`s open. It dials, reconnects with backoff and says how
// the machine is. Only this object knows its transport: `dialLoopback` is
// where this computer and another one differ, and callers never ask which.

import { linkOver, type AnyCapability, type ByteDuplex, type FramePort, type Link, type MachineProxy } from '@kernel/rpc/contract'
import { RpcClient, createMachineProxy, type RpcClientState } from '@kernel/rpc/client'
import { FRAME_MODE, isUnpairedRefusal } from '@runtime/transports/contract'
import type { ClientIdentity } from './identity'
import type { ConnectionState } from './state'
import { dialTarget, type MachineTarget, type ShellTransports } from './transports'
import { tunnelDuplex } from './tunnel'

export interface Backoff {
  initialMs: number
  maxMs: number
  factor: number
}

export const DEFAULT_BACKOFF: Backoff = { initialMs: 250, maxMs: 30_000, factor: 2 }

export interface MachineConnectionOptions {
  /** The machine's key on this device. */
  key: string
  target: MachineTarget
  transports: ShellTransports
  identity: ClientIdentity
  /** App version, sent in `hello` for diagnostics and updates. */
  version: string
  /** `MACHINE_CAPABILITIES`. */
  capabilities: readonly AnyCapability[]
  backoff?: Partial<Backoff>
  now?: () => number
}

export class MachineConnection {
  readonly key: string
  readonly rpc: RpcClient
  /** Typed proxy over the machine's capabilities. Calls queue while offline. */
  readonly api: MachineProxy
  private _target: MachineTarget
  private readonly backoff: Backoff
  private readonly now: () => number
  private readonly listeners = new Set<() => void>()
  private _state: ConnectionState = { kind: 'connecting' }
  private link: Link | null = null
  private dialing = false
  private attempt = 0
  private lastSeen: number | null = null
  private retryTimer: ReturnType<typeof setTimeout> | null = null
  private closed = false
  /** Open workspaces of this machine. */
  private holds = 0
  /** The runtime said it is stopping on purpose. */
  private stopAnnounced = false

  constructor(private readonly opts: MachineConnectionOptions) {
    this.key = opts.key
    this._target = opts.target
    this.backoff = { ...DEFAULT_BACKOFF, ...opts.backoff }
    this.now = opts.now ?? Date.now
    this.rpc = new RpcClient({
      version: opts.version,
      identity: { client: clientHello(opts.identity) },
      nextOpCounter: opts.identity.nextCounter,
    })
    this.api = createMachineProxy(this.rpc, opts.capabilities)
    this.rpc.onStateChange((state) => this.onRpcState(state))
    this.rpc.onReady(() => this.watchLifecycle())
    this.dial()
  }

  get target(): MachineTarget { return this._target }
  /** Dials `target` from the next attempt on: a paired machine's addresses
   *  change with its network. */
  retarget(target: MachineTarget): void { this._target = target }
  get state(): ConnectionState { return this._state }

  getState = (): ConnectionState => this._state

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  /** Dialing starts the runtime when nothing answers; a paired machine's is
   *  started only on that machine. */
  get startsRuntime(): boolean { return this._target.kind !== 'paired' }

  /** Whether the machine is on this client's own network, so its pages may
   *  reach the client's private ranges. */
  get reachesClientNetwork(): boolean { return this._target.kind === 'this' }

  /** A pipe to `port` on the machine: a TCP connection on this computer,
   *  through the runtime's tunnel otherwise. */
  dialLoopback(port: number): Promise<ByteDuplex> {
    if (this._target.kind === 'this' && this.opts.transports.dialLoopbackTcp) return this.opts.transports.dialLoopbackTcp(port)
    return tunnelDuplex(this.api.tunnel.connect({ port }))
  }

  /** Opens a workspace's channel; null while the machine is not connected. */
  openChannel(workspaceId: string): FramePort | null {
    return this._state.kind === 'connected' && this.link ? this.link.open(workspaceId) : null
  }

  /** An open workspace keeps its machine connected. Returns the release. */
  hold(): () => void {
    this.holds++
    this.wake()
    return () => { this.holds-- }
  }

  /** Someone wants something of the machine: dials at once when it is down. */
  wake(): void {
    if (this._state.kind === 'offline' || this._state.kind === 'stopped' || this._state.kind === 'refused') this.retryNow()
  }

  /** Skips the backoff wait, and retries after a refusal or a stop. */
  retryNow(): void {
    if (this.closed || this.rpc.state === 'ready' || this.rpc.state === 'connecting') return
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
    if (this._state.kind === 'offline' && this._state.retrying) this.retryNow()
    if (this._state.kind !== 'connected') return
    const { link } = this
    if (!await this.answers(timeoutMs) && this.link === link) link?.close('The machine stopped answering')
  }

  /** Leaves the machine and every workspace on it on purpose. Waits until the
   *  machine heard about the workspaces closed before this, unless it does not
   *  answer in time. */
  async leave(timeoutMs = 1500): Promise<void> {
    if (this._state.kind === 'connected') await this.answers(timeoutMs)
    this.close()
  }

  /** Closes for good, leaving on purpose. */
  close(): void {
    this.end(() => this.rpc.close('Left the machine'))
  }

  /** Closes for good as a lost connection: this client goes away without
   *  saying that the person left. */
  drop(): void {
    this.end(() => {
      this.link?.close('Client closed')
      this.rpc.close('Client closed')
    })
  }

  private end(disconnect: () => void): void {
    if (this.closed) return
    this.closed = true
    this.clearRetry()
    disconnect()
    this.link = null
    this.setState({ kind: 'closed' })
    this.listeners.clear()
  }

  private async answers(timeoutMs: number): Promise<boolean> {
    let timer: ReturnType<typeof setTimeout> | undefined
    const answered = await Promise.race([
      this.api.runtime.info().then(() => true, () => false),
      new Promise<boolean>((resolve) => { timer = setTimeout(() => resolve(false), timeoutMs) }),
    ])
    clearTimeout(timer)
    return answered
  }

  private dial(): void {
    if (this.closed || this.dialing) return
    this.clearRetry()
    this.dialing = true
    const target = this._target
    dialTarget(this.opts.transports, target).then(
      (duplex) => {
        this.dialing = false
        if (this.closed) {
          duplex.close('Left the machine')
          return
        }
        this.link = linkOver(duplex, FRAME_MODE[target.kind === 'paired' ? 'network' : 'local'])
        // The outcome arrives as rpc state changes.
        this.rpc.attach(this.link.machine).catch(() => {})
      },
      (err: unknown) => {
        this.dialing = false
        this.wentOffline(err instanceof Error ? err.message : String(err))
      },
    )
  }

  private onRpcState(state: RpcClientState): void {
    if (this.closed) return
    if (state !== 'disconnected') this.clearRetry()
    switch (state) {
      case 'ready':
        this.attempt = 0
        this.lastSeen = this.now()
        this.setState({ kind: 'connected', runtimeVersion: this.rpc.remote?.version })
        return
      case 'incompatible':
        this.setState({ kind: 'incompatible', runtimeVersion: this.rpc.remote?.version ?? 'unknown' })
        return
      case 'refused': {
        const { refusal } = this.rpc
        this.setState({
          kind: 'refused',
          message: refusal?.message ?? 'The computer refused the connection',
          ...(isUnpairedRefusal((refusal as { data?: unknown } | null)?.data) ? { unpaired: true } : {}),
        })
        return
      }
      case 'disconnected':
        if (this._state.kind === 'connected') this.lastSeen = this.now()
        if (this.stopAnnounced) this.setState({ kind: 'stopped' })
        else this.wentOffline()
        return
      default:
        return
    }
  }

  /** Learns whether the runtime goes away on purpose; asked again on every
   *  connect. */
  private watchLifecycle(): void {
    this.stopAnnounced = false
    const sub = this.api.runtime.lifecycle()
    sub.onEvent((event) => { if (event.kind === 'stopping' && event.reason === 'stop') this.stopAnnounced = true })
    sub.done.catch(() => {})
  }

  private wentOffline(error?: string): void {
    if (this.closed || this.retryTimer) return
    // SSH may ask for a password: such a machine is dialed again only for a
    // workspace the person has open on it.
    const retrying = this._target.kind === 'this' || this._target.kind === 'paired' || this.holds > 0
    this.setState({ kind: 'offline', lastSeen: this.lastSeen, retrying, ...(error ? { error } : {}) })
    if (!retrying) return
    const { initialMs, maxMs, factor } = this.backoff
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null
      this.dial()
    }, Math.min(maxMs, initialMs * factor ** this.attempt++))
  }

  private clearRetry(): void {
    if (this.retryTimer) clearTimeout(this.retryTimer)
    this.retryTimer = null
  }

  private setState(state: ConnectionState): void {
    this._state = state
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}

export function clientHello(identity: ClientIdentity) {
  return { clientId: identity.clientId, device: identity.device, features: [...identity.features] }
}
