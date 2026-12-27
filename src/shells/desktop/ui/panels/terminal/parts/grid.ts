// The terminal view's grid. The xterm always has the PTY's grid. The view says
// which grid it would show as its own: the one that follows from its canvas
// panel's size, or else what its area holds. The PTY takes it while no other
// screen holds it (services/terminal); where the PTY has another, the render
// box takes that one, scaled down while it is bigger.

import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react'
import type { BindTerminalOptions, TerminalBinding } from '@services/terminal/client'
import type { TerminalXterm } from './xterm'

export type Grid = { cols: number; rows: number }
type Box = { width: number; height: number }

/** The render box when it holds the PTY's grid instead of filling the panel:
 *  its size (render box coordinates) and the scale that fits it in. */
export type GridLayout = Box & { scaleX: number; scaleY: number }

const REPORT_DEBOUNCE_MS = 32
/** How far a canvas panel's grid is stretched to meet its edges. */
const MAX_STRETCH = 0.15

export const sameGrid = (a: Grid | null, b: Grid | null) => a?.cols === b?.cols && a?.rows === b?.rows
/** `next`, or `previous` itself while it is the same size. */
const keepBox = (next: Box | null) => (previous: Box | null) =>
  previous?.width === next?.width && previous?.height === next?.height ? previous : next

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
  /** The area the grid is measured in, the agent status line included. */
  fitArea: RefObject<HTMLElement | null>
  xterm: RefObject<TerminalXterm | null>
  binding: RefObject<TerminalBinding | null>
  /** The grid that follows from the canvas panel's size, or null outside one. */
  canvas(): Grid | null
  /** The render box's counter-scale on a zoomed canvas (its coordinates are
   *  the panel's times this). */
  cellScale: { w: number; h: number }
  /** Wait while this holds (a canvas gesture resizing every tick). */
  busy(): boolean
  /** Changes when the font does. */
  font: unknown
}

export interface TerminalGrid {
  /** What `bindTerminal` needs: the PTY's grid. */
  bindingOptions(xterm: TerminalXterm): Required<Pick<BindTerminalOptions, 'onSize'>>
  /** Says again which grid this view would show (a new binding). */
  want(): void
  /** Null while the render box fills the panel. */
  layout: GridLayout | null
}

export function useTerminalGrid(deps: TerminalGridDeps): TerminalGrid {
  const { ready, container, fitArea, xterm, binding, cellScale, busy, font } = deps
  const [viewport, setViewport] = useState<Box | null>(null)
  /** The xterm's cell; its renderer and font change it. */
  const [cell, setCell] = useState<Box | null>(null)
  const fittedGrid = useRef<Grid | null>(null)
  const [pty, setPty] = useState<Grid | null>(null)
  const cellScaleRef = useRef(cellScale)
  cellScaleRef.current = cellScale
  const busyRef = useRef(busy)
  busyRef.current = busy
  const canvasRef = useRef(deps.canvas)
  canvasRef.current = deps.canvas

  /** The grid this view would show as its own. */
  const measure = (): Grid | null => {
    const fromPanel = canvasRef.current()
    if (fromPanel) return fromPanel
    const box = fitArea.current
    const scale = cellScaleRef.current
    if (!box || !xterm.current) return null
    return xterm.current.gridFor({ width: box.clientWidth * scale.w, height: box.clientHeight * scale.h })
  }

  const want = (): void => {
    const next = measure()
    if (!next) return
    fittedGrid.current = next
    binding.current?.want(next)
  }

  // Measured before the first paint: a terminal that comes back is drawn at its
  // size at once.
  useLayoutEffect(() => {
    const box = container.current
    if (ready && box) setViewport(keepBox({ width: box.clientWidth, height: box.clientHeight }))
  }, [ready, container])

  // Say which grid the panel holds whenever it changes.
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
      setViewport(keepBox({ width: box.clientWidth, height: box.clientHeight }))
      const next = measure()
      if (!next) return
      fittedGrid.current = next
      binding.current?.want(next)
    }
    const schedule = () => {
      if (timer) clearTimeout(timer)
      timer = setTimeout(run, REPORT_DEBOUNCE_MS)
    }
    scheduleRef.current = schedule
    const observer = new ResizeObserver(schedule)
    observer.observe(box)
    observer.observe(area)
    // The first render measures the cell, and another renderer has another.
    // Output renders all the time: only a new cell is worth a look.
    let seen: Box | null = null
    const render = xterm.current?.terminal.onRender(() => {
      const next = xterm.current?.cell() ?? null
      if (keepBox(next)(seen) === seen) return
      seen = next
      setCell(next)
      schedule()
    })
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
  useLayoutEffect(() => {
    const term = xterm.current
    const gridBox = term?.gridBox()
    if (!ready || !viewport || !term || !gridBox || !pty) {
      setLayout(null)
      return
    }
    const box = { width: viewport.width * cellScale.w, height: viewport.height * cellScale.h }
    if (canvasRef.current()) {
      const scaleX = box.width / gridBox.width
      const scaleY = box.height / gridBox.height
      if (Math.abs(scaleX - 1) <= MAX_STRETCH && Math.abs(scaleY - 1) <= MAX_STRETCH) {
        setLayout({ ...gridBox, scaleX, scaleY })
        return
      }
    }
    setLayout(sameGrid(pty, term.gridFor(box)) ? null : gridLayoutFor(gridBox, box, sameGrid(pty, fittedGrid.current)))
    // `gridBox` follows `pty`, `cell` and `font`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready, pty, viewport, cell, cellScale, font])

  return {
    bindingOptions: (term) => ({
      // Before the screen is written, so it lands on the PTY's grid.
      onSize: (next) => {
        resizeXterm(term, next)
        setPty(next)
      },
    }),
    want,
    layout,
  }
}
