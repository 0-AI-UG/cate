// A panel's xterm with the stream that feeds it. A view takes it on mount and
// parks it on unmount (another workspace or tab, a canvas node out of sight):
// parked, it is off the page but still written to, so the next view of the
// panel shows it at once instead of building an xterm and replaying the
// scrollback. The session still owns the terminal; dropping a parked one only
// costs that replay.

import { documentStoreFor } from '@client/document'
import { bindTerminal, type BindTerminalOptions, type ProcessProxy, type TerminalBinding } from '@services/terminal/client'
import { TERMINAL_SCROLLBACK, type TerminalHolder, type TerminalLink, TerminalLinksParams } from '@services/terminal/contract'
import type { Grid } from './grid'
import type { TerminalXterm } from './xterm'

/** The most terminals parked at once; the one parked longest goes first. */
const MAX_PARKED = 32
/** How long a parked terminal is kept. It costs memory and its output's parsing. */
export const PARKED_MS = 5 * 60_000

type Process = ProcessProxy & { links(params: TerminalLinksParams): Promise<TerminalLink[]> }

export interface TerminalSource {
  ptyId: string
  process: Process
}

export interface LiveTerminal {
  readonly xterm: TerminalXterm
  /** Streams `source` into the xterm for the view that shows it, keeping the
   *  stream it has when it is the same one; null for none. `onSettled` says
   *  whether the terminal has its size: only then is it worth showing. */
  bind(source: TerminalSource | null, onSize: NonNullable<BindTerminalOptions['onSize']>, onHeld: NonNullable<BindTerminalOptions['onHeld']>, onSettled: (settled: boolean) => void): TerminalBinding | null
  /** Whether any of the view can be seen: a mounted one may be panned away or
   *  behind a maximized pane. In view until said otherwise. */
  setInView(inView: boolean): void
}

class Live implements LiveTerminal {
  readonly xterm: TerminalXterm
  private source: TerminalSource | null = null
  private binding: TerminalBinding | null = null
  private size: Grid | null = null
  private onSize: ((size: Grid) => void) | null = null
  /** The stream is over; a later view starts a new one. */
  ended = false
  private held: TerminalHolder | null = null
  private onHeld: ((holder: TerminalHolder | null) => void) | null = null
  /** Kept while nothing streams: a restart shows the old screen until the new one. */
  private settled = false
  private onSettled: ((settled: boolean) => void) | null = null
  onEnd: (() => void) | null = null
  /** A view has it on the page. */
  private viewed = false
  private inView = true

  constructor(build: (bound: () => TerminalSource | null) => TerminalXterm) {
    this.xterm = build(() => this.source)
    document.addEventListener('visibilitychange', this.look)
  }

  /** Another screen may have the terminal while nobody can see it here: its
   *  view is gone or out of view, or the window is minimized or covered. */
  private readonly look = (): void => { this.binding?.show(this.viewed && this.inView && document.visibilityState !== 'hidden') }

  setInView(inView: boolean): void {
    this.inView = inView
    this.look()
  }

  bind(source: TerminalSource | null, onSize: (size: Grid) => void, onHeld: (holder: TerminalHolder | null) => void, onSettled: (settled: boolean) => void): TerminalBinding | null {
    const now = this.source
    this.viewed = true
    this.onSize = onSize
    this.onHeld = onHeld
    this.onSettled = onSettled
    onSettled(this.settled)
    if (this.binding && now && source && now.ptyId === source.ptyId && now.process === source.process) {
      if (this.size) onSize(this.size)
      onHeld(this.held)
      this.look()
      return this.binding
    }
    this.unbind()
    if (!source) return null
    this.source = source
    this.ended = false
    this.binding = bindTerminal({
      terminal: this.xterm.terminal,
      process: source.process,
      id: source.ptyId,
      scrollback: TERMINAL_SCROLLBACK,
      onSize: (size) => {
        this.size = size
        if (this.onSize) this.onSize(size)
        else this.xterm.terminal.resize(size.cols, size.rows)
      },
      onHeld: (holder) => {
        this.held = holder
        this.onHeld?.(holder)
      },
      onSettled: (settled) => {
        const tell = () => {
          this.settled = settled
          this.onSettled?.(settled)
        }
        this.xterm.whenDrawn(settled ? tell : null)
        if (!settled) tell()
      },
      onEnd: () => {
        this.ended = true
        this.onEnd?.()
      },
    })
    this.look()
    return this.binding
  }

  /** Off the page, still written to. */
  detach(): void {
    this.onSize = null
    this.onHeld = null
    this.onSettled = null
    this.xterm.detach()
    this.viewed = false
    this.inView = true
    this.look()
    // The next view says what it holds: the panel may have another size by then.
    this.binding?.want(null)
  }

  get streaming(): boolean { return this.binding !== null && !this.ended }

  dispose(): void {
    this.onEnd = null
    document.removeEventListener('visibilitychange', this.look)
    this.unbind()
    this.xterm.dispose()
  }

  private unbind(): void {
    this.binding?.dispose()
    this.binding = null
    this.source = null
    this.size = null
    this.held = null
  }
}

const parked = new Map<string, { live: Live; timer: ReturnType<typeof setTimeout> }>()
const keyOf = (workspaceId: string, panelId: string) => `${workspaceId}\u0000${panelId}`

function unpark(key: string): Live | null {
  const entry = parked.get(key)
  if (!entry) return null
  parked.delete(key)
  clearTimeout(entry.timer)
  entry.live.onEnd = null
  return entry.live
}

const drop = (key: string): void => { unpark(key)?.dispose() }

/** The panel's parked terminal, else a new one around the xterm `build`
 *  makes (`bound` tells what it streams now). */
export function takeTerminal(workspaceId: string, panelId: string, build: (bound: () => TerminalSource | null) => TerminalXterm): LiveTerminal {
  return unpark(keyOf(workspaceId, panelId)) ?? new Live(build)
}

/** The view that took `live` is gone. Keeps it for the panel's next view
 *  while its PTY streams and the panel exists. */
export function parkTerminal(workspaceId: string, panelId: string, live: LiveTerminal): void {
  if (!(live instanceof Live)) return
  const key = keyOf(workspaceId, panelId)
  drop(key)
  if (!live.streaming || !documentStoreFor(workspaceId)?.getSnapshot().panels[panelId]) {
    live.dispose()
    return
  }
  live.detach()
  live.onEnd = () => drop(key)
  parked.set(key, { live, timer: setTimeout(() => drop(key), PARKED_MS) })
  if (parked.size > MAX_PARKED) drop(parked.keys().next().value!)
}
