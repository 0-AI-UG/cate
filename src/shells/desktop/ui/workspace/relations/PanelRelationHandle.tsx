// The relation port beside a focused canvas panel: of the four dots just
// outside the middle of each edge, only the one closest to the pointer, and
// only once the pointer comes near it. `useConnectionDrag` draws from it.

import { useEffect, useRef, useState } from 'react'
import type { Point } from '@workspace/canvas/contract'
import { panelEnd, type RelationSide as PanelConnectionSide } from '@workspace/document/contract'
import { Tooltip } from '../../kernel/interaction'
import { hasConnectTargets } from './connectPanel'
import { useRelationCanvas } from './host'
import { useCanConnectFrom } from './rules'
import { center, frameOf, useConnectionDrag, type Rect } from './useConnectionDrag'

/** Canvas px from a panel edge to a port's centre, clear of the resize band. */
const PORT_GAP = 14 // also the resting place in the port's `left-[calc(100%+14px)]`
/** Canvas px from a port within which the pointer shows it. */
const PORT_REACH = 80

/** The port to show for a pointer at (`x`, `y`), in `rect`'s canvas px: of the four
 *  just outside the middle of each edge of `rect`, the closest, when the
 *  pointer is within reach of it; else null. */
export function nearestPort(rect: Rect, x: number, y: number): (Point & { side: PanelConnectionSide }) | null {
  const c = center(rect)
  const ports: (Point & { side: PanelConnectionSide })[] = [
    { side: 'top', x: c.x, y: rect.top - PORT_GAP },
    { side: 'right', x: rect.right + PORT_GAP, y: c.y },
    { side: 'bottom', x: c.x, y: rect.bottom + PORT_GAP },
    { side: 'left', x: rect.left - PORT_GAP, y: c.y },
  ]
  const distance = (p: Point) => Math.hypot(x - p.x, y - p.y)
  const best = ports.reduce((a, b) => (distance(b) < distance(a) ? b : a))
  return distance(best) <= PORT_REACH ? best : null
}

/** The port a focused canvas panel shows, mounted in a layer over the node;
 *  nothing off the canvas or when relations are off. */
export function PanelRelationHandle({ workspaceId, sourcePanelId }: {
  workspaceId: string
  sourcePanelId: string
}) {
  /** Whether the pointer is near an edge. Only this is React state: the
   *  port's place is written to the DOM directly, at most once a frame. */
  const [shown, setShown] = useState(false)
  const button = useRef<HTMLButtonElement>(null)
  const canvasApi = useRelationCanvas()
  const active = useCanConnectFrom(workspaceId, sourcePanelId) && !!canvasApi
  const { begin, dragging, overlay } = useConnectionDrag(workspaceId, panelEnd(sourcePanelId), button)
  useEffect(() => {
    if (!active || dragging) {
      setShown(false)
      return
    }
    let pointer: { x: number; y: number; buttons: number } | null = null
    let frameRequest = 0
    const place = () => {
      frameRequest = 0
      const el = button.current
      const frame = el && frameOf(el)
      // Hidden while a button is held: a node drag or resize is under way.
      if (!el || !frame || !pointer || pointer.buttons !== 0 || frame.offsetWidth <= 0) {
        setShown(false)
        return
      }
      // Measured in the frame's own (canvas) px: the frame is zoomed with the
      // canvas, and the port with it, like the panel.
      const rect = frame.getBoundingClientRect()
      const scale = rect.width / frame.offsetWidth
      const width = frame.offsetWidth
      const height = frame.offsetHeight
      const local = { left: 0, top: 0, right: width, bottom: height, width, height }
      const at = nearestPort(local, (pointer.x - rect.left) / scale, (pointer.y - rect.top) / scale)
      if (!at) {
        setShown(false)
        return
      }
      el.style.left = `${at.x}px`
      el.style.top = `${at.y}px`
      setShown(true)
    }
    const follow = (event: PointerEvent) => {
      pointer = { x: event.clientX, y: event.clientY, buttons: event.buttons }
      if (!frameRequest) frameRequest = requestAnimationFrame(place)
    }
    const hide = () => {
      pointer = null
      if (!frameRequest) frameRequest = requestAnimationFrame(place)
    }
    window.addEventListener('pointermove', follow, { passive: true })
    window.addEventListener('wheel', hide, { passive: true })
    window.addEventListener('blur', hide)
    return () => {
      cancelAnimationFrame(frameRequest)
      window.removeEventListener('pointermove', follow)
      window.removeEventListener('wheel', hide)
      window.removeEventListener('blur', hide)
    }
  }, [active, dragging])

  if (!active) return null
  // The port fades in where the pointer nears an edge and fades out in place
  // when it leaves. Before it has shown, it waits beside the right edge, where
  // keyboard focus shows it. Its place is set by the effect above, not here.
  return (
    <>
      <Tooltip label={hasConnectTargets(workspaceId, panelEnd(sourcePanelId)) ? 'Drag to connect to a panel or empty canvas, click to pick a panel' : 'Drag to connect to a panel or empty canvas'} suppressed={dragging}>
      <button
        ref={button}
        type="button"
        data-panel-connection-handle
        data-visible={shown ? '' : undefined}
        aria-label="Connect panel"
        onPointerDown={begin}
        onClick={(event) => { event.preventDefault(); event.stopPropagation() }}
        className={`group absolute left-[calc(100%+14px)] top-1/2 z-20 grid h-5 w-5 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full border-0 bg-transparent p-0 outline-none ${shown ? 'pointer-events-auto' : 'pointer-events-none'}`}
        style={{ cursor: 'crosshair' }}
      >
        <span className={`h-2 w-2 rounded-full border border-focus bg-focus-blue shadow-sm transition-[opacity,transform,box-shadow] duration-150 ease-out group-focus-visible:scale-125 group-focus-visible:opacity-100 group-focus-visible:ring-2 group-focus-visible:ring-focus-blue/30 motion-reduce:transition-none ${shown ? 'opacity-100 group-hover:scale-125 group-hover:shadow-md' : 'opacity-0'}`} />
      </button>
      </Tooltip>
      {overlay}
    </>
  )
}
