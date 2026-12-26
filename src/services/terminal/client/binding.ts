// Binds an xterm to a runtime terminal: attach, write the serialized screen,
// then the live output, and send keystrokes, visibility and fits back. The
// view owns everything else (links, search, keymaps, clipboard, rendering).
// Output is acknowledged once xterm has parsed it, so a slow view slows the
// stream instead of piling bytes up in memory.

import type { CapabilityProxy, Subscription } from '@kernel/rpc/contract'
import type { AttachEnd, AttachEvent, processCapability } from '../contract'

// xterm 5.5 keeps a UTF-32 scratch buffer sized to its largest write. Bound
// each parser input so a large attach snapshot doesn't permanently grow it.
const WRITE_CHUNK_SIZE = 16 * 1024

function writeTerminal(terminal: XtermLike, data: string | Uint8Array, callback?: () => void): void {
  if (data.length === 0) {
    terminal.write(data, callback)
    return
  }
  for (let offset = 0; offset < data.length; offset += WRITE_CHUNK_SIZE) {
    const end = offset + WRITE_CHUNK_SIZE
    const chunk = typeof data === 'string' ? data.slice(offset, end) : data.subarray(offset, end)
    terminal.write(chunk, end >= data.length ? callback : undefined)
  }
}

interface Disposable { dispose(): void }

/** The part of an xterm `Terminal` the binding uses (browser or headless). */
export interface XtermLike {
  write(data: string | Uint8Array, callback?: () => void): void
  reset(): void
  onData(listener: (data: string) => void): Disposable
  onBinary?(listener: (data: string) => void): Disposable
}

export type ProcessProxy = Pick<CapabilityProxy<typeof processCapability>, 'attach' | 'fit' | 'show'>

export interface BindTerminalOptions {
  terminal: XtermLike
  process: ProcessProxy
  /** The runtime terminal id. */
  id: string
  /** The most scrollback lines this view keeps; the attach's screen carries
   *  no more. Default: all of it. */
  scrollback?: number
  /** The grid the output is for (this view's once it fitted one, else the
   *  PTY's): before the screen is written, and on every change. */
  onSize?: (size: { cols: number; rows: number }) => void
  /** The PTY exited; the screen stays. */
  onExit?: (code: number) => void
  /** The attach failed (the terminal is gone, the connection refused). */
  onError?: (error: unknown) => void
  /** The stream is over and nothing more comes: the PTY exited, or the
   *  terminal or its connection is gone. */
  onEnd?: () => void
}

export interface TerminalBinding {
  /** This viewer's id once attached. */
  readonly viewer: string | null
  /** Tells the grid this view holds: it is shown the program at that grid.
   *  The PTY takes it while this view owns it, which `take` asks for. */
  fit(size: { cols: number; rows: number }, take?: boolean): void
  /** Whether the xterm is on screen. Off screen it stays current. */
  show(shown: boolean): void
  dispose(): void
}

export function bindTerminal(options: BindTerminalOptions): TerminalBinding {
  const { terminal, process: proc, id } = options
  const encoder = new TextEncoder()
  let viewer: string | null = null
  let sub: Subscription<AttachEvent, AttachEnd> | null = null
  let disposed = false
  let shown = true
  /** The grid to tell each new attach. */
  let wanted: { cols: number; rows: number } | null = null

  const tellFit = (take: boolean): void => {
    if (viewer && wanted) proc.fit({ id, viewer, cols: wanted.cols, rows: wanted.rows, ...(take ? { take } : {}) }).catch(() => {})
  }
  /** A take asked for before the attach answered. */
  let taking = false

  const tellShown = (): void => { if (viewer) proc.show({ id, viewer, shown }).catch(() => {}) }

  const attach = (): void => {
    viewer = null
    // `resume` re-opens the attach after a reconnect; it starts with a fresh
    // screen, so nothing is lost or doubled.
    const current = proc.attach({ id, ...(options.scrollback !== undefined ? { scrollback: options.scrollback } : {}) }, { manualAck: true, resume: true })
    sub = current
    current.onEvent((event) => {
      if (event.kind === 'screen') {
        viewer = event.viewer
        // A new attach counts as on screen.
        if (!shown) tellShown()
        tellFit(taking)
        taking = false
        options.onSize?.({ cols: event.cols, rows: event.rows })
        terminal.reset()
        if (event.data) writeTerminal(terminal, event.data)
      } else if (event.kind === 'size') {
        options.onSize?.({ cols: event.cols, rows: event.rows })
      } else if (event.kind === 'exit') {
        options.onExit?.(event.code)
      }
    })
    current.onBytes((bytes) => writeTerminal(terminal, bytes, () => current.ack(bytes.length)))
    current.done.then(
      (end) => {
        if (disposed || sub !== current) return
        if (end?.reason === 'lagged') attach()
        else options.onEnd?.()
      },
      (error) => {
        if (disposed || sub !== current) return
        options.onError?.(error)
        options.onEnd?.()
      },
    )
  }

  const send = (data: string): void => { sub?.write(encoder.encode(data)) }
  const subscriptions = [
    terminal.onData(send),
    ...(terminal.onBinary ? [terminal.onBinary(send)] : []),
  ]

  attach()

  return {
    get viewer() { return viewer },
    fit(size, take = false) {
      if (disposed) return
      wanted = { cols: size.cols, rows: size.rows }
      if (!viewer) taking ||= take
      tellFit(take)
    },
    show(next) {
      if (disposed || shown === next) return
      shown = next
      tellShown()
    },
    dispose() {
      if (disposed) return
      disposed = true
      for (const s of subscriptions) s.dispose()
      sub?.cancel()
      sub = null
    },
  }
}
