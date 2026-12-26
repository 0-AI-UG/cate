// The terminal view's grid. The view tells the terminal service the grid its
// panel holds (whenever it changes, on each new PTY and on request from the
// tab menu) and draws the grid it is told back: its own, so every client sees
// the program at its own size. Where the two differ (the agent status line, a
// fit not yet answered) the render box takes the told grid, scaled down to the
// panel while it is bigger.

import { useEffect, useRef, useState, type RefObject } from 'react'
import type { BindTerminalOptions, TerminalBinding } from '@services/terminal/client'
import type { TerminalXterm } from './xterm'

export type Grid = { cols: number; rows: number }
type Box = { width: number; height: number }

/** The render box when it holds the PTY's grid instead of filling the panel:
 *  its size (render box coordinates) and the scale that fits it in. */
export type GridLayout = Box & { scaleX: number; scaleY: number }

const REPORT_DEBOUNCE_MS = 32

export const sameGrid = (a: Grid | null, b: Grid | null) => a?.cols === b?.cols && a?.rows === b?.rows

/** The PTY's grid box in a panel box: scaled down when it is bigger. */
export function gridLayoutFor(grid: Box, panel: Box, fittedHere = false): GridLayout {
  const scaleX = Math.min(1, panel.width / grid.width)
  const scaleY = Math.min(scaleX, panel.height / grid.height)
  // The status line only takes height from a grid fitted to this view.
  return { ...grid, scaleX: fittedHere ? scaleX : scaleY, scaleY }
}

/** Gives the xterm a grid, staying at the bottom when it was there. */
function resizeXterm(xterm: TerminalXterm, grid: Grid): void {
  if (grid.cols === xterm.terminal.cols && grid.rows === xterm.terminal.rows) return
  const atBottom = xterm.isAtBottom()
  xterm.terminal.resize(grid.cols, grid.rows)
  if (atBottom) xterm.terminal.scrollToBottom()
}

export interface TerminalGridDeps {
  ready: boolean
  /** The panel area the render box sits in. */
  container: RefObject<HTMLElement | null>
  /** The area used to fit the PTY, including the agent status line. */
  fitArea: RefObject<HTMLElement | null>
  xterm: RefObject<TerminalXterm | null>
  binding: RefObject<TerminalBinding | null>
  /** The render box's counter-scale on a zoomed canvas (its coordinates are
   *  the panel's times this). */
  cellScale: { w: number; h: number }
  /** Wait while this holds (a canvas gesture resizing every tick). */
  busy(): boolean
  /** Changes when the font does. */
  font: unknown
}

export interface TerminalGrid {
  /** What `bindTerminal` needs: the grid to draw. */
  bindingOptions(xterm: TerminalXterm): Required<Pick<BindTerminalOptions, 'onSize'>>
  /** Tells the panel's grid; `take` sizes the PTY to it. */
  fit(take?: boolean): void
  /** Null while the render box fills the panel. */
  layout: GridLayout | null
}

export function useTerminalGrid(deps: TerminalGridDeps): TerminalGrid {
  const { ready, container, fitArea, xterm, binding, cellScale, busy, font } = deps
  const [viewport, setViewport] = useState<Box | null>(null)
  const fittedGrid = useRef<Grid | null>(null)
  const [pty, setPty] = useState<Grid | null>(null)
  const cellScaleRef = useRef(cellScale)
  cellScaleRef.current = cellScale
  const busyRef = useRef(busy)
  busyRef.current = busy

  /** The grid the panel holds, in render box coordinates. */
  const measure = (): Grid | null => {
    const box = fitArea.current
    const scale = cellScaleRef.current
    if (!box || !xterm.current) return null
    return xterm.current.gridFor({ width: box.clientWidth * scale.w, height: box.clientHeight * scale.h })
  }

  const fit = (take = false): void => {
    const next = measure()
    if (next) binding.current?.fit(next, take)
  }

  // Fit the PTY to the panel's grid when it changes.
  const scheduleRef = useRef<() => void>(() => {})
  useEffect(() => {
    const box = container.current
    const area = fitArea.current
    if (!ready || !box || !area || typeof ResizeObserver === 'undefined') return
    let timer: ReturnType<typeof setTimeout> | null = null
    const run = () => {
      timer = null
      if (busyRef.current()) {
        timer = setTimeout(run, REPORT_DEBOUNCE_MS)
        return
      }
      const { clientWidth: width, clientHeight: height } = box
      setViewport((previous) => previous?.width === width && previous.height === height ? previous : { width, height })
      const next = measure()
      if (!next || sameGrid(next, fittedGrid.current)) return
      fittedGrid.current = next
      binding.current?.fit(next)
    }
    const schedule = () => {
      if (timer) clearTimeout(timer)
      timer = setTimeout(run, REPORT_DEBOUNCE_MS)
    }
    scheduleRef.current = schedule
    const observer = new ResizeObserver(schedule)
    observer.observe(box)
    observer.observe(area)
    // The first render measures the cell.
    const render = xterm.current?.terminal.onRender(schedule)
    schedule()
    return () => {
      scheduleRef.current = () => {}
      observer.disconnect()
      render?.dispose()
      if (timer) clearTimeout(timer)
    }
    // `measure` reads refs only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready])

  // Another cell size changes the grid the panel holds.
  useEffect(() => { scheduleRef.current() }, [cellScale, font])

  const [layout, setLayout] = useState<GridLayout | null>(null)
  useEffect(() => {
    const term = xterm.current
    const gridBox = term?.gridBox()
    if (!ready || !viewport || !term || !gridBox || !pty) {
      setLayout(null)
      return
    }
    const box = { width: viewport.width * cellScale.w, height: viewport.height * cellScale.h }
    setLayout(sameGrid(pty, term.gridFor(box)) ? null : gridLayoutFor(gridBox, box, sameGrid(pty, fittedGrid.current)))
    // `gridBox` follows `pty` and `font`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready, pty, viewport, cellScale, font])

  return {
    bindingOptions: (term) => ({
      // Before the screen is written, so it lands on the PTY's grid.
      onSize: (next) => {
        resizeXterm(term, next)
        setPty(next)
      },
    }),
    fit,
    layout,
  }
}
