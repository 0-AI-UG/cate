import { act, useLayoutEffect, useRef } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, expect, it, vi } from 'vitest'
import type { TerminalBinding } from '@services/terminal/client'
import { useTerminalGrid, type Grid, type TerminalGrid } from './grid'
import type { TerminalXterm } from './xterm'

/** Waits for `check`, with the hook's own renders applied. */
const settled = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check() })
const CELL = { width: 10, height: 20 }

afterEach(() => vi.unstubAllGlobals())

it('the agent status line squeezes the view and leaves the PTY its grid', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  const resized = new Set<() => void>()
  vi.stubGlobal('ResizeObserver', class {
    constructor(private readonly run: () => void) {}
    observe() { resized.add(this.run) }
    disconnect() { resized.delete(this.run) }
  })
  const box = (width: number, height: number) => {
    const element = document.createElement('div')
    const size = { width, height }
    Object.defineProperties(element, { clientWidth: { get: () => size.width }, clientHeight: { get: () => size.height } })
    return { element, size }
  }
  const area = box(800, 400)
  const panel = box(800, 400)
  const terminal = {
    cols: 0, rows: 0,
    resize(cols: number, rows: number) { terminal.cols = cols; terminal.rows = rows },
    scrollToBottom() {},
    onRender: () => ({ dispose() {} }),
  }
  const xterm = {
    terminal,
    isAtBottom: () => true,
    gridFor: (size: { width: number; height: number }) => ({ cols: Math.floor(size.width / CELL.width), rows: Math.floor(size.height / CELL.height) }),
    gridBox: () => ({ width: terminal.cols * CELL.width, height: terminal.rows * CELL.height }),
  } as unknown as TerminalXterm

  let grid!: TerminalGrid
  let last = ''
  // As the binding: the same grid asked again changes nothing.
  const fit = vi.fn((next: Grid) => {
    if (last === JSON.stringify(next)) return
    last = JSON.stringify(next)
    grid.bindingOptions(xterm).onSize!(next)
  })
  const fitted = () => new Set(fit.mock.calls.map(([next]) => JSON.stringify(next))).size
  const cellScale = { w: 1, h: 1 }
  function View() {
    grid = useTerminalGrid({
      ready: true,
      container: useRef(panel.element),
      fitArea: useRef(area.element),
      xterm: useRef(xterm),
      binding: useRef({ want: fit } as unknown as TerminalBinding),
      canvas: () => null,
      cellScale,
      busy: () => false,
      font: 'mono',
    })
    return null
  }
  const root = createRoot(document.createElement('div'))
  const resize = () => act(async () => { for (const run of resized) run() })
  try {
    await act(async () => root.render(<View />))
    await settled(() => expect(fit).toHaveBeenCalledWith({ cols: 80, rows: 20 }))
    expect(grid.layout).toBeNull()

    // The line appears: the panel loses height, the fitted area keeps it.
    panel.size.height = 360
    await resize()
    await settled(() => expect(grid.layout).toEqual({ width: 800, height: 400, scaleX: 1, scaleY: 0.9 }))
    expect(fitted()).toBe(1)

    panel.size.height = 400
    await resize()
    await settled(() => expect(grid.layout).toBeNull())
    expect(fitted()).toBe(1)

    // A resized panel does fit the PTY again.
    panel.size.width = area.size.width = 600
    await resize()
    await settled(() => expect(fit).toHaveBeenLastCalledWith({ cols: 60, rows: 20 }))
  } finally {
    await act(async () => root.unmount())
  }
})

it('takes a canvas panel\'s grid from its size alone, stretched to its edges', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  const element = document.createElement('div')
  Object.defineProperties(element, { clientWidth: { get: () => 820 }, clientHeight: { get: () => 400 } })
  const terminal = {
    cols: 0, rows: 0,
    resize(cols: number, rows: number) { terminal.cols = cols; terminal.rows = rows },
    scrollToBottom() {},
    onRender: () => ({ dispose() {} }),
  }
  // Cells of this computer differ from what the grid was worked out with.
  const xterm = {
    terminal,
    isAtBottom: () => true,
    gridFor: () => ({ cols: 90, rows: 25 }),
    gridBox: () => ({ width: terminal.cols * 10, height: terminal.rows * 20 }),
  } as unknown as TerminalXterm
  let grid!: TerminalGrid
  const want = vi.fn((next: Grid) => grid.bindingOptions(xterm).onSize!(next))
  const cellScale = { w: 1, h: 1 }
  function View() {
    grid = useTerminalGrid({
      ready: true,
      container: useRef(element),
      fitArea: useRef(element),
      xterm: useRef(xterm),
      binding: useRef({ want } as unknown as TerminalBinding),
      canvas: () => ({ cols: 80, rows: 20 }),
      cellScale,
      busy: () => false,
      font: 'mono',
    })
    return null
  }
  const root = createRoot(document.createElement('div'))
  try {
    await act(async () => root.render(<View />))
    await settled(() => expect(grid.layout).toEqual({ width: 800, height: 400, scaleX: 1.025, scaleY: 1 }))
    expect(want).toHaveBeenLastCalledWith({ cols: 80, rows: 20 })
  } finally {
    await act(async () => root.unmount())
  }
})

it('draws a terminal that comes back at its size in the first frame, and keeps it while it prints', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.useFakeTimers()
  const element = document.createElement('div')
  Object.defineProperties(element, { clientWidth: { get: () => 820 }, clientHeight: { get: () => 400 } })
  let cell = { width: 10, height: 20 }
  const prints = new Set<() => void>()
  const terminal = {
    cols: 80, rows: 20,
    resize() {},
    scrollToBottom() {},
    onRender: (listener: () => void) => { prints.add(listener); return { dispose: () => prints.delete(listener) } },
  }
  const xterm = {
    terminal,
    isAtBottom: () => true,
    cell: () => ({ ...cell }),
    gridFor: () => ({ cols: 82, rows: 20 }),
    gridBox: () => ({ width: terminal.cols * cell.width, height: terminal.rows * cell.height }),
  } as unknown as TerminalXterm
  let grid!: TerminalGrid
  const cellScale = { w: 1, h: 1 }
  function View() {
    grid = useTerminalGrid({
      ready: true,
      container: useRef(element),
      fitArea: useRef(element),
      xterm: useRef(xterm),
      binding: useRef({ want() {} } as unknown as TerminalBinding),
      canvas: () => ({ cols: 80, rows: 20 }),
      cellScale,
      busy: () => false,
      font: 'mono',
    })
    // As the view binds a parked terminal, whose size is known.
    const { bindingOptions } = grid
    useLayoutEffect(() => bindingOptions(xterm).onSize({ cols: 80, rows: 20 }), []) // eslint-disable-line react-hooks/exhaustive-deps
    return null
  }
  const root = createRoot(document.createElement('div'))
  const print = () => act(async () => { for (const listener of prints) listener(); vi.advanceTimersByTime(16) })
  try {
    // No timer has run: this is what the first frame shows.
    await act(async () => root.render(<View />))
    expect(grid.layout).toEqual({ width: 800, height: 400, scaleX: 1.025, scaleY: 1 })

    // Another renderer's cell counts at once, however busy the output is.
    cell = { width: 9.5, height: 20 }
    await print()
    expect(grid.layout).toEqual({ width: 760, height: 400, scaleX: 820 / 760, scaleY: 1 })
  } finally {
    await act(async () => root.unmount())
    vi.useRealTimers()
  }
})
