import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Subscription } from '@kernel/rpc/contract'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import { installMockClientUi } from '../../../../../test/clientUi'
import type { PanelViewProps } from '../../client/host/views'
import type { SessionHandle } from '@client/connections'
import { FILE_REFS_MIME } from '@workspace/files/contract'
import { panelCommandActionId, requestPanelShortcut } from '@client/host'
import { TERMINAL_SCROLLBACK } from '@services/terminal/contract'
import type { TerminalOp, TerminalSnapshot } from '@panels/terminal/contract/types'

const WS = 'ws'

const xterms = vi.hoisted(() => [] as FakeTerminal[])

interface FakeTerminal {
  cols: number
  rows: number
  options: Record<string, unknown>
  element?: HTMLElement
  textarea?: HTMLTextAreaElement
  written: string[]
  pasted: string[]
  data: Set<(data: string) => void>
  disposed: boolean
  focus: () => void
}

vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    cols = 80
    rows = 24
    options: Record<string, unknown>
    element?: HTMLElement
    textarea?: HTMLTextAreaElement
    written: string[] = []
    pasted: string[] = []
    data = new Set<(data: string) => void>()
    disposed = false
    buffer = { active: { viewportY: 0, baseY: 0, getLine: () => undefined } }
    parser = { registerOscHandler: () => ({ dispose() {} }) }
    focus = vi.fn()
    constructor(options: Record<string, unknown>) {
      this.options = { ...options }
      xterms.push(this as unknown as FakeTerminal)
    }
    open(parent: HTMLElement) {
      this.element = document.createElement('div')
      this.textarea = document.createElement('textarea')
      this.element.appendChild(this.textarea)
      parent.appendChild(this.element)
    }
    loadAddon() {}
    registerLinkProvider() { return { dispose() {} } }
    attachCustomKeyEventHandler() {}
    write(data: string | Uint8Array, cb?: () => void) {
      this.written.push(typeof data === 'string' ? data : new TextDecoder().decode(data))
      cb?.()
    }
    reset() { this.written = [] }
    paste(text: string) { this.pasted.push(text) }
    input(data: string) { for (const l of this.data) l(data) }
    onData(l: (data: string) => void) { this.data.add(l); return { dispose: () => this.data.delete(l) } }
    onResize() { return { dispose() {} } }
    onRender() { return { dispose() {} } }
    resize(cols: number, rows: number) { this.cols = cols; this.rows = rows }
    refresh() {}
    scrollToBottom() {}
    dispose() { this.disposed = true }
  },
}))
vi.mock('@xterm/addon-search', () => ({ SearchAddon: class { findNext = vi.fn(); findPrevious = vi.fn(); clearDecorations = vi.fn() } }))
// The host's chrome context is the host's concern; the view only claims a corner.
const files = vi.hoisted(() => ({ localize: vi.fn(async (refs: Array<{ path: string }>) => refs.map((ref) => ref.path)) }))
vi.mock('@workspace/files/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@workspace/files/client')>()),
  fileRefs: { localize: files.localize, upload: vi.fn(), transfer: vi.fn(), readBytes: vi.fn() },
}))
/** The panels of the open workspace's document. */
const doc = vi.hoisted(() => ({ panels: {} as Record<string, unknown> }))
vi.mock('@client/document', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@client/document')>()
  const { createDocument } = await import('@workspace/document/contract')
  Object.assign(doc, createDocument())
  return { ...actual, documentStoreFor: (id: string) => id === 'parks' ? { getSnapshot: () => doc, subscribe: () => () => {} } : actual.documentStoreFor(id) }
})
vi.mock('./AgentStatusLine', () => ({ AgentStatusLine: () => null }))
vi.mock('@xterm/addon-webgl', () => { throw new Error('no WebGL in jsdom') })

import TerminalView from './TerminalView'
import { pasteIntoPanel } from '../../client/host'
import { createTerminalXterm } from './parts/xterm'
import { applyTheme, getActiveTheme } from '../../kernel/interaction'
import { PARKED_MS } from './parts/liveTerminal'

function fakeProcess() {
  const attaches: Array<{ id: string; written: Uint8Array[]; cancelled: boolean; events: Set<(e: unknown) => void>; end: (end: unknown) => void }> = []
  const proxy = {
    attach: vi.fn((params: { id: string }) => {
      const entry = { id: params.id, written: [] as Uint8Array[], cancelled: false, events: new Set<(e: unknown) => void>(), end: (_end: unknown) => {} }
      attaches.push(entry)
      const sub = {
        onEvent: (l: (e: unknown) => void) => { entry.events.add(l); return () => entry.events.delete(l) },
        onBytes: () => () => {},
        write: (bytes: Uint8Array) => { entry.written.push(bytes) },
        ack: () => {},
        cancel: () => { entry.cancelled = true },
        done: new Promise((resolve) => { entry.end = resolve }),
      }
      return sub as unknown as Subscription<unknown, unknown>
    }),
    fit: vi.fn(async () => {}),
    show: vi.fn(async (_params: { id: string; viewer: string; shown: boolean }) => {}),
  }
  return { proxy, attaches }
}

const snapshotOf = (patch: Partial<TerminalSnapshot> = {}): TerminalSnapshot => ({
  ptyId: 'pty-1', status: 'running', title: 'zsh', cwd: '/repo', activity: { type: 'idle' },
  exitCode: null, error: null, ...patch,
})

function props(snapshot: TerminalSnapshot | null, send = vi.fn(async (_op: TerminalOp) => undefined)): PanelViewProps<TerminalSnapshot, TerminalOp> {
  const session = {
    panelId: 'p1', getSnapshot: () => null, subscribe: () => () => {}, send, write: vi.fn(),
    onBytes: () => () => {}, release: vi.fn(),
  } as unknown as SessionHandle<TerminalSnapshot>
  return {
    workspaceId: 'ws', panelId: 'p1', record: { id: 'p1', type: 'terminal', title: 'Terminal 1', fields: {} },
    session, send, snapshot, visible: true, focused: false,
  }
}

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let process_: ReturnType<typeof fakeProcess>
let restore: () => void
let host: HTMLDivElement
let root: Root

const render = (element: ReactElement) => { act(() => root.render(element)) }
const q = (selector: string) => host.querySelector(selector)
const dispatch = (target: Element, event: Event) => { act(() => { target.dispatchEvent(event) }) }
const buttonWithText = (text: string) => [...host.querySelectorAll('button')].find((b) => b.textContent?.includes(text))!

beforeEach(() => {
  xterms.length = 0
  installMockClientUi({ promptLinkOpen: vi.fn(async () => 'cancel' as const), confirmCloseTerminal: vi.fn(async () => 'close' as const) })
  process_ = fakeProcess()
  restore = setWorkspaceResolver((id) => (id === 'ws' || id === 'parks' ? ({ process: process_.proxy } as never) : null))
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  restore()
})

describe('TerminalView', () => {
  it('pastes a connection reference into the addressed terminal and restores focus', () => {
    render(<TerminalView {...props(snapshotOf())} />)
    const reference = '"Docs" (browser, panel docs) '
    pasteIntoPanel('another-workspace', 'p1', reference)
    pasteIntoPanel(WS, 'other-panel', reference)
    pasteIntoPanel(WS, 'p1', reference)
    expect(xterms[0].pasted).toEqual([reference])
    expect(xterms[0].focus).toHaveBeenCalled()
  })

  it('keeps as many lines as the runtime sends it', () => {
    render(<TerminalView {...props(snapshotOf())} />)
    expect(xterms[0].options.scrollback).toBe(TERMINAL_SCROLLBACK)
    expect(process_.proxy.attach).toHaveBeenLastCalledWith(expect.objectContaining({ scrollback: TERMINAL_SCROLLBACK }), expect.anything())
  })

  it('shows a spinner while the PTY or its size takes long, and none for a short wait', () => {
    vi.useFakeTimers()
    try {
      const pass = (ms: number) => act(() => { vi.advanceTimersByTime(ms) })
      render(<TerminalView {...props(snapshotOf({ ptyId: null, status: 'starting' }))} />)
      pass(100)
      expect(q('[role="status"]')).toBeNull()
      pass(1000)
      expect(host.textContent).toContain('Starting terminal')
      expect(process_.attaches).toHaveLength(0)
      // Started, its size is still to come.
      render(<TerminalView {...props(snapshotOf())} />)
      expect(q('[role="status"]')).not.toBeNull()
      expect(host.textContent).not.toContain('Starting terminal')
      act(() => { for (const l of process_.attaches[0].events) l({ kind: 'screen', viewer: 'v1', data: '', cols: 80, rows: 24, holder: { name: 'phone', kind: 'phone' }, mine: false }) })
      expect((q('[data-terminal-render-box]') as HTMLElement).style.opacity).toBe('1')
      expect(q('.animate-spin')).toBeNull()
    } finally { vi.useRealTimers() }
  })

  it('fills the area outside the initial terminal grid with its theme background', () => {
    const initialTheme = getActiveTheme().id
    const expected = document.createElement('div')
    const expectBackground = () => {
      expected.style.backgroundColor = getActiveTheme().terminal.background
      expect((q('[data-filedrop="terminal"]') as HTMLElement).style.backgroundColor).toBe(expected.style.backgroundColor)
      expect(xterms[0].options.theme).toEqual(getActiveTheme().terminal)
    }
    try {
      render(<TerminalView {...props(snapshotOf({ ptyId: null, status: 'starting' }))} />)
      expectBackground()
      act(() => applyTheme('dracula'))
      expectBackground()
      render(<TerminalView {...props(snapshotOf())} />)
      act(() => { for (const l of process_.attaches[0].events) l({ kind: 'screen', viewer: 'v1', data: '', cols: 140, rows: 40 }) })
      expectBackground()
    } finally {
      act(() => applyTheme(initialTheme))
    }
  })
  it('gives the grid the whole width, with or without history', () => {
    const xterm = createTerminalXterm({
      options: { fontFamily: 'monospace', fontSize: 13, minimumContrastRatio: 1, cursorBlink: false, macOptionIsMeta: false },
      theme: {}, isMac: false, links: { links: async () => [], open() {} },
    })
    xterm.open(host)
    const terminal = xterm.terminal as unknown as {
      _core: unknown
      buffer: { active: { baseY: number } }
    }
    terminal._core = { _renderService: { dimensions: { css: { cell: { width: 10, height: 20 } } } } }

    // The scrollbar overlays the last columns: scrollback never resizes the PTY.
    expect(xterm.gridFor({ width: 800, height: 480 })).toEqual({ cols: 80, rows: 24 })
    terminal.buffer.active.baseY = 10
    expect(xterm.gridFor({ width: 800, height: 480 })).toEqual({ cols: 80, rows: 24 })
    expect(xterm.gridBox()?.width).toBe(xterm.terminal.cols * 10)
    xterm.dispose()
  })

  it('attaches to the session PTY and writes the screen it gets', () => {
    render(<TerminalView {...props(snapshotOf())} />)
    expect(process_.attaches.map((a) => a.id)).toEqual(['pty-1'])
    act(() => { for (const l of process_.attaches[0].events) l({ kind: 'screen', viewer: 'v1', data: 'hello', cols: 80, rows: 24 }) })
    expect(xterms[0].written).toEqual(['hello'])
    // Keystrokes go straight to the attach stream.
    act(() => { for (const l of xterms[0].data) l('ls\r') })
    expect(new TextDecoder().decode(process_.attaches[0].written[0])).toBe('ls\r')
  })

  it('re-attaches when the session spawns a new PTY and stays detached without one', () => {
    render(<TerminalView {...props(snapshotOf({ ptyId: null, status: 'starting' }))} />)
    expect(process_.attaches).toHaveLength(0)
    render(<TerminalView {...props(snapshotOf({ ptyId: 'pty-1' }))} />)
    render(<TerminalView {...props(snapshotOf({ ptyId: 'pty-2' }))} />)
    expect(process_.attaches.map((a) => [a.id, a.cancelled])).toEqual([['pty-1', true], ['pty-2', false]])
    act(() => root.unmount())
    root = createRoot(host)
    expect(process_.attaches[1].cancelled).toBe(true)
    expect(xterms[0].disposed).toBe(true)
  })

  it('leaves the terminal to other screens while nobody can see it here', () => {
    let window_: DocumentVisibilityState = 'visible'
    const visibility = vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => window_)
    let seen: (entries: Array<{ isIntersecting: boolean }>) => void = () => {}
    vi.stubGlobal('IntersectionObserver', class {
      constructor(listener: typeof seen) { seen = listener }
      observe() {}
      disconnect() {}
    })
    try {
      const { show } = process_.proxy
      const turn = (state: DocumentVisibilityState) => { window_ = state; dispatch(document as never, new Event('visibilitychange')) }
      const scroll = (isIntersecting: boolean) => act(() => seen([{ isIntersecting }]))
      const shown = () => (show.mock.calls as unknown as Array<[{ shown: boolean }]>).map(([params]) => params.shown)
      render(<TerminalView {...props(snapshotOf())} />)
      act(() => { for (const l of process_.attaches[0].events) l({ kind: 'screen', viewer: 'v1', data: '$', cols: 80, rows: 24, holder: null, mine: false }) })
      expect(shown()).toEqual([])
      // The window is minimized or covered, and comes back.
      turn('hidden')
      turn('visible')
      expect(shown()).toEqual([false, true])
      // Panned away on the canvas, or behind a maximized pane.
      scroll(false)
      expect(shown()).toEqual([false, true, false])
      // Only once both are over is it looked at again.
      turn('hidden')
      scroll(true)
      expect(shown()).toEqual([false, true, false])
      turn('visible')
      expect(shown()).toEqual([false, true, false, true])
    } finally {
      visibility.mockRestore()
      vi.unstubAllGlobals()
    }
  })

  describe('coming back to a terminal', () => {
    const at = (patch: Partial<TerminalSnapshot> = {}) => <TerminalView {...props(snapshotOf(patch))} workspaceId="parks" />
    const tell = (attach: number, event: unknown) => act(() => { for (const l of process_.attaches[attach].events) l(event) })
    const leave = () => render(<div />)
    beforeEach(() => { doc.panels = { p1: { id: 'p1', type: 'terminal', title: 'Terminal 1', fields: {} } } })
    afterEach(() => { doc.panels = {}; render(at()); leave() })

    it('shows the same xterm on the same stream, current with what was printed meanwhile', () => {
      render(at())
      tell(0, { kind: 'screen', viewer: 'v1', data: 'before', cols: 100, rows: 30 })
      leave()
      expect(xterms[0].disposed).toBe(false)
      expect(xterms[0].element!.isConnected).toBe(false)
      expect(process_.proxy.show).toHaveBeenLastCalledWith({ id: 'pty-1', viewer: 'v1', shown: false })
      tell(0, { kind: 'size', cols: 90, rows: 20 })
      expect([xterms[0].cols, xterms[0].rows]).toEqual([90, 20])

      render(at())
      expect(xterms).toHaveLength(1)
      expect(process_.attaches).toHaveLength(1)
      expect(host.contains(xterms[0].element!)).toBe(true)
      expect(process_.proxy.show).toHaveBeenLastCalledWith({ id: 'pty-1', viewer: 'v1', shown: true })
      act(() => { for (const l of xterms[0].data) l('ls\r') })
      expect(process_.attaches[0].written).toHaveLength(1)
    })

    it('shows nothing of a new terminal until it has its size, and all of one that comes back', () => {
      const shown = () => (q('[data-terminal-render-box]') as HTMLElement).style.opacity !== '0'
      render(at())
      tell(0, { kind: 'screen', viewer: 'v1', data: '$', cols: 80, rows: 24, holder: null, mine: false })
      expect(shown()).toBe(false)
      // Another screen has the PTY: its size is what there is to show.
      tell(0, { kind: 'size', cols: 90, rows: 20, holder: { name: 'phone', kind: 'phone' }, mine: false })
      expect(shown()).toBe(true)
      leave()
      render(at())
      expect(shown()).toBe(true)
      // A restart keeps the old screen until the new one, which waits for its size.
      render(at({ ptyId: 'pty-2' }))
      expect(shown()).toBe(true)
      tell(1, { kind: 'screen', viewer: 'v2', data: '$', cols: 80, rows: 24, holder: null, mine: false })
      expect(shown()).toBe(false)
    })

    it('streams the new PTY when the session restarted meanwhile', () => {
      render(at())
      leave()
      render(at({ ptyId: 'pty-2' }))
      expect(process_.attaches.map((a) => [a.id, a.cancelled])).toEqual([['pty-1', true], ['pty-2', false]])
    })

    it('lets go of the terminal of a removed panel, of one whose stream ended, and of one not seen for a while', async () => {
      render(at())
      doc.panels = {}
      leave()
      expect(xterms[0].disposed).toBe(true)

      doc.panels = { p1: { id: 'p1', type: 'terminal', title: 'Terminal 1', fields: {} } }
      render(at())
      leave()
      expect(xterms[1].disposed).toBe(false)
      await act(async () => { process_.attaches[1].end({ reason: 'closed' }) })
      expect(xterms[1].disposed).toBe(true)

      vi.useFakeTimers()
      try {
        render(at())
        leave()
        act(() => { vi.advanceTimersByTime(PARKED_MS - 1) })
        expect(xterms[2].disposed).toBe(false)
        act(() => { vi.advanceTimersByTime(1) })
        expect(xterms[2].disposed).toBe(true)
        expect(process_.attaches[2].cancelled).toBe(true)
      } finally { vi.useRealTimers() }
    })
  })

  it('shows a failed start and restarts on Retry', async () => {
    const send = vi.fn(async (_op: TerminalOp) => undefined)
    render(<TerminalView {...props(snapshotOf({ ptyId: null, status: 'failed', error: 'workspace is not trusted' }), send)} />)
    expect(host.textContent).toContain('workspace is not trusted')
    dispatch(buttonWithText('Retry'), new MouseEvent('click', { bubbles: true }))
    expect(send).toHaveBeenCalledWith({ kind: 'restart' })
  })

  it('opens search on its find command (not on a raw Ctrl+F, the shell\'s) and closes it on Escape', () => {
    render(<TerminalView {...props(snapshotOf())} />)
    dispatch(host.firstElementChild!, new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, bubbles: true }))
    expect(q('input[placeholder="Search terminal..."]')).toBeNull()
    act(() => { requestPanelShortcut(WS, 'p1', panelCommandActionId('terminal', 'find')) })
    const input = q('input[placeholder="Search terminal..."]')!
    expect(input).toBeTruthy()
    dispatch(input, new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    expect(q('input[placeholder="Search terminal..."]')).toBeNull()
  })

  const dropRefs = (refs: Array<{ workspaceId: string; path: string }>) => {
    const data: Record<string, string> = { [FILE_REFS_MIME]: JSON.stringify({ refs }) }
    const drop = new Event('drop', { bubbles: true, cancelable: true })
    Object.defineProperty(drop, 'dataTransfer', { value: { types: Object.keys(data), getData: (f: string) => data[f] ?? '' } })
    dispatch(q('[data-filedrop="terminal"]')!, drop)
  }

  it('pastes files of its own workspace as shell-escaped paths', async () => {
    render(<TerminalView {...props(snapshotOf())} />)
    await act(async () => dropRefs([{ workspaceId: WS, path: '/repo/a b.ts' }]))
    expect(xterms[0].pasted).toEqual(["'/repo/a b.ts'"])
    expect(files.localize).toHaveBeenCalledWith([{ workspaceId: WS, path: '/repo/a b.ts' }], { workspaceId: WS, near: '/repo' })
  })

  it('pastes the copy of a file from another workspace, made next to its cwd', async () => {
    files.localize.mockResolvedValueOnce(['/repo/.cate/tmp/b.ts'])
    render(<TerminalView {...props(snapshotOf({ cwd: '/repo/src' }))} />)
    await act(async () => dropRefs([{ workspaceId: 'other', path: '/elsewhere/b.ts' }]))
    expect(files.localize).toHaveBeenCalledWith([{ workspaceId: 'other', path: '/elsewhere/b.ts' }], { workspaceId: WS, near: '/repo/src' })
    expect(xterms[0].pasted).toEqual(['/repo/.cate/tmp/b.ts'])
  })
})
