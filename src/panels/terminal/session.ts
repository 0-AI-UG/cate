// The terminal panel session: owns the panel's PTY in
// the runtime. It spawns (or restores) the PTY in `start()` in its checkout,
// follows the terminal service's status of that PTY, and serves
// `cate.terminal.*`. A restored panel spawns with the terminal service's
// restore launch, which other modules resolve (agents resume their session).
//
// Output does not go through the session channel. A view attaches to the
// terminal service's `process.attach` with the snapshot's `ptyId` (through
// `bindTerminal`): that stream already carries the serialized screen for each
// new viewer, per-viewer flow control with acks, lag recovery and the viewer's
// size and activity. Relaying it here would need one attach per subscriber and
// a second flow control layer for the same bytes, so there is one path only.

import { sessionApi } from '@kernel/api/contract'
import { RpcError, isRpcError } from '@kernel/rpc/contract'
import type { Json, PanelRecord } from '@workspace/document/contract'
import type { FlowContent } from '@workspace/relations/contract'
import { TERMINAL_RESTORE_LAUNCH, type LaunchIntent, type TerminalStatus } from '@services/terminal/contract'
import type { TerminalService } from '@services/terminal/runtime'
import type { AgentsRuntime } from '@services/agents/runtime'
import { PanelSession, type OpHandlers, type SessionKit, type DisposeReason } from '@panels/framework/runtime'
import { terminalApi } from './contract/api'
import { canvasGridOf } from './contract/grid'
import { sequenceForKeys } from './contract/keys'
import type {
  TerminalOp,
  TerminalPersisted,
  TerminalSnapshot,
} from './contract/types'

/** The part of the terminal service a session uses. */
export type SessionTerminalService = Pick<
  TerminalService,
  'spawn' | 'write' | 'kill' | 'close' | 'read' | 'statuses' | 'onStatusChange' | 'refreshActivity'
>

export interface TerminalSessionDeps {
  terminal: SessionTerminalService
  /** Canonical workspace root: the cwd of a terminal bound to no checkout. */
  root: string
  /** Takes a running agent along with its panel. */
  agents: Pick<AgentsRuntime, 'movable' | 'move'>
  /** A one-shot launch for the panel's first spawn (a started agent). */
  takeLaunch?(panelId: string): LaunchIntent | undefined
}

/** The screen lines a terminal gives as context. */
const FLOW_LINES = 40
/** Until a view says what it holds, where the panel's size does not tell. */
const INITIAL_GRID = { cols: 80, rows: 24 }

const shellName = (shell: string): string => shell.split(/[\\/]/).pop() || shell

const initialSnapshot = (): TerminalSnapshot => ({
  ptyId: null,
  status: 'starting',
  title: '',
  cwd: null,
  activity: { type: 'idle' },
  exitCode: null,
  error: null,
})

interface SpawnOptions {
  cwd?: string
  launch?: LaunchIntent
  restore?: boolean
  continueFrom?: string
}

export class TerminalSession extends PanelSession<TerminalSnapshot, TerminalOp> {
  // Spawning a dozen PTYs takes longer than all else at a runtime's start.
  override readonly startsInBackground = true
  private readonly offs: Array<() => void> = []
  private shell = ''
  private lastCwd: string | null = null
  /** Bumped by every spawn and by dispose; a stale spawn closes its PTY. */
  private generation = 0
  private spawning: Promise<void> = Promise.resolve()
  private command = false

  constructor(kit: SessionKit, record: PanelRecord, private readonly deps: TerminalSessionDeps) {
    super(kit, record, initialSnapshot())
  }

  get ptyId(): string | null { return this.state.ptyId }

  /** A live PTY runs a program other than its shell: the one it was launched
   *  with (known before the first activity scan), or one in its foreground. */
  busy(): boolean {
    return this.state.status === 'running' && (this.command || this.state.activity.type === 'running')
  }

  override async start(): Promise<void> {
    const saved = this.persisted<TerminalPersisted>()
    this.lastCwd = saved?.cwd ?? null
    this.offs.push(this.deps.terminal.onStatusChange((change) => {
      const id = this.state.ptyId
      if (id && Object.prototype.hasOwnProperty.call(change, id)) this.followStatus(change[id])
    }))
    const launch = this.deps.takeLaunch?.(this.panelId)
    await this.respawn(launch
      ? { launch }
      : { cwd: this.lastCwd ?? undefined, launch: TERMINAL_RESTORE_LAUNCH, restore: true })
  }

  /** Runs `launch` as the panel's process in a fresh PTY; whatever ran dies.
   *  For an agent started in this panel, which asks for it explicitly. */
  async launch(launch: LaunchIntent, target: { cwd?: string; worktreeId?: string } = {}): Promise<void> {
    if (target.worktreeId !== undefined || target.cwd !== undefined) this.bind(target.worktreeId ?? null, target.cwd)
    await this.respawn({ cwd: target.cwd, launch })
  }

  /** Screen and scrollback as text, the last `lines` lines when given. */
  async read(lines?: number): Promise<{ alt: boolean; text: string }> {
    const id = this.state.ptyId
    if (!id) throw new RpcError('rejected', 'terminal-not-ready')
    return this.deps.terminal.read(id, lines)
  }

  /** The end of the screen (an agent gives its conversation instead). */
  override async flowContent(): Promise<FlowContent | null> {
    if (!this.state.ptyId) return null
    const { text } = await this.read(FLOW_LINES)
    return { shows: 'the end of its screen', text: text.trimEnd(), keep: 'end', rest: `cate terminal read --panel ${this.panelId}` }
  }

  terminate(): void {
    const id = this.state.ptyId
    if (id && this.state.status === 'running') this.deps.terminal.kill(id)
  }

  protected override readonly ops: OpHandlers<TerminalOp> = {
    terminate: () => { this.terminate() },
    restart: async ({ discard }) => {
      await this.refreshCloseBlocker()
      this.requireIdle(discard)
      await this.respawn({})
    },
    switchWorktree: async ({ worktreeId, discard }) => {
      const path = worktreeId ? this.kit.document.get().worktrees[worktreeId]?.path : this.deps.root
      if (!path) throw new RpcError('gone', `no worktree ${worktreeId}`)
      await this.refreshCloseBlocker()
      const agent = this.deps.agents.movable(this.panelId)
      if (!agent || (!agent.ready && !agent.resumes)) this.requireIdle(discard)
      else if (!agent.ready && !discard) {
        throw new RpcError('dirty', `${agent.agentName} is working in ${this.record.title}`, { processName: agent.agentName, resumes: true })
      }
      const from = this.checkoutCwd()
      this.bind(worktreeId, path)
      await this.respawn({ cwd: path, ...(agent ? { launch: this.deps.agents.move(this.panelId, agent, { from, to: path }) } : {}) })
    },
  }

  override handleApi = sessionApi(terminalApi, {
    read: async ({ lines }) => ({ panelId: this.panelId, ...await this.read(lines as number | undefined) }),
    type: ({ text }) => {
      this.write(text)
      return { panelId: this.panelId }
    },
    press: ({ keys }) => {
      const seq = sequenceForKeys(keys)
      if ('unknown' in seq) throw new RpcError('rejected', `unsupported key "${seq.unknown}"`)
      this.write(seq.data)
      return { panelId: this.panelId }
    },
  })

  /** The last periodic scan can be 5 s old; its news arrive as status changes. */
  override refreshCloseBlocker(): Promise<void> { return this.deps.terminal.refreshActivity() }

  /** A running program would be killed. */
  override closeBlocker(): RpcError | null {
    try {
      this.requireIdle(false)
      return null
    } catch (err) {
      return err as RpcError
    }
  }

  protected override release(reason: DisposeReason): void {
    this.generation++
    for (const off of this.offs.splice(0)) off()
    // On shutdown the service saves every screen for the restore.
    const id = this.state.ptyId
    if (id && reason !== 'shutdown') this.closePty(id)
  }

  // ---- Internals ------------------------------------------------------------

  private requireIdle(discard: boolean | undefined): void {
    if (discard || !this.busy()) return
    const activity = this.state.activity
    const processName = activity.type === 'running' ? activity.processName : null
    throw new RpcError('dirty', `${processName ?? 'A process'} is running in ${this.record.title}`, { processName })
  }

  private write(data: string): void {
    const id = this.state.ptyId
    if (!id || this.state.status !== 'running') throw new RpcError('rejected', 'terminal-not-ready')
    this.deps.terminal.write(id, data)
  }

  /** The checkout this panel works in: its worktree, its opening cwd, the root. */
  private checkoutCwd(): string {
    const worktreeId = this.record.worktreeId
    const worktree = worktreeId ? this.kit.document.get().worktrees[worktreeId] : undefined
    const cwd = this.record.fields.cwd
    return worktree?.path ?? (typeof cwd === 'string' && cwd ? cwd : this.deps.root)
  }

  /** Records the checkout switch; the cwd of the old one goes. */
  private bind(worktreeId: string | null, cwd: string | undefined): void {
    this.kit.document.apply({
      kind: 'updatePanel',
      id: this.panelId,
      patch: { worktreeId, fields: { cwd: cwd ?? null } },
    })
    this.lastCwd = null
    this.save()
  }

  private closePty(id: string): void {
    try { this.deps.terminal.close(id) } catch (err) { this.kit.log.warn('closing terminal %s failed: %O', id, err) }
  }

  /** Spawns after any spawn in flight, replacing the current PTY. */
  private respawn(options: SpawnOptions): Promise<void> {
    const run = this.spawning.then(() => {
      if (options.continueFrom && (this.state.ptyId !== options.continueFrom || this.state.status !== 'exited')) return
      return this.spawn(options)
    })
    this.spawning = run.catch(() => {})
    return run
  }

  private async spawn(options: SpawnOptions): Promise<void> {
    if (this.disposed) return
    const generation = ++this.generation
    // A continuation lets the service transfer the old screen and grid;
    // otherwise close first because the new PTY reuses the panel's logs.
    const previous = this.state.ptyId
    this.command = false
    if (previous && previous !== options.continueFrom) this.closePty(previous)
    this.publish({ ptyId: null, status: 'starting', exitCode: null, error: null, activity: { type: 'idle' } })

    const base = this.checkoutCwd()
    const attempt = (cwd: string) => this.deps.terminal.spawn({
      ...(canvasGridOf(this.kit.document.get(), this.panelId) ?? INITIAL_GRID),
      cwd,
      panelId: this.panelId,
      ...(options.launch ? { launch: options.launch } : {}),
      ...(options.restore ? { restore: true } : {}),
      ...(options.continueFrom ? { continueFrom: options.continueFrom } : {}),
    })
    let cwd = options.cwd ?? base
    let result: Awaited<ReturnType<typeof attempt>>
    try {
      try {
        result = await attempt(cwd)
      } catch (err) {
        // A remembered cwd may be gone; the checkout is the fallback.
        if (cwd === base || isRpcError(err, 'untrusted')) throw err
        cwd = base
        result = await attempt(cwd)
      }
    } catch (err) {
      if (!this.disposed && generation === this.generation) {
        this.publish({ ptyId: options.continueFrom ?? null, status: 'failed', error: err instanceof Error ? err.message : String(err) })
      }
      return
    }
    if (this.disposed || generation !== this.generation) {
      this.closePty(result.id)
      return
    }
    this.shell = result.shell
    this.command = result.command === true
    this.publish({ ptyId: result.id, status: 'running', title: shellName(result.shell), cwd })
    this.rememberCwd(cwd)
    this.followStatus(this.deps.terminal.statuses()[result.id] ?? null)
  }

  private followStatus(status: TerminalStatus | null | undefined): void {
    if (!status) return
    const title = status.activity.type === 'running' ? status.activity.processName : shellName(this.shell || status.shell)
    this.publish({
      activity: status.activity,
      title,
      ...(status.cwd ? { cwd: status.cwd } : {}),
      ...(status.alive ? {} : { status: 'exited' as const, exitCode: status.exitCode, activity: { type: 'idle' as const } }),
    })
    if (status.cwd) this.rememberCwd(status.cwd)
    if (!status.alive && this.command && !this.disposed) {
      this.command = false
      void this.respawn({ cwd: this.lastCwd ?? undefined, continueFrom: status.id })
    }
  }

  private rememberCwd(cwd: string): void {
    if (cwd === this.lastCwd) return
    this.lastCwd = cwd
    this.save()
  }

  private save(): void {
    const value: TerminalPersisted = { cwd: this.lastCwd }
    this.persist(JSON.parse(JSON.stringify(value)) as Json)
  }
}
