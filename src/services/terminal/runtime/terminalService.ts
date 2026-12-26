// The terminal service: PTYs in the runtime, each with a headless screen that
// any number of viewers attach to. Output fans out to every viewer as a flow
// controlled byte stream; input from any viewer goes to the same PTY. The PTY
// has the grid of one viewer, its owner: the one that last typed or asked. A
// viewer with a grid of its own is shown the program at that grid instead
// (`./viewSizes`); one that never fitted has the PTY's. Activity
// and cwd are scanned here and published as statuses. Everything that
// runs a process asks `trust.requireTrusted()` first.

import { randomUUID } from 'node:crypto'
import { stat } from 'node:fs/promises'
import { RpcError } from '@kernel/rpc/contract'
import type { Logger } from '@kernel/log/contract'
import type { SliceValues } from '@kernel/settings/contract'
import type {
  AttachEnd,
  AttachParams,
  AttachEvent,
  FitParams,
  LaunchIntent,
  ReadResult,
  ScreenSnapshot,
  SpawnParams,
  SpawnResult,
  TerminalActivity,
  TerminalLink,
  TerminalLinksParams,
  TerminalStatus,
  TerminalStatusChange,
  TerminalStatuses,
  terminalSettings,
} from '../contract'
import { TERMINAL_RESTORE_LAUNCH, TERMINAL_SCROLLBACK } from '../contract'
import type {
  ActivityObserver,
  EnvContributor,
  ExitObserver,
  InputObserver,
  LaunchPlan,
  LaunchResolver,
  OutputObserver,
  SpawnInfo,
} from './extensions'
import type { HeadlessScreen } from './headlessScreen'
import { createViewSizes, VIEW_TIMING, type Grid, type ViewSizes, type ViewTiming, type ViewViewer } from './viewSizes'
import { activityForPid, atPrompt, countingScanner, systemScanner, type ProcessScanner } from './procScan'
import { resolveShell as resolveHostShell } from './shellResolver'
import { sanitizeEnv } from './loginEnv'
import { TerminalLog, isSafeLogKey, readSavedScreen, removeLogFiles } from './terminalLog'

// ---- Ports ------------------------------------------------------------------

/** The part of node-pty's IPty the service uses. */

/** How long shells get to end their jobs on shutdown before SIGKILL. */
const SHUTDOWN_GRACE_MS = 1_000
/** The exit code observers get for a terminal closed or never spawned. */
const CLOSED_EXIT_CODE = -1
/** Cate's terminal opens OSC 8 hyperlinks: this tells programs that check
 *  (supports-hyperlinks). The person's own env overrides it. */
export const TERMINAL_LINK_ENV: Readonly<Record<string, string>> = { FORCE_HYPERLINK: '1' }

export interface PtyProcess {
  readonly pid: number
  /** The name of the program in the PTY's foreground. */
  readonly process: string
  onData(listener: (data: string) => void): unknown
  onExit(listener: (e: { exitCode: number; signal?: number }) => void): unknown
  write(data: string): void
  resize(cols: number, rows: number): void
  kill(signal?: string): void
  pause(): void
  resume(): void
}

export type PtySpawner = (
  file: string,
  args: string[],
  options: { name: string; cols: number; rows: number; cwd: string; env: Record<string, string> },
) => PtyProcess | Promise<PtyProcess>

export type TerminalSettingValues = SliceValues<(typeof terminalSettings)['keys']>

export interface TerminalSettingsReader {
  getAll(): TerminalSettingValues
  subscribe(listener: (values: TerminalSettingValues) => void): () => void
}

export interface ResolvedShell {
  path: string
  args: string[]
  /** Shown in the terminal (a fallback shell was used). */
  notice?: string
}

export interface TerminalServiceDeps {
  /** Canonical workspace root, the default cwd. */
  root: string
  /** `dataPaths(dataDir).terminalLogs`. */
  logDir: string
  trust: { isTrusted(): boolean; requireTrusted(): void }
  settings: TerminalSettingsReader
  log: Logger
  /** The base env of every PTY (the daemon's login env). */
  env: () => Record<string, string | undefined>
  /** Validates a requested cwd against the workspace path scope; returns the
   *  path to use or throws. */
  resolveCwd?: (cwd: string) => string | Promise<string>
  spawnPty?: PtySpawner
  resolveShell?: (requested?: string) => ResolvedShell
  scanner?: ProcessScanner
  /** Someone is looking (a client with a viewer has the person's attention).
   *  Without attention, scans run at the unwatched cadence. Default: always. */
  attended?: () => boolean
  /** Counts work toward the runtime's perf counters (`activityScan`,
   *  `spawnPs`, `spawnLsof`). */
  countPerf?: (name: string) => void
  /** Signals a PTY's process group (POSIX). */
  signalGroup?: (pid: number, signal: NodeJS.Signals) => void
  /** How viewers of another size are kept up to date. */
  viewTiming?: ViewTiming
  /** A path in the output names a file: only then is it a link. */
  isFile?: (path: string) => Promise<boolean>
}

/** Where attach output goes; a kernel/rpc StreamSink fits. */
export interface ViewerSink {
  emit(event: AttachEvent): void
  /** False once the viewer is more than its window behind. */
  bytes(chunk: Uint8Array): boolean
  drain(): Promise<void>
  onInput(listener: (bytes: Uint8Array) => void): void
  end(result: AttachEnd): void
}

export interface TerminalService {
  spawn(params: SpawnParams): Promise<SpawnResult>
  write(id: string, data: string): void
  /** A viewer's grid; the PTY takes it when the viewer owns it. */
  fit(params: FitParams): void
  /** A viewer went off screen or came back; only one on screen counts as watching. */
  show(id: string, viewer: string, shown: boolean): void
  /** Returns the detach function. */
  attach(params: AttachParams, sink: ViewerSink): () => void
  kill(id: string): void
  close(id: string): void
  cwd(id: string): Promise<string | null>
  read(id: string, lines?: number): Promise<ReadResult>
  snapshot(id: string): Promise<ScreenSnapshot>
  links(params: TerminalLinksParams): Promise<TerminalLink[]>
  list(): TerminalStatus[]
  statuses(): TerminalStatuses
  onStatusChange(listener: (change: TerminalStatusChange) => void): () => void
  /** A live terminal with a foreground program other than its shell, among
   *  the terminals of panels not in `skipPanels`. */
  busy(skipPanels?: ReadonlySet<string>): boolean
  /** Runs the activity and cwd scans now. */
  scan(): Promise<void>
  /** Scans activity afresh, for a decision that must not rest on the last
   *  periodic scan: a program started since would go unseen. */
  refreshActivity(): Promise<void>

  registerEnvContributor(contributor: EnvContributor): () => void
  registerLaunchIntent(kind: string, resolver: LaunchResolver): () => void
  onOutput(observer: OutputObserver): () => void
  onInput(observer: InputObserver): () => void
  onExit(observer: ExitObserver): () => void
  onActivity(observer: ActivityObserver): () => void

  /** The workspace closes: saves every screen, hangs up every shell (its jobs
   *  too), then kills what is left. */
  shutdown(): Promise<void>
}

// ---- Implementation -----------------------------------------------------------

/** A viewer that stays behind this long is dropped and re-attaches. */
const VIEWER_LAG_MS = 5_000
/** Pause the PTY while the headless screen has this much unparsed. */
const SCREEN_BACKLOG_HIGH = 4 * 1024 * 1024
const RESTORED_MARKER = '\r\n\x1b[90m--- restored session ---\x1b[0m\r\n'
// Leave a crashed TUI's alternate buffer, mouse/focus reporting, bracketed
// paste and extended keyboard modes without clearing normal scrollback.
const SHELL_SCREEN_RESET = '\x1b[?1049l\x1b[!p\x1b>\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?2004l\x1b[?2026l\x1b[<u\x1b[>4;0m\r\n'

interface Viewer {
  id: string
  sink: ViewerSink
  /** The last `size` event sent, so each change is sent once. */
  told: string
  /** The grid it fitted; null while it has the PTY's. */
  size: Grid | null
  /** When it last fitted. */
  fitted: number
  /** It is shown a view of its own grid, not the PTY's output. */
  view: boolean
  scrollback: number
  /** On screen at its client, not kept ready behind another workspace or tab. */
  shown: boolean
  decoder: TextDecoder
  lagTimer: ReturnType<typeof setTimeout> | null
}

interface Term {
  id: string
  panelId: string | null
  pid: number
  shell: string
  pty: PtyProcess
  alive: boolean
  exitCode: number | null
  screen: HeadlessScreen
  log: TerminalLog | null
  viewers: Map<string, Viewer>
  /** The viewer whose grid the PTY has. */
  owner: Viewer | null
  /** Runs a command, not a shell. */
  command: boolean
  views: ViewSizes
  activity: TerminalActivity
  cwd: string | null
  pauses: Set<string>
  lastStatus: string
}

let loadedSpawn: PtySpawner | null = null

/** node-pty loads lazily, so a host without its native binary still serves
 *  files and git; only spawning a terminal fails. */
export async function nodePtySpawn(...args: Parameters<PtySpawner>): Promise<PtyProcess> {
  if (!loadedSpawn) {
    try {
      const mod = await import('node-pty')
      loadedSpawn = mod.spawn as unknown as PtySpawner
    } catch (err) {
      throw new Error(`Terminals are unavailable on this host: failed to load node-pty (${err instanceof Error ? err.message : String(err)})`)
    }
  }
  return loadedSpawn(...args)
}

function defaultResolveShell(requested?: string): ResolvedShell {
  const resolved = resolveHostShell(requested)
  const notice = resolved.fallback && requested ? `Shell "${requested}" unavailable; using ${resolved.path}\r\n` : undefined
  return { path: resolved.path, args: [], ...(notice ? { notice } : {}) }
}

async function defaultIsFile(path: string): Promise<boolean> {
  return (await stat(path).catch(() => null))?.isFile() ?? false
}

function defaultSignalGroup(pid: number, signal: NodeJS.Signals): void {
  if (process.platform === 'win32') return
  try { process.kill(-pid, signal) } catch { /* group gone */ }
}

const encoder = new TextEncoder()

function gone(id: string): RpcError {
  return new RpcError('gone', `No terminal ${id}`)
}

const closing = () => new RpcError('gone', 'This workspace is closing')

function validSize(n: unknown): n is number {
  return typeof n === 'number' && Number.isInteger(n) && n > 0 && n <= 2000
}

export function createTerminalService(deps: TerminalServiceDeps): TerminalService {
  const spawnPty = deps.spawnPty ?? nodePtySpawn
  const resolveShell = deps.resolveShell ?? defaultResolveShell
  const baseScanner = deps.scanner ?? systemScanner
  const scanner = deps.countPerf ? countingScanner(baseScanner, deps.countPerf) : baseScanner
  const attended = deps.attended ?? (() => true)
  const signalGroup = deps.signalGroup ?? defaultSignalGroup
  const log = deps.log

  const terms = new Map<string, Term>()
  const envContributors = new Set<EnvContributor>()
  const launchResolvers = new Map<string, LaunchResolver>([
    ['command', (params) => ({ command: params as LaunchPlan['command'] })],
    ['input', (params) => ({ input: (params as { text: string }).text })],
  ])
  const outputObservers = new Set<OutputObserver>()
  const inputObservers = new Set<InputObserver>()
  const exitObservers = new Set<ExitObserver>()
  const activityObservers = new Set<ActivityObserver>()
  const statusListeners = new Set<(change: TerminalStatusChange) => void>()
  let viewerSeq = 0
  let fitSeq = 0
  let stopped = false

  let settings = deps.settings.getAll()
  const stopSettings = deps.settings.subscribe((next) => {
    settings = next
  })

  const notify = <A extends unknown[]>(set: Set<(...args: A) => void>, ...args: A): void => {
    for (const fn of set) {
      try { fn(...args) } catch (err) { log.warn('terminal observer failed: %O', err) }
    }
  }

  // ---- Status ---------------------------------------------------------------

  const statusOf = (term: Term): TerminalStatus => ({
    id: term.id,
    panelId: term.panelId,
    pid: term.pid,
    shell: term.shell,
    alive: term.alive,
    exitCode: term.exitCode,
    activity: term.activity,
    cwd: term.cwd,
    viewers: term.viewers.size,
  })

  const emitStatus = (change: TerminalStatusChange): void => notify(statusListeners, change)

  const touch = (term: Term): void => {
    if (terms.get(term.id) !== term) return
    const status = statusOf(term)
    const key = JSON.stringify(status)
    if (key === term.lastStatus) return
    term.lastStatus = key
    emitStatus({ [term.id]: status })
  }

  // ---- Flow control and size ---------------------------------------------------

  const setPaused = (term: Term, reason: string, paused: boolean): void => {
    const before = term.pauses.size > 0
    if (paused) term.pauses.add(reason)
    else term.pauses.delete(reason)
    const after = term.pauses.size > 0
    if (before === after || !term.alive) return
    try {
      if (after) term.pty.pause()
      else term.pty.resume()
    } catch { /* pty gone */ }
  }

  const gridOf = (term: Term, viewer: Viewer): Grid => viewer.size ?? { cols: term.screen.cols, rows: term.screen.rows }

  const tell = (term: Term, viewer: Viewer): void => {
    const { cols, rows } = gridOf(term, viewer)
    const told = `${cols}x${rows}`
    if (viewer.told === told) return
    viewer.told = told
    viewer.sink.emit({ kind: 'size', cols, rows })
  }

  /** Brings every viewer to what it is shown now: the PTY's output, or a view
   *  of its own grid. */
  const sync = (term: Term): void => {
    for (const viewer of term.viewers.values()) {
      const view = !!viewer.size && (viewer.size.cols !== term.screen.cols || viewer.size.rows !== term.screen.rows)
      tell(term, viewer)
      if (viewer.view && !view) {
        // Back to the PTY's output: its screen as it is now, then what follows.
        const capture = term.screen.capture(viewer.scrollback)
        sendTo(term, viewer, encoder.encode(`\x1bc${capture.screen}${capture.pending.join('')}`))
      }
      viewer.view = view
    }
    term.views.changed()
  }

  const resize = (term: Term, { cols, rows }: Grid): void => {
    if (cols === term.screen.cols && rows === term.screen.rows) return
    term.views.abort()
    term.screen.resize(cols, rows)
    try { term.pty.resize(cols, rows) } catch { /* pty gone */ }
  }

  /** The PTY takes this viewer's grid and keeps it until another owns it. */
  const own = (term: Term, viewer: Viewer): void => {
    term.owner = viewer
    resize(term, viewer.size!)
    sync(term)
  }

  /** The owner left or went off screen: the one that fitted last takes over,
   *  if any is on screen. */
  const succeed = (term: Term): void => {
    let next: Viewer | null = null
    for (const v of term.viewers.values()) {
      if (v !== term.owner && v.size && v.shown && (!next || v.fitted > next.fitted)) next = v
    }
    if (next) own(term, next)
    else if (term.owner && !term.viewers.has(term.owner.id)) term.owner = null
  }

  const viewOf = (v: Viewer): ViewViewer => ({
    id: v.id,
    size: v.size!,
    shown: v.shown,
    scrollback: v.scrollback,
    send: (data: string) => v.sink.bytes(encoder.encode(data)),
    drain: () => v.sink.drain(),
  })

  const viewHost = (term: () => Term) => ({
    get screen() { return term().screen },
    viewers: () => [...term().viewers.values()].filter((v) => v.view).map(viewOf),
    program: () => {
      const { pty, shell, command } = term()
      let name: string
      try { name = pty.process } catch { return null }
      const base = (path: string) => path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1).replace(/^-/, '')
      return !command && base(name) === base(shell) ? null : base(name)
    },
    resizePty: (cols: number, rows: number) => {
      try { term().pty.resize(cols, rows) } catch { /* pty gone */ }
    },
    reply: (data: string) => {
      try { term().pty.write(data) } catch { /* pty gone */ }
    },
    deliver: (data: string) => deliver(term(), data),
  })

  const dropViewer = (term: Term, viewer: Viewer): void => {
    if (term.viewers.get(viewer.id) !== viewer) return
    term.viewers.delete(viewer.id)
    if (viewer.lagTimer) clearTimeout(viewer.lagTimer)
    setPaused(term, `viewer:${viewer.id}`, false)
    if (term.owner === viewer) succeed(term)
    term.views.changed()
    syncTimers()
    touch(term)
  }

  const sendTo = (term: Term, viewer: Viewer, chunk: Uint8Array): void => {
    if (viewer.sink.bytes(chunk) || viewer.lagTimer) return
    // Behind: hold the PTY until this viewer catches up, or drop it.
    setPaused(term, `viewer:${viewer.id}`, true)
    viewer.lagTimer = setTimeout(() => {
      viewer.lagTimer = null
      if (term.viewers.get(viewer.id) !== viewer) return
      dropViewer(term, viewer)
      viewer.sink.end({ reason: 'lagged' })
    }, VIEWER_LAG_MS)
    void viewer.sink.drain().then(() => {
      if (viewer.lagTimer) clearTimeout(viewer.lagTimer)
      viewer.lagTimer = null
      setPaused(term, `viewer:${viewer.id}`, false)
    })
  }

  /** Output as the PTY's screen, its log and its viewers take it. */
  const deliver = (term: Term, data: string): void => {
    term.screen.write(data)
    term.log?.append(data)
    if (term.viewers.size > 0) {
      const chunk = encoder.encode(data)
      for (const viewer of [...term.viewers.values()]) if (!viewer.view) sendTo(term, viewer, chunk)
    }
    if (term.screen.backlog > SCREEN_BACKLOG_HIGH && !term.pauses.has('screen')) {
      setPaused(term, 'screen', true)
      void term.screen.settled().then(() => setPaused(term, 'screen', false))
    }
  }

  /** Output from the PTY, or text the service shows (a notice, a restore). */
  const output = (term: Term, data: string, fromPty: boolean): void => {
    if (fromPty) io++
    if (!fromPty || !term.views.output(data)) deliver(term, data)
    if (fromPty) notify(outputObservers, term.id, data)
  }

  /** What a terminal sends by itself (focus and mouse movement reports,
   *  answers to queries) is not someone typing. */
  const REPORT = /^\x1b(?:\[[IO]$|\[\??\d+;\d+R$|\[[?>][\d;]*c$|\[\?[\d;]+\$y$|\[<(?:3[2-9]|[4-5]\d);\d+;\d+[Mm]$|\]|P)/

  /** Input from a viewer or the API, on its way to the PTY. */
  const input = (term: Term, data: string, viewer?: Viewer): boolean => {
    if (!REPORT.test(data)) {
      term.views.input()
      if (viewer?.size && term.owner !== viewer) own(term, viewer)
    }
    try { term.pty.write(data) } catch { return false /* closed between exit and write */ }
    io++
    notify(inputObservers, term.id, data)
    return true
  }

  // ---- Scans ------------------------------------------------------------------------

  let scanTimer: ReturnType<typeof setInterval> | null = null
  let ticks = 0
  let scanning: Promise<void> | null = null
  let refreshing: Promise<void> | null = null
  /** Counts terminal reads and writes. What runs in a terminal, and where,
   *  can only have changed since a scan when this has. */
  let io = 1
  let scannedIo = 0
  let cwdIo = 0
  /** The last scan found nothing but shells at their prompt. */
  let onlyPrompts = false

  const liveTerms = (): Term[] => [...terms.values()].filter((t) => t.alive)

  const scanActivity = async (withCwd: boolean): Promise<void> => {
    const live = liveTerms()
    if (live.length === 0) return
    deps.countPerf?.('activityScan')
    scannedIo = io
    if (withCwd) cwdIo = io
    const tree = await scanner.tree()
    onlyPrompts = live.every((term) => atPrompt(term.pid, tree))
    for (const term of live) {
      if (!term.alive) continue
      term.activity = activityForPid(term.pid, tree)
      notify(activityObservers, { terminalId: term.id, panelId: term.panelId, pid: term.pid, activity: term.activity, readsInput: term.screen.readsInput, tree })
    }
    if (withCwd && scanner.cwds) {
      const byPid = await scanner.cwds(live.map((t) => t.pid)).catch(() => new Map<number, string>())
      for (const term of live) {
        const cwd = byPid.get(term.pid)
        if (cwd) term.cwd = cwd
      }
    } else if (withCwd) {
      await Promise.all(live.map(async (term) => {
        const cwd = await scanner.cwd(term.pid).catch(() => null)
        if (cwd) term.cwd = cwd
      }))
    }
    for (const term of live) touch(term)
  }

  const runScan = async (withCwd: boolean): Promise<void> => {
    if (scanning) return
    scanning = scanActivity(withCwd).catch((err) => { log.debug('terminal scan failed: %O', err) })
    await scanning
    scanning = null
  }

  // A scan under way may have read the processes already, so a fresh one
  // follows it; callers that wait meanwhile share that one.
  const refreshActivity = (): Promise<void> => {
    refreshing ??= (async () => {
      while (scanning) await scanning
      refreshing = null
      await runScan(false)
    })()
    return refreshing
  }

  // Watched terminals scan every second after any terminal I/O (a program
  // starting or exiting reads or writes), and every 5 s regardless; cwd every
  // 5 s. With nobody watching (no viewer on screen, or no client has the
  // person's attention), activity every 5 s and no cwd. While every terminal
  // is a shell at its prompt, nothing changes without I/O: then only every 30 s.
  const tick = (): void => {
    ticks++
    const watched = attended() && liveTerms().some((t) => [...t.viewers.values()].some((v) => v.shown))
    const changed = io !== scannedIo
    const slow = ticks % 5 === 0 && (changed || !onlyPrompts || (watched && io !== cwdIo) || ticks % 30 === 0)
    if ((watched && changed) || slow) void runScan(watched && slow)
  }

  const syncTimers = (): void => {
    const anyLive = liveTerms().length > 0
    if (anyLive && !scanTimer) {
      scanTimer = setInterval(tick, 1000)
      scanTimer.unref?.()
    } else if (!anyLive && scanTimer) {
      clearInterval(scanTimer)
      scanTimer = null
    }
  }

  // ---- Lifecycle ------------------------------------------------------------------------

  const saveScreen = (term: Term): void => {
    if (!term.log) return
    const capture = term.screen.capture()
    term.log.writeScrollbackSync(capture.screen + capture.pending.join(''))
  }

  /** Ends a terminal once, whichever comes first: its PTY exits, it is
   *  closed. Viewers get the exit and exit observers are told. */
  const endTerminal = (term: Term, exitCode: number): void => {
    if (!term.alive) return
    term.alive = false
    term.exitCode = exitCode
    term.activity = { type: 'idle' }
    term.pauses.clear()
    term.views.flush()
    for (const viewer of [...term.viewers.values()]) {
      if (viewer.lagTimer) clearTimeout(viewer.lagTimer)
      const finish = () => {
        viewer.sink.emit({ kind: 'exit', code: exitCode })
        viewer.sink.end({ reason: 'exit', exitCode })
      }
      // A view of another width gets what the program left first.
      if (viewer.view) {
        const last = viewOf(viewer)
        void term.screen.settled().then(() => {
          term.views.finish(last)
          finish()
        })
      } else finish()
    }
    term.viewers.clear()
    term.owner = null
    term.views.dispose()
    saveScreen(term)
    term.log?.dispose()
    term.log = null
    syncTimers()
    touch(term)
    notify(exitObservers, term.id, exitCode)
  }

  const get = (id: string): Term => {
    const term = terms.get(id)
    if (!term) throw gone(id)
    return term
  }

  const killPty = (term: Term): void => {
    if (!term.alive) return
    signalGroup(term.pid, 'SIGTERM')
    try { term.pty.kill() } catch { /* already dead */ }
  }

  const resolveLaunch = async (launch: LaunchIntent, cwd: string, panelId: string | null): Promise<LaunchPlan> => {
    const resolver = launchResolvers.get(launch.kind)
    // A restore nobody resolves is the plain shell.
    if (!resolver && launch.kind === TERMINAL_RESTORE_LAUNCH.kind) return {}
    if (!resolver) throw new RpcError('rejected', `Unknown launch intent "${launch.kind}"`)
    const plan = await resolver(launch.params, { cwd, panelId })
    const command = plan.command
    if (command && (typeof command.executable !== 'string' || !command.executable || !Array.isArray(command.args))) {
      throw new RpcError('rejected', 'Invalid launch command')
    }
    return plan
  }

  const spawnWithEnv = async (
    id: string,
    panelId: string | null,
    cwd: string,
    params: SpawnParams,
    executable: string,
    args: readonly string[],
    launchEnv?: Record<string, string>,
  ): Promise<PtyProcess> => {
    let env = { ...TERMINAL_LINK_ENV, ...sanitizeEnv(deps.env()) }
    for (const contribute of envContributors) {
      const info: SpawnInfo = { terminalId: id, panelId, cwd, launch: params.launch ?? null, executable, args, env, ...(params.continueFrom ? { continueFrom: params.continueFrom } : {}) }
      try {
        const patch = await contribute(info)
        if (patch) env = { ...env, ...patch }
      } catch (err) {
        log.warn('terminal env contributor failed: %O', err)
      }
    }
    // Launch configuration is authoritative and cannot fail open through a contributor.
    if (launchEnv) env = { ...env, ...launchEnv }
    // Trust may have been revoked, or the service shut down, while
    // contributors ran.
    deps.trust.requireTrusted()
    if (stopped) throw closing()
    return spawnPty(executable, [...args], { name: 'xterm-256color', cols: params.cols, rows: params.rows, cwd, env })
  }

  const service: TerminalService = {
    async spawn(params) {
      deps.trust.requireTrusted()
      if (!validSize(params?.cols) || !validSize(params?.rows)) throw new RpcError('rejected', 'Invalid terminal size')
      const panelId = params.panelId || null
      const cwd = params.cwd ? await (deps.resolveCwd ? deps.resolveCwd(params.cwd) : params.cwd) : deps.root
      const plan = params.launch ? await resolveLaunch(params.launch, cwd, panelId) : {}
      let continued = ''
      if (params.continueFrom) {
        const previous = get(params.continueFrom)
        if (previous.alive || previous.panelId !== panelId) throw new RpcError('rejected', 'Only an exited PTY of the same panel can be continued')
        const capture = previous.screen.capture()
        continued = capture.screen + capture.pending.join('')
        params = { ...params, cols: capture.cols, rows: capture.rows }
      }
      const shell = plan.command ? null : resolveShell(params.shell || settings.defaultShellPath || undefined)
      const executable = plan.command?.executable ?? shell!.path
      const args = plan.command?.args ?? shell!.args
      const id = randomUUID()
      const { HeadlessScreen } = await import('./headlessScreen')

      // From here the env contributors know the terminal: a spawn that fails
      // ends it for them like an exit.
      let pty: PtyProcess
      try {
        pty = await spawnWithEnv(id, panelId, cwd, params, executable, args, plan.env)
        // Shut down while node-pty loaded: nobody would end this one.
        if (stopped) {
          pty.kill()
          throw closing()
        }
      } catch (err) {
        notify(exitObservers, id, CLOSED_EXIT_CODE)
        throw err
      }
      if (params.continueFrom) service.close(params.continueFrom)
      const logKey = panelId ?? id
      const term: Term = {
        owner: null,
        command: !!plan.command,
        views: createViewSizes(viewHost(() => term), deps.viewTiming ?? VIEW_TIMING),
        id,
        panelId,
        pid: pty.pid,
        shell: executable,
        pty,
        alive: true,
        exitCode: null,
        screen: new HeadlessScreen(params.cols, params.rows, TERMINAL_SCROLLBACK),
        log: null,
        viewers: new Map(),
        activity: { type: 'idle' },
        cwd,
        pauses: new Set(),
        lastStatus: '',
      }
      terms.set(id, term)

      let restored = ''
      if (isSafeLogKey(logKey)) {
        if (params.restore && panelId) restored = readSavedScreen(deps.logDir, logKey)
        removeLogFiles(deps.logDir, logKey)
        try {
          term.log = new TerminalLog(deps.logDir, logKey)
        } catch (err) {
          log.warn('terminal log unavailable: %O', err)
        }
      }
      if (continued) {
        output(term, continued + SHELL_SCREEN_RESET, false)
      } else if (restored) {
        // The saved screen belongs to the old process. A fresh shell must
        // not inherit its mouse/focus reporting or other TUI input modes.
        output(term, restored + SHELL_SCREEN_RESET + RESTORED_MARKER, false)
      }
      if (shell?.notice) output(term, shell.notice, false)

      pty.onData((data) => { if (term.alive) output(term, data, true) })
      pty.onExit(({ exitCode }) => endTerminal(term, exitCode))
      if (plan.input) pty.write(plan.input + '\r')

      syncTimers()
      touch(term)
      return { id, pid: pty.pid, shell: executable, ...(plan.command ? { command: true } : {}) }
    },

    write(id, data) {
      deps.trust.requireTrusted()
      const term = get(id)
      if (!term.alive || typeof data !== 'string' || !data) return
      input(term, data)
    },

    fit(params) {
      const term = get(params.id)
      if (!validSize(params.cols) || !validSize(params.rows)) throw new RpcError('rejected', 'Invalid terminal size')
      const viewer = term.viewers.get(params.viewer)
      if (!term.alive || !viewer) return
      viewer.size = { cols: params.cols, rows: params.rows }
      viewer.fitted = ++fitSeq
      const owner = term.owner
      if (params.take || !owner || owner === viewer || !owner.shown) own(term, viewer)
      else sync(term)
    },

    show(id, viewerId, shown) {
      const term = terms.get(id)
      const viewer = term?.viewers.get(viewerId)
      if (!term || !viewer) return
      viewer.shown = shown === true
      if (!viewer.shown && term.owner === viewer) succeed(term)
      term.views.changed()
    },

    attach(params, sink) {
      const term = get(params.id)
      const viewer: Viewer = {
        id: `v${++viewerSeq}`,
        sink,
        told: '',
        size: null,
        fitted: 0,
        view: false,
        scrollback: Number.isInteger(params.scrollback) && params.scrollback! >= 0 ? params.scrollback! : TERMINAL_SCROLLBACK,
        shown: true,
        decoder: new TextDecoder(),
        lagTimer: null,
      }
      // A live PTY: the viewer joins and is told the grid before the
      // screen comes.
      if (term.alive) {
        term.viewers.set(viewer.id, viewer)
        tell(term, viewer)
      }
      // Screen, then what is written but not yet in it, then live output:
      // all synchronous, so nothing falls between.
      const scrollback = Number.isInteger(params.scrollback) && params.scrollback! >= 0 ? params.scrollback : undefined
      const capture = term.screen.capture(scrollback)
      sink.emit({ kind: 'screen', viewer: viewer.id, data: capture.screen, cols: capture.cols, rows: capture.rows })
      for (const chunk of capture.pending) sink.bytes(encoder.encode(chunk))
      if (!term.alive) {
        sink.emit({ kind: 'exit', code: term.exitCode ?? 0 })
        sink.end({ reason: 'exit', ...(term.exitCode !== null ? { exitCode: term.exitCode } : {}) })
        return () => {}
      }
      sink.onInput((bytes) => {
        if (!term.alive || !deps.trust.isTrusted()) return
        const data = viewer.decoder.decode(bytes, { stream: true })
        if (data) input(term, data, viewer)
      })
      syncTimers()
      touch(term)
      return () => dropViewer(term, viewer)
    },

    kill(id) {
      killPty(get(id))
    },

    close(id) {
      const term = terms.get(id)
      if (!term) return
      killPty(term)
      term.views.dispose()
      for (const viewer of [...term.viewers.values()]) {
        dropViewer(term, viewer)
        viewer.sink.end({ reason: 'closed' })
      }
      terms.delete(id)
      // Its log files go below, so nothing to save.
      term.log?.dispose()
      term.log = null
      endTerminal(term, CLOSED_EXIT_CODE)
      term.screen.dispose()
      const key = term.panelId ?? term.id
      if (isSafeLogKey(key)) removeLogFiles(deps.logDir, key)
      syncTimers()
      emitStatus({ [id]: null })
    },

    async cwd(id) {
      const term = get(id)
      if (!term.alive) return term.cwd
      const cwd = await scanner.cwd(term.pid).catch(() => null)
      if (cwd && cwd !== term.cwd) {
        term.cwd = cwd
        touch(term)
      }
      return cwd ?? term.cwd
    },

    async read(id, lines) {
      const term = get(id)
      await term.screen.settled()
      return term.screen.read(lines)
    },

    async snapshot(id) {
      const term = get(id)
      await term.screen.settled()
      const capture = term.screen.capture()
      return { data: capture.screen + capture.pending.join(''), cols: capture.cols, rows: capture.rows }
    },

    async links({ id, row, text }) {
      const term = get(id)
      await term.screen.settled()
      return term.screen.links({ row, text }, term.cwd ?? deps.root, deps.isFile ?? defaultIsFile)
    },

    list: () => [...terms.values()].map(statusOf),

    statuses: () => Object.fromEntries([...terms.values()].map((t) => [t.id, statusOf(t)])),

    onStatusChange(listener) {
      statusListeners.add(listener)
      return () => statusListeners.delete(listener)
    },

    busy: (skipPanels) => liveTerms().some((t) => t.activity.type === 'running' && !(t.panelId && skipPanels?.has(t.panelId))),

    scan: () => runScan(true),
    refreshActivity,

    registerEnvContributor(contributor) {
      envContributors.add(contributor)
      return () => envContributors.delete(contributor)
    },

    registerLaunchIntent(kind, resolver) {
      if (launchResolvers.has(kind)) throw new Error(`Launch intent "${kind}" is already registered`)
      launchResolvers.set(kind, resolver)
      return () => { if (launchResolvers.get(kind) === resolver) launchResolvers.delete(kind) }
    },

    onOutput(observer) {
      outputObservers.add(observer)
      return () => outputObservers.delete(observer)
    },

    onInput(observer) {
      inputObservers.add(observer)
      return () => inputObservers.delete(observer)
    },

    onExit(observer) {
      exitObservers.add(observer)
      return () => exitObservers.delete(observer)
    },

    onActivity(observer) {
      activityObservers.add(observer)
      return () => activityObservers.delete(observer)
    },

    async shutdown() {
      stopped = true
      stopSettings()
      if (scanTimer) clearInterval(scanTimer)
      scanTimer = null
      const live = [...terms.values()].filter((term) => term.alive)
      // Hang up like a closing window: the shell passes SIGHUP to its jobs,
      // background ones included (they have process groups of their own).
      for (const term of live) {
        term.views.flush()
        term.views.dispose()
        saveScreen(term)
        try { term.pty.kill() } catch { /* already dead */ }
      }
      const deadline = Date.now() + SHUTDOWN_GRACE_MS
      while (live.some((term) => term.alive) && Date.now() < deadline) await new Promise((r) => setTimeout(r, 25))
      // Whatever ignored the hangup.
      for (const term of live) {
        if (term.alive) signalGroup(term.pid, 'SIGKILL')
        term.alive = false
      }
      for (const term of terms.values()) {
        term.log?.dispose()
        term.log = null
      }
    },
  }
  return service
}
