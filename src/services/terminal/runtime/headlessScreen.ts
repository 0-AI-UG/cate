// The screen of one PTY, kept by a headless xterm. xterm parses writes
// asynchronously, a whole chunk at a time, and calls a chunk's callback right
// after parsing it. So at any moment the serialized screen covers exactly the
// chunks whose callbacks ran, and `pending` holds the rest in order: a viewer
// that gets `serialize()` then `pending` then every later chunk sees each byte
// once.

import { Terminal } from '@xterm/headless'
import { SerializeAddon } from '@xterm/addon-serialize'
import type { ReadResult, TerminalLink, TerminalLinksParams } from '../contract'
import { rowLinks } from './links'
import { PROGRAM_STATUS_OSC } from './programStatus'

// The serializer says that a program takes the mouse, not how it wants it
// told; a view that attaches would report in a form the program cannot read.
const MOUSE_ENCODINGS: Record<string, string> = { SGR: '\x1b[?1006h', SGR_PIXELS: '\x1b[?1016h' }

// A serialized xterm screen carries mouse modes but omits any incomplete
// escape sequence. Keep a trailing private-mode prefix in the replay until
// its final byte arrives. Limit the scan and carry to a short output suffix.
const PRIVATE_MODE_TAIL_LIMIT = 256
const PRIVATE_MODE_PREFIX = /(?:\x1b(?:\[(?:\?[0-9;]*)?)?|\x9b(?:\?[0-9;]*)?)$/

interface ScreenCapture {
  /** The serialized screen: text, styles, modes and the alternate buffer. */
  screen: string
  /** Output written after the screen, not yet parsed. */
  pending: string[]
  cols: number
  rows: number
}

export class HeadlessScreen {
  private readonly term: Terminal
  private readonly serializer = new SerializeAddon()
  private readonly queue: string[] = []
  private queuedChars = 0
  private modeTail = ''
  private readonly drainWaiters: Array<() => void> = []
  private disposed = false
  private cursor = true

  /** `onProgramStatus`: the payload of each status report (programStatus.ts). */
  constructor(cols: number, rows: number, scrollback: number, onProgramStatus?: (payload: string) => void) {
    this.term = new Terminal({ cols, rows, scrollback, allowProposedApi: true })
    this.term.loadAddon(this.serializer as never)
    this.term.parser.registerOscHandler(PROGRAM_STATUS_OSC, (payload) => { onProgramStatus?.(payload); return true })
    // xterm tells every mode but this one. Returning false leaves the
    // sequence to xterm.
    for (const final of ['h', 'l']) {
      this.term.parser.registerCsiHandler({ prefix: '?', final }, (params) => {
        if (params.includes(25)) this.cursor = final === 'h'
        return false
      })
    }
  }

  get cols(): number { return this.term.cols }
  get rows(): number { return this.term.rows }
  /** The program shows the cursor and takes pastes, as a TUI reading typed
   *  text does. A shell running a command shows the cursor only. */
  get readsInput(): boolean { return this.cursor && this.term.modes.bracketedPasteMode }
  /** Characters written but not yet parsed. */
  get backlog(): number { return this.queuedChars + this.modeTail.length }

  write(data: string): void {
    if (this.disposed || data.length === 0) return
    data = this.modeTail + data
    this.modeTail = PRIVATE_MODE_PREFIX.exec(data.slice(-PRIVATE_MODE_TAIL_LIMIT))?.[0] ?? ''
    if (this.modeTail) data = data.slice(0, -this.modeTail.length)
    if (!data) return
    this.queue.push(data)
    this.queuedChars += data.length
    this.term.write(data, () => {
      const done = this.queue.shift()
      this.queuedChars -= done?.length ?? 0
      if (this.queue.length === 0) for (const resolve of this.drainWaiters.splice(0)) resolve()
    })
  }

  /** Resolves once queued writes are parsed. An incomplete mode prefix is
   *  retained for replay until more output arrives. */
  settled(): Promise<void> {
    if (this.disposed || this.queue.length === 0) return Promise.resolve()
    return new Promise((resolve) => this.drainWaiters.push(resolve))
  }

  /** The screen with at most `scrollback` lines above it (all by default). */
  capture(scrollback?: number): ScreenCapture {
    return {
      screen: this.disposed ? '' : this.serializer.serialize(scrollback === undefined ? undefined : { scrollback }) + this.mouseEncoding() + this.cursorPlace(),
      pending: this.modeTail ? [...this.queue, this.modeTail] : [...this.queue],
      cols: this.term.cols,
      rows: this.term.rows,
    }
  }

  /** The serializer moves the cursor back from the end of what it wrote, one
   *  column too far after a row that is full, and does not say it is hidden. */
  private cursorPlace(): string {
    const { cursorX, cursorY } = this.term.buffer.active
    // Past the last column (the next character wraps) no sequence puts it.
    const place = cursorX < this.term.cols ? `\x1b[${cursorY + 1};${cursorX + 1}H` : ''
    return this.cursor ? place : `${place}\x1b[?25l`
  }

  private mouseEncoding(): string {
    const core = (this.term as unknown as { _core: { coreMouseService: { activeEncoding: string } } })._core
    return MOUSE_ENCODINGS[core.coreMouseService.activeEncoding] ?? ''
  }

  resize(cols: number, rows: number): void {
    if (this.disposed || (cols === this.term.cols && rows === this.term.rows)) return
    this.term.resize(cols, rows)
  }

  /** Text of the active buffer, without trailing empty rows; a row the
   *  terminal soft-wrapped joins the line it continues, so output reads as
   *  written. Call after `settled()` to include everything written. */
  read(lines?: number): ReadResult {
    const buffer = this.term.buffer.active
    const out: string[] = []
    for (let index = 0; index < buffer.length; index++) {
      const line = buffer.getLine(index)
      // A row that wraps on keeps its trailing blanks: they are content.
      const text = line?.translateToString(!buffer.getLine(index + 1)?.isWrapped) ?? ''
      if (line?.isWrapped && out.length > 0) out[out.length - 1] += text
      else out.push(text)
    }
    while (out.length > 0 && out[out.length - 1] === '') out.pop()
    const text = lines !== undefined && lines >= 0 ? out.slice(Math.max(0, out.length - lines)) : out
    return { alt: buffer.type === 'alternate', text: text.join('\n') }
  }

  /** The links on a row (counted up from the last line), when the row
   *  shows `text`; relative paths resolve against `base`. Call after
   *  `settled()`. */
  async links({ row, text }: Omit<TerminalLinksParams, 'id'>, base: string, isFile: (path: string) => Promise<boolean>): Promise<TerminalLink[]> {
    const buffer = this.term.buffer.active
    // The rows as they are now: later output moves them, not the answer.
    const last = buffer.length - 1
    const y = last - row
    if (this.disposed || !Number.isInteger(row) || y < 0 || buffer.getLine(y)?.translateToString(true) !== text) return []
    const links = await rowLinks(buffer, this.term.cols, y, base, isFile)
    return links.map(({ start, end, ...link }) => ({
      ...link,
      start: { x: start.x, row: last - start.y },
      end: { x: end.x, row: last - end.y },
    }))
  }

  dispose(): void {
    if (this.disposed) return
    this.disposed = true
    for (const resolve of this.drainWaiters.splice(0)) resolve()
    this.term.dispose()
  }
}
