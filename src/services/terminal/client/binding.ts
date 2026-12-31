// Binds an xterm to a runtime terminal: attach, write the serialized screen,
// then the live output, send keystrokes, visibility and fits back, and keep
// the PTY sized for this view while no other screen holds it. The
// view owns everything else (links, search, keymaps, clipboard, rendering).
// Output is acknowledged once xterm has parsed it, so a slow view slows the
// stream instead of piling bytes up in memory.

import type { CapabilityProxy, Subscription } from '@kernel/rpc/contract'
import type { AttachEnd, AttachEvent, processCapability, TerminalHolder } from '../contract'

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
  /** The PTY's grid: before the screen is written, and on every change. */
  onSize?: (size: { cols: number; rows: number }) => void
  /** Another screen holds the PTY at a size this one cannot show as its own:
   *  its device, or null once that is over. Said before that size is taken and
   *  before it counts as settled, so it is never drawn as this screen's own. */
  onHeld?: (holder: TerminalHolder | null) => void
  /** Whether what is on the screen is laid out as it stays: the PTY has the
   *  wanted grid, or will not get it. False from a new screen of another
   *  size, from coming back on screen to another size, and from another screen
   *  letting go of the PTY, until that is known; never while a view on screen resizes.
   *  May be said again. */
  onSettled?: (settled: boolean) => void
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
  /** The grid this view would show as its own. The PTY takes it while no
   *  other screen on screen holds it; null asks for nothing. */
  want(size: { cols: number; rows: number } | null): void
  /** The person uses the terminal here: the PTY takes this view's grid. */
  take(): void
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
  let wanted: { cols: number; rows: number } | null = null
  let pty: { cols: number; rows: number; holder: TerminalHolder | null; mine: boolean } | null = null
  let held: TerminalHolder | null = null

  let asks = 0
  const fits = (size: { cols: number; rows: number }) => wanted?.cols === size.cols && wanted.rows === size.rows
  const settled = (is: boolean): void => { if (!disposed) options.onSettled?.(is) }

  const fit = (take: boolean): void => {
    if (!viewer || !wanted) return
    const asked = ++asks
    proc.fit({ id, viewer, cols: wanted.cols, rows: wanted.rows, ...(take ? { take } : {}) })
      // The answer may come before the size does, which settles it. An ended PTY
      // ends the stream; one that cannot be asked keeps the size it has.
      .catch(() => { if (asked === asks) settled(true) })
  }

  /** Says whether another screen's size is in the way. */
  const tellHeld = (): void => {
    if (disposed || !pty) return
    const next = !wanted || fits(pty) ? null : pty.holder
    if (next?.name === held?.name && next?.kind === held?.kind) return
    // Let go: the size it leaves behind is about to change.
    if (!next && wanted && !fits(pty)) settled(false)
    held = next
    options.onHeld?.(next)
  }

  /** Claims a free PTY. */
  const settle = (): void => {
    if (disposed || !viewer || !pty) return
    const same = !wanted || fits(pty)
    if (shown && wanted && !pty.holder && (!pty.mine || !same)) fit(false)
    tellHeld()
    if (pty.holder || (wanted && same)) settled(true)
  }

  const tellShown = (): void => { if (viewer) proc.show({ id, viewer, shown }).catch(() => {}) }

  const attach = (): void => {
    viewer = null
    // `resume` re-opens the attach after a reconnect; it starts with a fresh
    // screen, so nothing is lost or doubled.
    const current = proc.attach({ id, ...(options.scrollback !== undefined ? { scrollback: options.scrollback } : {}) }, { manualAck: true, resume: true })
    sub = current
    current.onEvent((event) => {
      // Said before the terminal takes a size it will not keep. The size of a
      // new attach comes ahead of its screen.
      if ((event.kind === 'screen' || (event.kind === 'size' && !viewer)) && !event.holder && !fits(event)) settled(false)
      if (event.kind === 'screen') {
        viewer = event.viewer
        // A new attach counts as on screen.
        if (!shown) tellShown()
        pty = event
        if (pty.holder) tellHeld()
        options.onSize?.({ cols: event.cols, rows: event.rows })
        terminal.reset()
        if (event.data) writeTerminal(terminal, event.data)
        settle()
      } else if (event.kind === 'size') {
        pty = event
        if (pty.holder) tellHeld()
        options.onSize?.({ cols: event.cols, rows: event.rows })
        settle()
      } else if (event.kind === 'exit') {
        options.onExit?.(event.code)
      }
    })
    current.onBytes((bytes) => writeTerminal(terminal, bytes, () => current.ack(bytes.length)))
    current.done.then(
      (end) => {
        if (disposed || sub !== current) return
        if (end?.reason === 'lagged') attach()
        else {
          settled(true)
          options.onEnd?.()
        }
      },
      (error) => {
        if (disposed || sub !== current) return
        settled(true)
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
    want(size) {
      if (disposed || (size?.cols === wanted?.cols && size?.rows === wanted?.rows)) return
      wanted = size
      settle()
    },
    take() {
      if (!disposed) fit(true)
    },
    show(next) {
      if (disposed || shown === next) return
      shown = next
      // What is laid out as it stays need not go away first.
      if (shown && !(pty && wanted && (pty.holder || fits(pty)))) settled(false)
      tellShown()
      settle()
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
