// What the viewers see whose grid is not the PTY's. Two ways, chosen by what
// the program in front does, never by which program it is:
//
// - A shell, and any program that does not paint the screen when the PTY is
//   resized (a build, a REPL), moves only within its own lines: the PTY's
//   screen wrapped at the viewer's width is what it would have shown there
//   (`./rewrap`). The PTY is not touched.
// - A program that paints the screen (on the alternate screen, after a resize,
//   or ever placing the cursor) has one layout per size. The PTY is switched to the viewer's size for one repaint, which goes to a
//   screen of that size, and switched back. Only after new output, at most
//   every `intervalMs`, and never while someone types. The repaint that follows
//   at the PTY's own size is dropped when it changes nothing on the screen: it
//   would only shift the scrollback of a program that lost count of it.

import { HeadlessScreen } from './headlessScreen'
import { rowsUpdate } from './rewrap'

export interface Grid { cols: number; rows: number }

export interface ViewTiming {
  /** A repaint is taken once this long has passed since the resize ... */
  settleMs: number
  /** ... and no output came for this long, ... */
  quietMs: number
  /** ... or after this long at the latest. */
  maxMs: number
  /** The least time between two repaints at another size. */
  intervalMs: number
  /** No switching this long after input. */
  typingMs: number
  /** Output has rested: the whole history is repainted. */
  restMs: number
}

export const VIEW_TIMING: ViewTiming = { settleMs: 150, quietMs: 30, maxMs: 400, intervalMs: 1_000, typingMs: 1_000, restMs: 1_000 }

/** Rows of history a view of another width gets. */
const VIEW_HISTORY = 1_000
/** A program asked to show its history at another width gets this many rows:
 *  it repaints everything that fits. */
const HISTORY_ROWS = 1_000
/** Output is collected this long before a re-wrapped view is brought up to it. */
const REWRAP_MS = 50

/** A program painting the screen: it places the cursor or clears everything.
 *  A line editor moves only relative to where it is. */
const PAINTS = /\x1b\[(?:[0-9]*(?:;[0-9]*)?H|[23]J)/

/** One viewer that is shown a view. */
export interface ViewViewer {
  id: string
  size: Grid
  shown: boolean
  /** The most scrollback it keeps. */
  scrollback: number
  /** False once it is behind. */
  send(data: string): boolean
  drain(): Promise<void>
}

export interface ViewHost {
  /** The PTY's own screen. */
  screen: HeadlessScreen
  /** The viewers whose grid is not the PTY's. */
  viewers(): ViewViewer[]
  /** The program in front, or null while it is the shell. */
  program(): string | null
  resizePty(cols: number, rows: number): void
  /** Answers a program's query while its output goes to no viewer. */
  reply(data: string): void
  /** Output held during a switch that turned out to be ordinary output. */
  deliver(data: string): void
}

export interface ViewSizes {
  /** True when the output is a repaint at another size, and goes nowhere else. */
  output(data: string): boolean
  /** Someone typed: the PTY is at its own size again at once. */
  input(): void
  /** Ends a switch under way; before the PTY's own size changes. */
  abort(): void
  /** The program is gone: whatever was held is its output after all. */
  flush(): void
  /** The program ended: the last a viewer of another width sees. */
  finish(viewer: ViewViewer): void
  /** The viewers, their sizes or the PTY's changed. */
  changed(): void
  dispose(): void
}

interface Group {
  /** The repaint its viewers are shown. */
  frame: string | null
  /** The PTY's screen when `frame` was taken, and when the history last was. */
  seen: string | null
  history: string | null
}

interface Switch {
  /** At the viewer's size, or back at the PTY's own. */
  away: boolean
  key: string
  program: string
  grid: Grid
  history: boolean
  screen: HeadlessScreen
  held: string[]
  seen: string
  started: number
  lastByte: number
  timer: ReturnType<typeof setTimeout> | null
}

export function createViewSizes(host: ViewHost, timing: ViewTiming = VIEW_TIMING): ViewSizes {
  /** Whether a program in the normal buffer paints, as far as seen. */
  const paints = new Map<string, boolean>()
  /** It placed the cursor since the last look. */
  let placed = false
  const groups = new Map<string, Group>()
  /** What each viewer was last sent. */
  const sent = new Map<string, { rows: string[] | null; text: string; grid: string }>()
  const behind = new Set<string>()
  let active: Switch | null = null
  let timer: ReturnType<typeof setTimeout> | null = null
  let timerAt = Infinity
  let lastOutput = 0
  let lastInput = 0
  let lastSwitch = 0
  let disposed = false

  const at = (time: number): void => {
    if (disposed || time >= timerAt) return
    if (timer) clearTimeout(timer)
    timerAt = time
    timer = setTimeout(() => {
      timer = null
      timerAt = Infinity
      evaluate()
    }, Math.max(0, time - Date.now()))
    timer.unref?.()
  }

  const keyOf = (grid: Grid) => `${grid.cols}x${grid.rows}`

  const send = (viewer: ViewViewer, data: string): void => {
    if (viewer.send(data)) return
    // A slow view skips what it cannot take; the PTY never waits for it.
    behind.add(viewer.id)
    void viewer.drain().then(() => {
      behind.delete(viewer.id)
      sent.delete(viewer.id)
      at(Date.now())
    })
  }

  const sendRewrapped = (viewer: ViewViewer): void => {
    const view = host.screen.rewrapped(viewer.size.cols, Math.min(viewer.scrollback, VIEW_HISTORY) + viewer.size.rows)
    const text = `${view.modes}${view.cursor.row},${view.cursor.col}\n${view.rows.join('\n')}`
    const grid = keyOf(viewer.size)
    const last = sent.get(viewer.id)
    if (last?.grid === grid && last.text === text) return
    sent.set(viewer.id, { rows: view.rows, text, grid })
    send(viewer, rowsUpdate(last?.grid === grid ? last.rows : null, view, viewer.size.rows, view.modes))
  }

  const sendFrame = (viewer: ViewViewer, frame: string): void => {
    const grid = keyOf(viewer.size)
    const last = sent.get(viewer.id)
    if (last?.grid === grid && last.text === frame) return
    sent.set(viewer.id, { rows: null, text: frame, grid })
    send(viewer, frame)
  }

  const start = (key: string, grid: Grid, program: string, history: boolean): void => {
    const rows = history ? HISTORY_ROWS : grid.rows
    const screen = new HeadlessScreen(grid.cols, rows, history ? VIEW_HISTORY : 0)
    screen.onReply((data) => host.reply(data))
    active = { away: true, key, program, grid, history, screen, held: [], seen: host.screen.shownText(), started: Date.now(), lastByte: 0, timer: null }
    host.resizePty(grid.cols, rows)
    wait()
  }

  /** Ends a step of the switch once its repaint has. */
  const wait = (): void => {
    const current = active
    if (!current) return
    const now = Date.now()
    const due = Math.min(current.started + timing.maxMs, Math.max(current.started + timing.settleMs, current.lastByte + timing.quietMs))
    if (now >= due) return current.away ? leave(true) : arrive(true)
    current.timer = setTimeout(wait, due - now)
    current.timer.unref?.()
  }

  /** The PTY goes back to its own size. */
  const leave = (complete: boolean): void => {
    const current = active
    if (!current?.away) return
    if (current.timer) clearTimeout(current.timer)
    host.resizePty(host.screen.cols, host.screen.rows)
    lastSwitch = Date.now()
    const painted = current.held.some((data) => PAINTS.test(data))
    if (complete) paints.set(current.program, painted)
    if (complete && painted) {
      const { screen, held } = current
      void screen.settled().then(() => {
        const group = groups.get(current.key)
        if (!disposed && group) {
          // A tall screen shrinks to the viewer's: what is above it scrolls off.
          screen.resize(current.grid.cols, current.grid.rows)
          group.frame = `\x1bc${screen.capture(current.history ? undefined : 0).screen}`
          group.seen = current.seen
          if (current.history) group.history = current.seen
        }
        screen.dispose()
        at(Date.now())
      })
      held.length = 0
      Object.assign(current, { away: false, started: Date.now(), lastByte: 0 })
      wait()
      return
    }
    active = null
    // Its answers to the program's queries come once it has read them.
    void current.screen.settled().then(() => current.screen.dispose())
    // Nothing painted: not asked again until the screen changes.
    const group = groups.get(current.key)
    if (complete && group) group.seen = current.seen
    if (!painted) for (const data of current.held) host.deliver(data)
    at(Date.now())
  }

  /** The repaint at the PTY's own size is here: it goes to the screen and its
   *  viewers, unless it shows nothing new. */
  const arrive = (complete: boolean): void => {
    const current = active
    if (!current || current.away) return
    if (current.timer) clearTimeout(current.timer)
    const finish = (dropped: number) => {
      // Cut short meanwhile: all of it is delivered already.
      if (active !== current) return
      active = null
      for (const data of current.held.slice(dropped)) host.deliver(data)
      at(Date.now())
    }
    const count = current.held.length
    if (!complete || !count) return finish(0)
    const now = host.screen.capture(0)
    const after = new HeadlessScreen(now.cols, now.rows, 0)
    const replies: string[] = []
    after.onReply((data) => replies.push(data))
    after.write(now.screen + now.pending.join(''))
    void after.settled().then(() => {
      const before = after.look()
      for (const data of current.held.slice(0, count)) after.write(data)
      return after.settled().then(() => {
        const same = after.look() === before
        after.dispose()
        if (disposed || active !== current) return
        if (same) for (const data of replies) host.reply(data)
        finish(same ? count : 0)
      })
    })
  }

  const end = (): void => {
    if (active?.away) leave(false)
    if (active) arrive(false)
  }

  const evaluate = (): void => {
    if (disposed || active) return
    const viewers = host.viewers()
    for (const id of [...sent.keys()]) if (!viewers.some((viewer) => viewer.id === id)) sent.delete(id)
    for (const key of [...groups.keys()]) if (!viewers.some((viewer) => keyOf(viewer.size) === key)) groups.delete(key)
    if (!viewers.length) return
    if (host.screen.parsing) {
      void host.screen.settled().then(() => at(Date.now()))
      return
    }
    const program = host.program()
    // The probe of a busy program can miss its repaint; its output shows it.
    if (program !== null && placed) paints.set(program, true)
    placed = false
    const ready = viewers.filter((viewer) => !behind.has(viewer.id))
    // A full-screen program's screen is its own: wrapping it means nothing.
    if (program === null || (!host.screen.alternate && paints.get(program) === false)) {
      for (const viewer of ready) sendRewrapped(viewer)
      return
    }
    const now = Date.now()
    const text = host.screen.shownText()
    for (const viewer of ready) {
      const key = keyOf(viewer.size)
      let group = groups.get(key)
      if (!group) groups.set(key, (group = { frame: null, seen: null, history: null }))
      if (group.frame) sendFrame(viewer, group.frame)
      // Until the first repaint, the closest there is.
      else if (sent.get(viewer.id)?.grid !== key) sendRewrapped(viewer)
    }
    for (const viewer of ready) {
      if (!viewer.shown) continue
      const key = keyOf(viewer.size)
      const group = groups.get(key)!
      const stale = group.seen !== text
      const history = host.screen.scrolledBack && group.history !== text
      if (!stale && !history) continue
      const allowed = Math.max(lastInput + timing.typingMs, lastSwitch + timing.intervalMs)
      const rested = lastOutput + timing.restMs
      if (now >= allowed && (stale || now >= rested)) return start(key, viewer.size, program, history && now >= rested)
      at(Math.max(allowed, stale ? 0 : rested))
    }
  }

  return {
    output(data) {
      lastOutput = Date.now()
      if (active) {
        active.lastByte = lastOutput
        active.held.push(data)
        if (active.away) active.screen.write(data)
        return true
      }
      if (host.viewers().length) {
        placed ||= PAINTS.test(data)
        at(lastOutput + REWRAP_MS)
      }
      return false
    },
    input() {
      lastInput = Date.now()
      end()
    },
    abort: end,
    flush() {
      if (active?.away) {
        for (const data of active.held) host.deliver(data)
        active.held.length = 0
      }
      end()
    },
    finish: sendRewrapped,
    changed() {
      if (host.viewers().length || sent.size) at(Date.now())
    },
    dispose() {
      disposed = true
      if (timer) clearTimeout(timer)
      if (active?.timer) clearTimeout(active.timer)
      if (active?.away) active.screen.dispose()
      active = null
    },
  }
}
