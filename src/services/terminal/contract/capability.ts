import { channelStream, defineCapability, method, stream, type DeviceKind } from '@kernel/rpc/contract'
import type { TerminalLink, TerminalLinksParams } from './links'

export type TerminalActivity =
  | { type: 'idle' }
  | { type: 'running'; processName: string }

/** A command to run at spawn, resolved in the runtime by the resolver
 *  registered for `kind`. Built in: `command` (`{ executable, args }`, run in
 *  place of the shell) and `input` (`{ text }`, typed into the shell once it
 *  starts). Other modules (agents, T3) register their own kinds. */
export interface LaunchIntent {
  kind: string
  params?: unknown
}

/** The launch a restored terminal panel spawns with: whatever another module
 *  resolves for the panel (agents types back the session it ran), else the
 *  plain shell. */
export const TERMINAL_RESTORE_LAUNCH: LaunchIntent = { kind: 'terminal.restore' }

export interface SpawnParams {
  cols: number
  rows: number
  /** Absolute; defaults to the workspace root. */
  cwd?: string
  /** Overrides the `defaultShellPath` setting. */
  shell?: string
  /** The panel the terminal belongs to: names its CLI token and its log. */
  panelId?: string
  launch?: LaunchIntent
  /** Shows the panel's saved screen above the new shell. */
  restore?: boolean
  /** Continue an exited PTY's screen and grid in a fresh process. */
  continueFrom?: string
}

export interface SpawnResult {
  id: string
  pid: number
  /** The executable that runs: the resolved shell or the launch command. */
  shell: string
  /** A one-shot command rather than an interactive shell. */
  command?: boolean
}

export interface TerminalStatus {
  id: string
  panelId: string | null
  pid: number
  shell: string
  alive: boolean
  exitCode: number | null
  activity: TerminalActivity
  cwd: string | null
  viewers: number
}

export type TerminalStatuses = Record<string, TerminalStatus>
/** A removed terminal is `null`. */
export type TerminalStatusChange = Record<string, TerminalStatus | null>

export interface AttachParams {
  id: string
  /** The most scrollback lines the screen carries: a viewer that keeps
   *  fewer asks for no more. Default: all of it. */
  scrollback?: number
}

/** The device of the viewer a PTY is sized for. */
export interface TerminalHolder {
  name: string
  kind: DeviceKind
}

/** An attach starts with `size` (a live PTY only) and the serialized screen;
 *  live output follows as binary chunks (UTF-8) with nothing lost or repeated
 *  between. `size` comes again on every change of the PTY's grid (the output
 *  after it is at that grid) or of its holder, the viewer it is sized for:
 *  `holder` is another viewer's device, `mine` says it is this one. */
export type AttachEvent =
  | { kind: 'screen'; viewer: string; data: string; cols: number; rows: number; holder: TerminalHolder | null; mine: boolean }
  | { kind: 'size'; cols: number; rows: number; holder: TerminalHolder | null; mine: boolean }
  | { kind: 'exit'; code: number }

/** Why an attach ended. `lagged`: the viewer fell too far behind and was
 *  dropped; attach again for a fresh screen. */
export interface AttachEnd {
  reason: 'exit' | 'closed' | 'lagged'
  exitCode?: number
}

/** Sizes the PTY to a viewer's grid and makes that viewer its holder. Ignored
 *  while another viewer on screen holds it, unless `take`. */
export interface FitParams {
  id: string
  viewer: string
  take?: boolean
  cols: number
  rows: number
}

export interface ReadResult {
  /** The alternate screen is active (a full-screen program runs). */
  alt: boolean
  text: string
}

export interface ScreenSnapshot {
  data: string
  cols: number
  rows: number
}

export const processCapability = defineCapability('process', {
  methods: {
    spawn: method<SpawnParams, SpawnResult>({ mutates: true }),
    fit: method<FitParams, void>(),
    /** Whether a viewer is on screen. One that is not still gets the output. */
    show: method<{ id: string; viewer: string; shown: boolean }, void>(),
    /** Kills the PTY; the screen stays readable until `close`. */
    kill: method<{ id: string }, void>({ mutates: true }),
    /** Kills the PTY and forgets the terminal and its log. */
    close: method<{ id: string }, void>({ mutates: true }),
    cwd: method<{ id: string }, string | null>(),
    /** Screen and scrollback as text, the last `lines` lines when given. */
    read: method<{ id: string; lines?: number }, ReadResult>(),
    snapshot: method<{ id: string }, ScreenSnapshot>(),
    /** The links on a row of the screen (see `./links`). */
    links: method<TerminalLinksParams, TerminalLink[]>(),
    list: method<void, TerminalStatus[]>(),
  },
  streams: {
    attach: stream<AttachParams, AttachEvent, AttachEnd>({ bytes: true }),
    statuses: channelStream<void, TerminalStatuses, TerminalStatusChange>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface WorkspaceCapabilityRegistry {
    process: typeof processCapability
  }
}
