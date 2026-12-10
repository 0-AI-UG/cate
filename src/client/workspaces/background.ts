// Workspaces running on this machine that this device does not show
// (architecture 7.3, 7.4): closed here while their work goes on, or started
// by something else (`cate serve`, another window's list). The shell lists
// the machine's live runtimes (`ShellTransports.listLocal`, the same
// `runtime.json` and socket check nesting uses); this keeps those whose root
// no sidebar entry shows, so a person can see what still runs and stop it.

import { folderName, type ConnectionTarget, type ShellTransports, type WorkspaceConnection, type WorkspaceConnections } from '@client/connections'
import type { RunningWork } from '@runtime/daemon/contract'
import type { WorkspaceList } from './workspaceList'

/** When to look again after the list changed: a runtime left on purpose
 *  stops after a beat (`LEFT_GRACE_MS`) plus its shutdown. */
const FOLLOW_UP_MS = [3_000, 8_000]

export interface BackgroundWorkspace {
  /** Canonical root on this machine. */
  root: string
  /** Its name in this device's history, else its folder's. */
  name: string
}

/** Asked before stopping a workspace whose work would end; true to stop. */
export type ConfirmStop = (work: RunningWork[]) => Promise<boolean>

async function gone(connection: WorkspaceConnection, timeoutMs: number): Promise<void> {
  if (connection.state.kind !== 'connected') return
  await new Promise<void>((resolve) => {
    const timer = setTimeout(done, timeoutMs)
    const off = connection.subscribe(() => { if (connection.state.kind !== 'connected') done() })
    function done() { clearTimeout(timer); off(); resolve() }
  })
}

/** Stops the runtime `connection` is connected to, for everyone, asking
 *  `confirm` first when work would end. Every stop goes through this: the
 *  workspace's own settings, the background list, an overlapping workspace.
 *  Resolves once it went away; false when the person kept it. */
export async function stopConnected(connection: WorkspaceConnection, confirm: ConfirmStop): Promise<boolean> {
  const outcome = await connection.runtime.runtime.whenLeft().catch(() => null)
  const work = outcome?.work ?? []
  if (work.length > 0 && !(await confirm(work))) return false
  await connection.runtime.runtime.stop()
  await gone(connection, 6000)
  return true
}

/** Stops the running runtime at `target`, one this client need not show
 *  (`stopConnected` over a short-lived connection). */
export async function stopRunningAt(connections: WorkspaceConnections, target: ConnectionTarget, confirm: ConfirmStop): Promise<boolean> {
  return connections.reach(target, (connection) => stopConnected(connection, confirm))
}

/** Stops the running workspace a refused connection overlaps (its folder
 *  contains it or lies inside it, on the same machine), asking `confirm`
 *  first when work would end, then opens the refused one again. False when
 *  there is nothing to stop or the person kept it. */
export async function stopOverlapping(connections: WorkspaceConnections, connection: WorkspaceConnection, confirm: ConfirmStop): Promise<boolean> {
  const { state, target } = connection
  if (state.kind !== 'refused' || !state.overlaps || target.kind === 'network') return false
  const stopped = await stopRunningAt(connections, { ...target, root: state.overlaps.root }, confirm)
  if (stopped) await reopen(connection)
  return stopped
}

/** Dials the refused connection again until the refusal is gone: the
 *  refusing runtime notices the stop within a moment and goes away. */
async function reopen(connection: WorkspaceConnection, attempts = 10, gapMs = 500): Promise<void> {
  for (let i = 0; i < attempts; i++) {
    connection.retryNow()
    await new Promise<void>((resolve) => {
      const settled = () => connection.state.kind !== 'connecting'
      if (settled()) { resolve(); return }
      const off = connection.subscribe(() => { if (settled()) { off(); resolve() } })
    })
    const { state } = connection
    if (state.kind !== 'refused' || !state.overlaps) return
    await new Promise((resolve) => setTimeout(resolve, gapMs))
  }
}

export class BackgroundRuntimes {
  private snapshot: readonly BackgroundWorkspace[] = []
  /** Every root with a live runtime on this machine, listed or not. */
  private live: ReadonlySet<string> = new Set()
  private readonly listeners = new Set<() => void>()
  private refreshing: Promise<void> | null = null
  private again = false
  private readonly stops: (() => void)[] = []
  private readonly timers: ReturnType<typeof setTimeout>[] = []

  constructor(private readonly opts: { transports: ShellTransports; workspaces: WorkspaceList; connections: WorkspaceConnections }) {
    // Closing a workspace may leave it running; opening one takes it off.
    // A closed one usually stops within moments: look again then.
    const changed = () => {
      void this.refresh()
      this.later()
    }
    this.stops.push(opts.workspaces.subscribe(changed))
  }

  /** This client can see runtimes on its own machine. */
  get supported(): boolean { return !!this.opts.transports.listLocal }

  getSnapshot = (): readonly BackgroundWorkspace[] => this.snapshot

  /** Whether a runtime for `root` runs on this machine, as last listed. */
  isRunning(root: string): boolean { return this.live.has(root) }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  /** Lists the machine's runtimes again. */
  refresh(): Promise<void> {
    if (this.refreshing) {
      this.again = true
      return this.refreshing
    }
    this.refreshing = this.list().finally(() => {
      this.refreshing = null
      if (this.again) {
        this.again = false
        void this.refresh()
      }
    })
    return this.refreshing
  }

  /** Stops the background workspace at `root`, asking first when work would
   *  end (`stopRunningAt`). */
  async stop(root: string, confirm: ConfirmStop): Promise<boolean> {
    try {
      return await stopRunningAt(this.opts.connections, { kind: 'local', root }, confirm)
    } finally {
      await this.refresh()
      this.later()
    }
  }

  dispose(): void {
    for (const stop of this.stops.splice(0)) stop()
    for (const timer of this.timers.splice(0)) clearTimeout(timer)
    this.listeners.clear()
  }

  /** Lists again after the beats a leaving runtime takes to stop. */
  private later(): void {
    for (const timer of this.timers.splice(0)) clearTimeout(timer)
    for (const ms of FOLLOW_UP_MS) this.timers.push(setTimeout(() => { void this.refresh() }, ms))
  }

  private async list(): Promise<void> {
    const listLocal = this.opts.transports.listLocal
    if (!listLocal) return
    const running = await listLocal().catch(() => null)
    if (!running) return
    const { workspaces, connections } = this.opts
    // A sidebar entry shows its workspace, whether its root is written
    // canonically or not (a connection knows the canonical one).
    const shown = new Set<string>()
    for (const entry of workspaces.getSnapshot().entries) {
      if (entry.kind !== 'local') continue
      shown.add(entry.root)
      const root = connections.get(entry.id)?.workspaceRoot
      if (root) shown.add(root)
    }
    const names = new Map<string, string>()
    for (const entry of workspaces.getRecentSnapshot()) if (entry.kind === 'local') names.set(entry.root, entry.name)
    const next = running
      .filter((r) => !shown.has(r.root))
      .map((r) => ({ root: r.root, name: names.get(r.root) ?? folderName(r.root) }))
      .sort((a, b) => a.name.localeCompare(b.name))
    const live = new Set(running.map((r) => r.root))
    const liveChanged = live.size !== this.live.size || [...live].some((root) => !this.live.has(root))
    if (!liveChanged && JSON.stringify(next) === JSON.stringify(this.snapshot)) return
    this.live = live
    if (JSON.stringify(next) !== JSON.stringify(this.snapshot)) this.snapshot = next
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}
