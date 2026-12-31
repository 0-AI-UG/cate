// The xterm of one terminal view: renderer, addons, links, keymaps and OSC 52.
// Bytes come from `bindTerminal`; this module only builds and sizes it.

import { Terminal, type ITheme } from '@xterm/xterm'
import { SearchAddon } from '@xterm/addon-search'
import type { WebglAddon } from '@xterm/addon-webgl'
import { TERMINAL_SCROLLBACK } from '@services/terminal/contract'
import { createLinkProvider, createOsc8Handler, type LinkPorts } from './linkProvider'
import { makeTerminalKeyEventHandler } from './input'
import { registerOsc52ClipboardHandler, type ClipboardWriter } from './osc52'
import type { TerminalOptionsFromSettings } from './settings'

/** Bound per-terminal GPU backing stores; additional mounted terminals use
 *  xterm's DOM renderer after the two accelerated slots are occupied. */
const MAX_WEBGL_TERMINALS = 2
let webglTerminals = 0
/** Kept once loaded, so a terminal that comes back has its renderer, and with
 *  it its cell, before it is painted. */
let Webgl: typeof WebglAddon | null = null

/** Loads the WebGL renderer. Its cells differ from the DOM renderer's, so it is
 *  loaded before the first terminal is drawn. Without it the DOM renderer stays. */
export async function loadWebgl(): Promise<void> {
  try { Webgl ??= (await import('@xterm/addon-webgl')).WebglAddon } catch { /* the DOM renderer */ }
}

export interface TerminalXtermOptions {
  options: TerminalOptionsFromSettings
  theme: ITheme
  isMac: boolean
  links: LinkPorts
  /** Present on clients with `clipboard`. */
  clipboard?: ClipboardWriter
}

export interface TerminalXterm {
  readonly terminal: Terminal
  readonly search: SearchAddon
  /** Shows the xterm in `parent`: the first time, or again after `detach`. */
  open(parent: HTMLElement): void
  /** Takes the xterm off the page, whole and still written to, without the
   *  WebGL slot a terminal on screen can use. */
  detach(): void
  /** The grid a box holds (layout px, the parent's coordinates) at the
   *  current font, or null before the first render. */
  gridFor(box: { width: number; height: number }): { cols: number; rows: number } | null
  /** The cell (layout px) at the current font, or null before the first
   *  render. Exact, and current right after a font change (the screen
   *  element's size catches up later). */
  cell(): { width: number; height: number } | null
  /** The box (layout px) that holds the terminal's grid exactly. */
  gridBox(): { width: number; height: number } | null
  /** Runs `done` once the terminal is drawn at its grid, at once when it is.
   *  xterm puts a resize off while it is not on screen, and for a moment after.
   *  Replaces the last one waiting; null for none. */
  whenDrawn(done: (() => void) | null): void
  setOptions(options: Partial<TerminalOptionsFromSettings> & { theme?: ITheme }): void
  isAtBottom(): boolean
  /** Drops the WebGL renderer for good and repaints on the DOM renderer, for
   *  a garbled GPU atlas. */
  resetRendering(): void
  dispose(): void
}

export function createTerminalXterm(config: TerminalXtermOptions): TerminalXterm {
  const terminal = new Terminal({
    ...config.options,
    theme: config.theme,
    allowProposedApi: true,
    scrollback: TERMINAL_SCROLLBACK,
    altClickMovesCursor: true,
    linkHandler: createOsc8Handler(config.links, config.isMac),
  })
  const search = new SearchAddon()
  terminal.loadAddon(search)
  const cleanups: Array<() => void> = []
  const links = terminal.registerLinkProvider(createLinkProvider(terminal, config.links, config.isMac))
  cleanups.push(() => links.dispose())
  // `input` fires onData, so these bytes reach the PTY through the binding.
  terminal.attachCustomKeyEventHandler(makeTerminalKeyEventHandler(terminal, (data) => terminal.input(data, true), config.isMac))
  if (config.clipboard) cleanups.push(registerOsc52ClipboardHandler(terminal, config.clipboard))

  let webgl: { dispose(): void } | null = null
  let webglLost = false
  let disposed = false

  const enableWebgl = async () => {
    if (webgl || webglLost || webglTerminals >= MAX_WEBGL_TERMINALS) return
    webglTerminals++
    try {
      if (!Webgl) await loadWebgl()
      if (!Webgl) throw new Error('no WebGL')
      if (disposed) throw new Error('disposed')
      const addon = new Webgl()
      addon.onContextLoss(() => {
        // Re-acquiring just loses it again: stay on the DOM renderer.
        webglLost = true
        releaseWebgl()
        try { terminal.refresh(0, terminal.rows - 1) } catch { /* disposed */ }
      })
      terminal.loadAddon(addon)
      webgl = addon
    } catch {
      webglLost = true
      webglTerminals--
    }
  }
  // The cell xterm renders (layout px), as FitAddon reads it.
  const core = () => (terminal as unknown as {
    _core?: { _renderService?: {
      dimensions?: { css?: { cell?: { width: number; height: number } } }
      _handleIntersectionChange?(entry: { isIntersecting: boolean }): void
    } }
  })._core
  const cellSize = () => {
    const cell = core()?._renderService?.dimensions?.css?.cell
    return cell && cell.width > 0 && cell.height > 0 ? cell : null
  }

  const gridBox = () => {
    const cell = cellSize()
    return cell && { width: terminal.cols * cell.width, height: terminal.rows * cell.height }
  }
  const isDrawn = () => {
    const screen = terminal.element?.querySelector<HTMLElement>('.xterm-screen')
    const box = gridBox()
    // The screen is whole pixels.
    return !screen || !box || (Math.abs(parseFloat(screen.style.width) - box.width) <= 1 && Math.abs(parseFloat(screen.style.height) - box.height) <= 1)
  }
  /** xterm draws nothing off the page, and only starts again after the first
   *  frame back on it, which would be blank: tell it now. Its own observer
   *  still pauses it when it leaves the screen. */
  const resume = () => {
    const box = terminal.element?.getBoundingClientRect()
    if (!box || box.width === 0 || box.bottom <= 0 || box.right <= 0 || box.top >= window.innerHeight || box.left >= window.innerWidth) return
    core()?._renderService?._handleIntersectionChange?.({ isIntersecting: true })
  }
  let waiting: { dispose(): void } | null = null

  const releaseWebgl = () => {
    if (!webgl) return
    try { webgl.dispose() } catch { /* already gone */ }
    webgl = null
    webglTerminals--
  }

  return {
    terminal,
    search,
    open(parent) {
      if (terminal.element) {
        if (terminal.element.parentElement !== parent) parent.appendChild(terminal.element)
        void enableWebgl()
        resume()
        return
      }
      terminal.open(parent)
      void enableWebgl()
    },
    detach() {
      releaseWebgl()
      terminal.element?.remove()
    },
    cell() {
      // A copy: xterm updates its dimensions in place.
      const cell = cellSize()
      return cell ? { width: cell.width, height: cell.height } : null
    },
    gridFor(box) {
      const cell = cellSize()
      if (!cell || box.width <= 0 || box.height <= 0) return null
      // A box scaled by a cell ratio lands a hair under a whole cell count
      // (637 * (9.5 / 7) / 9.5 = 90.999...): don't lose that column.
      const EPSILON = 1e-6
      return {
        // The whole width: xterm's scrollbar overlays the last columns, as in
        // VS Code. Reserving its track only while there is scrollback would
        // resize the PTY under a running TUI (Claude Code then leaves its
        // previous frame behind, wrapped at the old width).
        cols: Math.max(1, Math.floor(box.width / cell.width + EPSILON)),
        // Rounded down so the bottom row, the freshest TUI frame, is never clipped.
        rows: Math.max(1, Math.floor(box.height / cell.height + EPSILON)),
      }
    },
    gridBox,
    whenDrawn(done) {
      waiting?.dispose()
      waiting = null
      if (!done) return
      if (isDrawn()) {
        done()
        return
      }
      const listener = waiting = terminal.onRender(() => {
        if (waiting !== listener || !isDrawn()) return
        listener.dispose()
        waiting = null
        done()
      })
    },
    setOptions(options) {
      for (const [key, value] of Object.entries(options)) {
        const current = (terminal.options as Record<string, unknown>)[key]
        if (current !== value) (terminal.options as Record<string, unknown>)[key] = value
      }
    },
    isAtBottom() {
      const buffer = terminal.buffer.active
      return buffer.viewportY >= buffer.baseY
    },
    resetRendering() {
      webglLost = true
      releaseWebgl()
      try { terminal.refresh(0, terminal.rows - 1) } catch { /* disposed */ }
    },
    dispose() {
      if (disposed) return
      disposed = true
      for (const cleanup of cleanups) {
        try { cleanup() } catch { /* terminal already torn down */ }
      }
      releaseWebgl()
      disposeXtermTerminal(terminal)
    },
  }
}

function disposeXtermTerminal(terminal: Terminal): void {
  // xterm 5.5's CoreBrowserService creates ScreenDprMonitor without registering
  // it for disposal. Its window resize and MediaQueryList listeners otherwise
  // retain a monitor for every closed terminal. Remove this workaround when
  // upgrading to an xterm version that owns the monitor's lifetime.
  const core = (terminal as unknown as {
    _core?: { _coreBrowserService?: { _screenDprMonitor?: { dispose(): void } } }
  })._core
  try {
    core?._coreBrowserService?._screenDprMonitor?.dispose()
  } finally {
    terminal.dispose()
  }
}
