// The relation port beside a focused canvas panel: of the four dots just
// outside the middle of each edge, only the one closest to the pointer, and
// only once the pointer comes near it. Drag it onto another panel to
// connect the two, or onto empty canvas to open a surface there, connected,
// that becomes the type picked in it; a click picks an existing panel from a
// menu. The line attaches to whichever sides of the two panels face each other.

import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { viewToCanvas, type Point } from '@workspace/canvas/contract'
import type { RelationSide as PanelConnectionSide } from '@workspace/document/contract'
import { panelConnectionPathFromPoints, panelPlacementAtConnectionEnd } from '@workspace/canvas/contract'
import { addPlaceholderRelation, addRelation } from './actions'
import { menuAnchorOf, Tooltip } from '../../kernel/interaction'
import { connectPanelToExisting, hasConnectTargets } from './connectPanel'
import { relationUiHost, useRelationCanvas } from './host'
import { canConnectTo, useCanConnectFrom } from './rules'

// Distances around a panel are in canvas px, so they grow and shrink with the
// zoom like the panel itself.
/** Canvas px from a panel edge to where a line ends, just outside the edge. */
const PORT_OFFSET = 8
/** Canvas px around a panel that still count as dropping on it. */
const TARGET_SLOP = 16
/** Screen px the pointer moves before a press on the port becomes a drag. */
const DRAG_THRESHOLD = 4
/** Canvas px from a panel edge to a port's centre, clear of the resize band. */
const PORT_GAP = 14 // also the resting place in the port's `left-[calc(100%+14px)]`
/** Canvas px from a port within which the pointer shows it. */
const PORT_REACH = 80

interface Rect { left: number; top: number; right: number; bottom: number; width: number; height: number }

interface DragState {
  /** The source panel's node on screen. */
  source: Rect
  pressed: { x: number; y: number }
  pointer: { x: number; y: number }
  moved: boolean
  target: { panelId: string; nodeId: string; rect: Rect } | null
  canvasRoot: HTMLElement | null
  /** Screen px per canvas px when the drag began. */
  zoom: number
}

const OPPOSITE_SIDE: Record<PanelConnectionSide, PanelConnectionSide> = {
  top: 'bottom', right: 'left', bottom: 'top', left: 'right',
}

const center = (rect: Rect): Point => ({ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 })

/** The side of `from` that faces `to` (a rect, or a point as an empty rect):
 *  the axis on which they are further apart, relative to their sizes. */
export function facingSide(from: Rect, to: Rect): PanelConnectionSide {
  const a = center(from)
  const b = center(to)
  const dx = (b.x - a.x) / Math.max(1, (from.width + to.width) / 2)
  const dy = (b.y - a.y) / Math.max(1, (from.height + to.height) / 2)
  if (Math.abs(dx) >= Math.abs(dy)) return dx >= 0 ? 'right' : 'left'
  return dy >= 0 ? 'bottom' : 'top'
}

/** Where a line leaves `rect` (screen px) on `side`, just outside the edge. */
function port(rect: Rect, side: PanelConnectionSide, zoom: number): Point {
  const c = center(rect)
  const offset = PORT_OFFSET * zoom
  if (side === 'top') return { x: c.x, y: rect.top - offset }
  if (side === 'bottom') return { x: c.x, y: rect.bottom + offset }
  if (side === 'left') return { x: rect.left - offset, y: c.y }
  return { x: rect.right + offset, y: c.y }
}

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

/** The element the port is placed around: the node's handle layer, or the node. */
const frameOf = (el: Element): HTMLElement | null =>
  el.closest<HTMLElement>('[data-panel-connection-handles-for]') ?? el.closest<HTMLElement>('[data-node-id]')

const pointRect = (p: Point): Rect => ({ left: p.x, top: p.y, right: p.x, bottom: p.y, width: 0, height: 0 })

/** The panel under the pointer on this canvas the connection may end on
 *  (`canConnectTo`), topmost first. */
function targetAt(workspaceId: string, sourcePanelId: string, x: number, y: number, canvasRoot: HTMLElement | null, zoom: number): DragState['target'] {
  const slop = TARGET_SLOP * zoom
  let best: { panelId: string; nodeId: string; rect: Rect; z: number } | null = null
  for (const node of document.querySelectorAll<HTMLElement>('[data-node-id][data-active-panel-id]')) {
    if (canvasRoot && node.closest('[data-canvas-container]') !== canvasRoot) continue
    const panelId = node.dataset.activePanelId
    const nodeId = node.dataset.nodeId
    if (!panelId || !nodeId) continue
    const rect = node.getBoundingClientRect()
    if (x < rect.left - slop || x > rect.right + slop || y < rect.top - slop || y > rect.bottom + slop) continue
    if (!canConnectTo(workspaceId, sourcePanelId, panelId)) continue
    const z = Number(node.style.zIndex) || 0
    if (!best || z >= best.z) best = { panelId, nodeId, rect, z }
  }
  return best && { panelId: best.panelId, nodeId: best.nodeId, rect: best.rect }
}

/** The port a focused canvas panel shows, mounted in a layer over the node;
 *  nothing off the canvas or when relations are off. */
export function PanelRelationHandle({ workspaceId, sourcePanelId }: {
  workspaceId: string
  sourcePanelId: string
}) {
  const [drag, setDrag] = useState<DragState | null>(null)
  /** Whether the pointer is near an edge. Only this is React state: the
   *  port's place is written to the DOM directly, at most once a frame. */
  const [shown, setShown] = useState(false)
  const button = useRef<HTMLButtonElement>(null)
  const canvasApi = useRelationCanvas()
  const active = useCanConnectFrom(workspaceId, sourcePanelId) && !!canvasApi
  const dragging = drag !== null
  // The panel a drop would connect to is outlined by its node.
  const targetNodeId = drag?.target?.nodeId ?? null
  useEffect(() => {
    canvasApi?.getState().setNodeEmphasis('connection-drag', 'dropTarget', targetNodeId ? [targetNodeId] : [])
  }, [canvasApi, targetNodeId])
  useEffect(() => () => canvasApi?.getState().setNodeEmphasis('connection-drag', 'dropTarget', []), [canvasApi])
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

  const begin = (event: React.PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    const node = frameOf(event.currentTarget) ?? event.currentTarget
    const canvasRoot = event.currentTarget.closest<HTMLElement>('[data-canvas-container]')
    const pressed = { x: event.clientX, y: event.clientY }
    const source = node.getBoundingClientRect()
    const zoom = node.offsetWidth > 0 ? source.width / node.offsetWidth : 1
    setDrag({ source, pressed, pointer: pressed, moved: false, target: null, canvasRoot, zoom })
  }

  const update = (x: number, y: number) => {
    setDrag((current) => {
      if (!current) return null
      const moved = current.moved || Math.hypot(x - current.pressed.x, y - current.pressed.y) > DRAG_THRESHOLD
      const target = moved ? targetAt(workspaceId, sourcePanelId, x, y, current.canvasRoot, current.zoom) : null
      return { ...current, pointer: { x, y }, moved, target }
    })
  }

  const finish = async (x: number, y: number) => {
    const current = drag
    setDrag(null)
    if (!current) return
    if (!current.moved && Math.hypot(x - current.pressed.x, y - current.pressed.y) <= DRAG_THRESHOLD) {
      await connectPanelToExisting(workspaceId, sourcePanelId, button.current ? menuAnchorOf(button.current) : undefined)
      return
    }
    const target = targetAt(workspaceId, sourcePanelId, x, y, current.canvasRoot, current.zoom)
    if (!target) {
      const rect = current.canvasRoot?.getBoundingClientRect()
      const canvasState = canvasApi?.getState()
      if (!rect || !canvasState) return
      const toCanvas = (point: Point) =>
        viewToCanvas({ x: point.x - rect.left, y: point.y - rect.top }, canvasState.zoomLevel, canvasState.viewportOffset)
      openSurfaceAt(facingSide(current.source, pointRect({ x, y })), toCanvas({ x, y }))
      return
    }
    const fromSide = facingSide(current.source, target.rect)
    const toSide = facingSide(target.rect, current.source)
    addRelation(workspaceId, sourcePanelId, target.panelId, fromSide, toSide)
  }

  /** Opens a surface where the connection was dropped, linked from the
   *  source, and focuses it so its type can be picked right away. */
  const openSurfaceAt = (sourceSide: PanelConnectionSide, end: Point) => {
    if (!canvasApi) return
    const host = relationUiHost()
    const sourcePanel = host.document(workspaceId)?.getSnapshot().panels[sourcePanelId]
    const surface = host.placeholder()
    if (!sourcePanel || !surface) return
    const placement = panelPlacementAtConnectionEnd(end, surface.defaultSize, [], OPPOSITE_SIDE[sourceSide])
    const at = canvasApi.getState().placeTarget(surface.defaultSize, { position: placement.origin, exact: true })
    const surfaceId = host.createPanel(workspaceId, surface.type, {
      at,
      ...(sourcePanel.worktreeId ? { worktreeId: sourcePanel.worktreeId } : {}),
    })
    if (!surfaceId) return
    addPlaceholderRelation(workspaceId, sourcePanelId, surfaceId, sourceSide, placement.side)
    const canvas = canvasApi.getState()
    const nodeId = canvas.nodeForPanel(surfaceId)
    if (nodeId) {
      canvas.selectNodes([nodeId])
      canvas.focusNode(nodeId)
    }
  }

  const preview = drag?.moved ? (() => {
    const end = drag.target ? drag.target.rect : pointRect(drag.pointer)
    const fromSide = facingSide(drag.source, end)
    const toSide = drag.target ? facingSide(drag.target.rect, drag.source) : OPPOSITE_SIDE[fromSide]
    return panelConnectionPathFromPoints(port(drag.source, fromSide, drag.zoom), drag.target ? port(drag.target.rect, toSide, drag.zoom) : drag.pointer, fromSide, toSide)
  })() : null

  if (!active) return null
  // The port fades in where the pointer nears an edge and fades out in place
  // when it leaves. Before it has shown, it waits beside the right edge, where
  // keyboard focus shows it. Its place is set by the effect above, not here.
  return (
    <>
      <Tooltip label={hasConnectTargets(workspaceId, sourcePanelId) ? 'Drag to connect to a panel or empty canvas, click to pick a panel' : 'Drag to connect to a panel or empty canvas'} suppressed={!!drag}>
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
      {drag && createPortal(
        <div
          className={`fixed inset-0 z-[10000] ${drag.moved ? 'cursor-crosshair' : ''}`}
          data-panel-connection-drag
          onPointerMove={(event) => update(event.clientX, event.clientY)}
          onPointerUp={(event) => { void finish(event.clientX, event.clientY) }}
        >
          {preview && (
            <svg className="pointer-events-none absolute inset-0 h-full w-full" aria-hidden>
              <path d={preview} fill="none" stroke="var(--focus-blue)" strokeWidth={1.75 * drag.zoom} strokeOpacity="0.8" strokeLinecap="round" />
            </svg>
          )}
        </div>,
        document.body,
      )}
    </>
  )
}
