// Drawing a connection from a panel, a note, a skill or an area's port: drag it onto
// another end to connect the two, or onto empty canvas to open a surface
// there, connected, that becomes the type picked in it; a click picks an
// existing panel from a menu. Context flows the way the ends allow
// (`relationBetween`), so it does not matter which end the drag starts at. The
// line attaches to whichever sides face each other.

import { useEffect, useState, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { panelConnectionPathFromPoints, panelPlacementAtConnectionEnd, viewToCanvas, type Point } from '@workspace/canvas/contract'
import { panelEnd, relationEndExists, relationEndKey, type RelationEnd, type RelationSide as PanelConnectionSide } from '@workspace/document/contract'
import { menuAnchorOf } from '../../kernel/interaction'
import { connect } from './actions'
import { connectToExisting } from './connectPanel'
import { relationUiHost, useRelationCanvas } from './host'
import { canConnect } from './rules'
import { useRelationUi } from './state'

// Distances around a panel are in canvas px, so they grow and shrink with the
// zoom like the panel itself.
/** Canvas px from a panel edge to where a line ends, just outside the edge. */
const PORT_OFFSET = 8
/** Canvas px around a panel that still count as dropping on it. */
const TARGET_SLOP = 16
/** Screen px the pointer moves before a press on the port becomes a drag. */
const DRAG_THRESHOLD = 4

export interface Rect { left: number; top: number; right: number; bottom: number; width: number; height: number }

interface DropTarget {
  end: RelationEnd
  rect: Rect
  /** The node to outline, for a panel. */
  nodeId?: string
}

interface DragState {
  /** The source's frame on screen. */
  source: Rect
  pressed: { x: number; y: number }
  pointer: { x: number; y: number }
  moved: boolean
  target: DropTarget | null
  canvasRoot: HTMLElement | null
  /** Screen px per canvas px when the drag began. */
  zoom: number
}

const OPPOSITE_SIDE: Record<PanelConnectionSide, PanelConnectionSide> = {
  top: 'bottom', right: 'left', bottom: 'top', left: 'right',
}

export const center = (rect: Rect): Point => ({ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 })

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

/** Marks the element a connection to `end` is dropped on and drawn from: an
 *  item's frame, or an area's port. Panels are found by their node. */
export const relationEndAttribute = (end: RelationEnd) => ({ 'data-relation-end': JSON.stringify(end) })

/** The element a connection is dragged from: the node's handle layer or the
 *  marked frame around the port, else the port itself. */
export const frameOf = (el: HTMLElement): HTMLElement =>
  el.closest<HTMLElement>('[data-panel-connection-handles-for], [data-relation-end]') ?? el

const pointRect = (p: Point): Rect => ({ left: p.x, top: p.y, right: p.x, bottom: p.y, width: 0, height: 0 })

/** The end an element on the canvas stands for, or null. */
function endOf(el: HTMLElement): RelationEnd | null {
  const { nodeId, activePanelId, relationEnd } = el.dataset
  if (nodeId && activePanelId) return panelEnd(activePanelId)
  return relationEnd ? JSON.parse(relationEnd) as RelationEnd : null
}

/** What under the pointer on this canvas a connection may end on
 *  (`accepts`): a port before anything else, else the topmost. */
export function relationTargetAt(accepts: (end: RelationEnd) => boolean, x: number, y: number, canvasRoot: HTMLElement | null, zoom: number): DropTarget | null {
  const slop = TARGET_SLOP * zoom
  let best: (DropTarget & { z: number }) | null = null
  for (const el of document.querySelectorAll<HTMLElement>('[data-node-id][data-active-panel-id], [data-relation-end]')) {
    if (canvasRoot && el.closest('[data-canvas-container]') !== canvasRoot) continue
    const end = endOf(el)
    if (!end) continue
    const rect = el.getBoundingClientRect()
    if (x < rect.left - slop || x > rect.right + slop || y < rect.top - slop || y > rect.bottom + slop) continue
    if (!accepts(end)) continue
    const z = end.kind === 'area' ? Infinity : Number(el.style.zIndex) || 0
    if (!best || z >= best.z) best = { end, rect, z, nodeId: el.dataset.nodeId }
  }
  return best
}

/** The drag of a connection from `source`, started by `begin` on `button`.
 *  `overlay` draws it and follows the pointer while it runs. */
export function useConnectionDrag(workspaceId: string, source: RelationEnd, button: RefObject<HTMLButtonElement | null>) {
  const [drag, setDrag] = useState<DragState | null>(null)
  const accepts = (end: RelationEnd) => canConnect(workspaceId, source, end)
  const canvasApi = useRelationCanvas()
  const dragging = drag !== null
  // A panel a drop would connect to is outlined by its node; an item or a port
  // draws it itself.
  const targetNodeId = drag?.target?.nodeId ?? null
  const targetKey = drag?.target && !targetNodeId ? relationEndKey(drag.target.end) : null
  useEffect(() => {
    if (!dragging) return
    canvasApi?.getState().setNodeEmphasis('connection-drag', 'dropTarget', targetNodeId ? [targetNodeId] : [])
    useRelationUi.setState({ dropTarget: targetKey })
    return () => {
      canvasApi?.getState().setNodeEmphasis('connection-drag', 'dropTarget', [])
      useRelationUi.setState({ dropTarget: null })
    }
  }, [canvasApi, dragging, targetKey, targetNodeId])

  const begin = (event: React.PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    const node = frameOf(event.currentTarget)
    const canvasRoot = event.currentTarget.closest<HTMLElement>('[data-canvas-container]')
    const pressed = { x: event.clientX, y: event.clientY }
    const rect = node.getBoundingClientRect()
    const zoom = node.offsetWidth > 0 ? rect.width / node.offsetWidth : 1
    setDrag({ source: rect, pressed, pointer: pressed, moved: false, target: null, canvasRoot, zoom })
  }

  const update = (x: number, y: number) => {
    setDrag((current) => {
      if (!current) return null
      const moved = current.moved || Math.hypot(x - current.pressed.x, y - current.pressed.y) > DRAG_THRESHOLD
      const target = moved ? relationTargetAt(accepts, x, y, current.canvasRoot, current.zoom) : null
      return { ...current, pointer: { x, y }, moved, target }
    })
  }

  const finish = async (x: number, y: number) => {
    const current = drag
    setDrag(null)
    if (!current) return
    if (!current.moved && Math.hypot(x - current.pressed.x, y - current.pressed.y) <= DRAG_THRESHOLD) {
      await connectToExisting(workspaceId, source, button.current ? menuAnchorOf(button.current) : undefined)
      return
    }
    const target = relationTargetAt(accepts, x, y, current.canvasRoot, current.zoom)
    if (!target) {
      const rect = current.canvasRoot?.getBoundingClientRect()
      const canvasState = canvasApi?.getState()
      if (!rect || !canvasState) return
      const toCanvas = (point: Point) =>
        viewToCanvas({ x: point.x - rect.left, y: point.y - rect.top }, canvasState.zoomLevel, canvasState.viewportOffset)
      openSurfaceAt(facingSide(current.source, pointRect({ x, y })), toCanvas({ x, y }))
      return
    }
    connect(workspaceId, source, target.end, { a: facingSide(current.source, target.rect), b: facingSide(target.rect, current.source) })
  }

  /** Opens a surface where the connection was dropped, linked from the
   *  source, and focuses it so its type can be picked right away. */
  const openSurfaceAt = (sourceSide: PanelConnectionSide, end: Point) => {
    if (!canvasApi) return
    const host = relationUiHost()
    const doc = host.document(workspaceId)?.getSnapshot()
    const surface = host.placeholder()
    if (!doc || !relationEndExists(doc, source) || !surface) return
    const worktreeId = source.kind === 'panel' ? doc.panels[source.id].worktreeId : undefined
    const placement = panelPlacementAtConnectionEnd(end, surface.defaultSize, [], OPPOSITE_SIDE[sourceSide])
    const at = canvasApi.getState().placeTarget(surface.defaultSize, { position: placement.origin, exact: true })
    const surfaceId = host.createPanel(workspaceId, surface.type, {
      at,
      ...(worktreeId ? { worktreeId } : {}),
    })
    if (!surfaceId) return
    connect(workspaceId, source, panelEnd(surfaceId), { a: sourceSide, b: placement.side })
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

  const overlay = drag && createPortal(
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
      )

  return { begin, dragging, overlay }
}
