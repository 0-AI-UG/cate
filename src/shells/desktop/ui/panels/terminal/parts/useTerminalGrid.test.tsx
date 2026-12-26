import { act, useRef } from 'react'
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
  const fit = vi.fn((next: Grid) => grid.bindingOptions(xterm).onSize!(next))
  const cellScale = { w: 1, h: 1 }
  function View() {
    grid = useTerminalGrid({
      ready: true,
      container: useRef(panel.element),
      fitArea: useRef(area.element),
      xterm: useRef(xterm),
      binding: useRef({ fit } as unknown as TerminalBinding),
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
    expect(fit).toHaveBeenCalledTimes(1)

    panel.size.height = 400
    await resize()
    await settled(() => expect(grid.layout).toBeNull())
    expect(fit).toHaveBeenCalledTimes(1)

    // A resized panel does fit the PTY again.
    panel.size.width = area.size.width = 600
    await resize()
    await settled(() => expect(fit).toHaveBeenLastCalledWith({ cols: 60, rows: 20 }))

    // Asked for by the person, the panel's grid takes the PTY.
    await act(async () => grid.fit(true))
    expect(fit).toHaveBeenLastCalledWith({ cols: 60, rows: 20 }, true)
  } finally {
    await act(async () => root.unmount())
  }
})
