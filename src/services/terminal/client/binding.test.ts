import { Terminal } from '@xterm/headless'
import { SerializeAddon } from '@xterm/addon-serialize'
import { describe, expect, it, vi } from 'vitest'
import type { AttachEvent } from '../contract'
import { bindTerminal, type ProcessProxy, type XtermLike } from './binding'

function transport() {
  let event!: (event: AttachEvent) => void
  let bytes!: (bytes: Uint8Array) => void
  let end!: (end: unknown) => void
  const ack = vi.fn()
  const sub = {
    onEvent: (fn: typeof event) => { event = fn },
    onBytes: (fn: typeof bytes) => { bytes = fn },
    done: new Promise<unknown>((resolve) => { end = resolve }),
    ack, cancel: vi.fn(), write: vi.fn(),
  }
  const proc: ProcessProxy = {
    attach: () => sub as unknown as ReturnType<ProcessProxy['attach']>,
    fit: async () => {},
    show: async () => {},
  }
  return { proc, ack, end: (value: unknown) => end(value), size: (cols: number, rows: number) => event({ kind: 'size', cols, rows, holder: null, mine: true }), screen: (data: string) => event({ kind: 'screen', viewer: 'v1', data, cols: 80, rows: 24, holder: null, mine: false }), live: (data: Uint8Array) => bytes(data) }
}

const flushed = (term: Terminal) => new Promise<void>(resolve => term.write('', resolve))

describe('a terminal whose size is still asked for', () => {
  const setup = () => {
    const t = transport()
    let answer!: { resolve: () => void; reject: (error: Error) => void }
    const fit = vi.fn(() => new Promise<void>((resolve, reject) => { answer = { resolve, reject } }))
    const onSettled = vi.fn()
    const terminal: XtermLike = { write: () => {}, reset: () => {}, onData: () => ({ dispose() {} }) }
    const binding = bindTerminal({ terminal, process: { ...t.proc, fit }, id: 'p', onSettled })
    return { ...t, binding, fit, onSettled, answer: () => answer }
  }

  const passed = () => new Promise((resolve) => setImmediate(resolve))

  it('settles once the PTY has the size, which may come after the answer', async () => {
    const t = setup()
    t.screen('')
    expect(t.onSettled).toHaveBeenLastCalledWith(false)
    t.binding.want({ cols: 120, rows: 40 })
    expect(t.fit).toHaveBeenCalledOnce()
    t.answer().resolve()
    await passed()
    expect(t.onSettled).toHaveBeenLastCalledWith(false)
    t.size(120, 40)
    expect(t.onSettled).toHaveBeenLastCalledWith(true)
    t.binding.dispose()
  })

  it.each(['the PTY cannot be asked', 'the stream is over'])('settles at the size it has when %s', async (why) => {
    const t = setup()
    t.screen('')
    t.binding.want({ cols: 120, rows: 40 })
    if (why === 'the stream is over') t.end({ reason: 'exit' })
    else t.answer().reject(new Error('gone'))
    await vi.waitFor(() => expect(t.onSettled).toHaveBeenLastCalledWith(true))
    t.binding.dispose()
  })

  it('comes back on screen unsettled until its new size is there, and stays settled while resized on screen', () => {
    const t = setup()
    t.binding.want({ cols: 80, rows: 24 })
    t.screen('')
    t.binding.show(false)
    t.binding.want(null)
    t.binding.show(true)
    t.binding.want({ cols: 60, rows: 24 })
    expect(t.fit).toHaveBeenLastCalledWith({ id: 'p', viewer: 'v1', cols: 60, rows: 24 })
    expect(t.onSettled).toHaveBeenLastCalledWith(false)
    t.size(60, 24)
    expect(t.onSettled).toHaveBeenLastCalledWith(true)

    t.onSettled.mockClear()
    t.binding.want({ cols: 50, rows: 24 })
    t.size(50, 24)
    expect(t.onSettled).not.toHaveBeenCalledWith(false)
    t.binding.dispose()
  })

  it('says it is unsettled before the terminal takes a size it will not keep', () => {
    const t = transport()
    const said: string[] = []
    const terminal: XtermLike = { write: () => {}, reset: () => {}, onData: () => ({ dispose() {} }) }
    const binding = bindTerminal({
      terminal, process: t.proc, id: 'p',
      onSettled: (is) => said.push(is ? 'settled' : 'unsettled'),
      onSize: ({ cols }) => said.push(`${cols} columns`),
    })
    binding.want({ cols: 120, rows: 40 })
    // An attach tells the size, then the screen.
    t.size(80, 24)
    t.screen('')
    t.size(120, 40)
    expect(said).toEqual(['unsettled', '80 columns', 'unsettled', '80 columns', '120 columns', 'settled'])
    binding.dispose()
  })

  it('says another screen has it before the terminal takes that size, and hides what it leaves until its own size is there', () => {
    let event!: (event: AttachEvent) => void
    const sub = { onEvent: (fn: typeof event) => { event = fn }, onBytes() {}, done: new Promise(() => {}), ack() {}, cancel() {}, write() {} }
    const said: string[] = []
    const binding = bindTerminal({
      terminal: { write: () => {}, reset: () => {}, onData: () => ({ dispose() {} }) },
      process: { attach: () => sub as unknown as ReturnType<ProcessProxy['attach']>, fit: async () => {}, show: async () => {} },
      id: 'p',
      onSettled: (is) => said.push(is ? 'settled' : 'unsettled'),
      onSize: ({ cols }) => said.push(`${cols} columns`),
      onHeld: (by) => said.push(by ? `held by ${by.name}` : 'free'),
    })
    binding.want({ cols: 45, rows: 70 })
    event({ kind: 'screen', viewer: 'v1', data: '', cols: 120, rows: 40, holder: { name: 'Laptop', kind: 'computer' }, mine: false })
    expect(said.splice(0)).toEqual(['held by Laptop', '120 columns', 'settled'])
    event({ kind: 'size', cols: 120, rows: 40, holder: null, mine: false })
    expect(said.splice(0)).toEqual(['120 columns', 'unsettled', 'free'])
    event({ kind: 'size', cols: 45, rows: 70, holder: null, mine: true })
    expect(said.splice(0)).toEqual(['45 columns', 'settled'])
    binding.dispose()
  })

  it('stays settled when it comes back on screen at the size it has', () => {
    const t = setup()
    t.binding.want({ cols: 80, rows: 24 })
    t.screen('')
    t.binding.show(false)
    t.onSettled.mockClear()
    t.binding.show(true)
    expect(t.onSettled).not.toHaveBeenCalledWith(false)
    t.binding.dispose()
  })

  it('settles with its first screen when the PTY has the size already', () => {
    const t = setup()
    t.binding.want({ cols: 80, rows: 24 })
    t.screen('')
    expect(t.onSettled).toHaveBeenLastCalledWith(true)
    t.binding.dispose()
  })
})

describe('terminal binding parser chunks', () => {
  it('preserves Unicode, attributes and modes across string and UTF-8 boundaries', async () => {
    const t = transport()
    const actual = new Terminal({ cols: 80, rows: 24, allowProposedApi: true })
    const expected = new Terminal({ cols: 80, rows: 24, allowProposedApi: true })
    const a = new SerializeAddon()
    const b = new SerializeAddon()
    actual.loadAddon(a as never)
    expected.loadAddon(b as never)
    const binding = bindTerminal({ terminal: actual, process: t.proc, id: 'p' })
    try {
      // High surrogate and a multi-byte UTF-8 sequence cross the 16 KiB boundary.
      const screen = 'a'.repeat(16383) + '🚀\x1b[31mred\x1b[0m\r\n' + 'b'.repeat(32765) + '\x1b[?2004h'
      const live = new TextEncoder().encode('c'.repeat(16383) + '界🚀\r\n\x1b[?1049hALT\x1b[?1049lEND')
      t.screen(screen)
      t.live(live)
      expected.write(screen)
      expected.write(live)
      await vi.waitFor(() => expect(t.ack).toHaveBeenCalledExactlyOnceWith(live.length))
      await Promise.all([flushed(actual), flushed(expected)])
      expect(a.serialize()).toBe(b.serialize())
      expect(t.ack).toHaveBeenCalledExactlyOnceWith(live.length)
    } finally { binding.dispose(); actual.dispose(); expected.dispose() }
  })

  it('acknowledges a byte event only after its last chunk is parsed', () => {
    const t = transport()
    const callbacks: Array<(() => void) | undefined> = []
    const writes: Array<string | Uint8Array> = []
    const terminal: XtermLike = {
      write: (data, cb) => { writes.push(data); callbacks.push(cb) },
      reset: () => {}, onData: () => ({ dispose() {} }),
    }
    const binding = bindTerminal({ terminal, process: t.proc, id: 'p' })
    try {
      t.live(new Uint8Array(40000))
      expect(writes.map(x => x.length)).toEqual([16384, 16384, 7232])
      expect(callbacks.slice(0, -1)).toEqual([undefined, undefined])
      expect(t.ack).not.toHaveBeenCalled()
      callbacks.at(-1)!()
      expect(t.ack).toHaveBeenCalledExactlyOnceWith(40000)
      t.live(new Uint8Array())
      callbacks.at(-1)!()
      expect(t.ack).toHaveBeenLastCalledWith(0)
    } finally { binding.dispose() }
  })
})
