// The relation link grip in a canvas panel's tab bar. Drag it onto another
// panel to connect the two, or onto empty canvas to open a surface there,
// connected, that becomes the type picked in it; a click picks an existing
// panel from a menu. The
// line attaches to whichever sides of the two panels face each other.

import { useState } from 'react'
import { createPortal } from 'react-dom'
import { Spline } from 'lucide-react'
import { viewToCanvas, type Point } from '@workspace/canvas/contract'
import type { RelationSide as PanelConnectionSide } from '@workspace/document/contract'
import { panelConnectionPathFromPoints, panelPlacementAtConnectionEnd } from '@workspace/canvas/contract'
import { addPlaceholderRelation, addRelation } from './actions'
import { connectPanelToExisting } from './connectPanel'
import { relatable, relationUiHost, useRelationCanvas, useRelationsEnabled } from './host'

/** Screen px from a panel edge to where a line ends, just outside the edge. */
const PORT_OFFSET = 8
/** Screen px around a panel that still count as dropping on it. */
const TARGET_SLOP = 16
/** Screen px the pointer moves before a press on the grip becomes a drag. */
const DRAG_THRESHOLD = 4

interface Rect { left: number; top: number; right: number; bottom: number; width: number; height: number }

interface DragState {
  /** The source panel's node on screen. */
  source: Rect
  pressed: { x: number; y: number }
  pointer: { x: number; y: number }
  moved: boolean
  target: { panelId: string; rect: Rect } | null
  canvasRoot: HTMLElement | null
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

/** Where a line leaves `rect` on `side`, just outside the edge. */
function port(rect: Rect, side: PanelConnectionSide): Point {
  const c = center(rect)
  if (side === 'top') return { x: c.x, y: rect.top - PORT_OFFSET }
  if (side === 'bottom') return { x: c.x, y: rect.bottom + PORT_OFFSET }
  if (side === 'left') return { x: rect.left - PORT_OFFSET, y: c.y }
  return { x: rect.right + PORT_OFFSET, y: c.y }
}

const pointRect = (p: Point): Rect => ({ left: p.x, top: p.y, right: p.x, bottom: p.y, width: 0, height: 0 })

/** The relatable panel under the pointer on this canvas, topmost first. */
function targetAt(workspaceId: string, sourcePanelId: string, x: number, y: number, canvasRoot: HTMLElement | null): DragState['target'] {
  const panels = relationUiHost().document(workspaceId)?.getSnapshot().panels ?? {}
  let best: { panelId: string; rect: Rect; z: number } | null = null
  for (const node of document.querySelectorAll<HTMLElement>('[data-node-id][data-active-panel-id]')) {
    if (canvasRoot && node.closest('[data-canvas-container]') !== canvasRoot) continue
    const panelId = node.dataset.activePanelId
    if (!panelId || panelId === sourcePanelId || !panels[panelId] || !relatable(panels[panelId].type)) continue
    const rect = node.getBoundingClientRect()
    if (x < rect.left - TARGET_SLOP || x > rect.right + TARGET_SLOP || y < rect.top - TARGET_SLOP || y > rect.bottom + TARGET_SLOP) continue
    const z = Number(node.style.zIndex) || 0
    if (!best || z >= best.z) best = { panelId, rect, z }
  }
  return best && { panelId: best.panelId, rect: best.rect }
}

/** The grip a canvas panel's tab bar shows; nothing off the canvas or when
 *  relations are off. */
export function PanelRelationHandle({ workspaceId, sourcePanelId, compact = false }: {
  workspaceId: string
  sourcePanelId: string
  compact?: boolean
}) {
  const [drag, setDrag] = useState<DragState | null>(null)
  const canvasApi = useRelationCanvas()
  const enabled = useRelationsEnabled(workspaceId)
  const sourceType = relationUiHost().document(workspaceId)?.getSnapshot().panels[sourcePanelId]?.type

  const begin = (event: React.PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    const node = event.currentTarget.closest<HTMLElement>('[data-node-id]') ?? event.currentTarget
    const canvasRoot = event.currentTarget.closest<HTMLElement>('[data-canvas-container]')
    const pressed = { x: event.clientX, y: event.clientY }
    setDrag({ source: node.getBoundingClientRect(), pressed, pointer: pressed, moved: false, target: null, canvasRoot })
  }

  const update = (x: number, y: number) => {
    setDrag((current) => {
      if (!current) return null
      const moved = current.moved || Math.hypot(x - current.pressed.x, y - current.pressed.y) > DRAG_THRESHOLD
      const target = moved ? targetAt(workspaceId, sourcePanelId, x, y, current.canvasRoot) : null
      return { ...current, pointer: { x, y }, moved, target }
    })
  }

  const finish = async (x: number, y: number) => {
    const current = drag
    setDrag(null)
    if (!current) return
    if (!current.moved && Math.hypot(x - current.pressed.x, y - current.pressed.y) <= DRAG_THRESHOLD) {
      await connectPanelToExisting(workspaceId, sourcePanelId)
      return
    }
    const target = targetAt(workspaceId, sourcePanelId, x, y, current.canvasRoot)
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
    const surface = host.definitions().find((d) => d.placeholder && d.canLiveOnCanvas)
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
    return panelConnectionPathFromPoints(port(drag.source, fromSide), drag.target ? port(drag.target.rect, toSide) : drag.pointer, fromSide, toSide)
  })() : null

  if (!enabled || !canvasApi || !sourceType || !relatable(sourceType)) return null
  return (
    <>
      <button
        type="button"
        data-panel-connection-handle
        aria-label="Connect panel"
        title="Drag to connect to a panel or empty canvas · Click to pick a panel"
        onPointerDown={begin}
        onClick={(event) => { event.preventDefault(); event.stopPropagation() }}
        className={`inline-flex shrink-0 items-center justify-center rounded-[var(--node-tab-radius,6px)] px-1 text-muted hover:bg-hover hover:text-focus-blue ${compact ? 'h-[22px] min-w-[22px]' : 'h-6 min-w-6'} ${drag ? 'bg-hover text-focus-blue' : ''}`}
        style={{ cursor: 'grab' }}
      >
        <Spline size={compact ? 12 : 13} />
      </button>
      {drag && createPortal(
        <div
          className={`fixed inset-0 z-[10000] ${drag.moved ? 'cursor-crosshair' : ''}`}
          data-panel-connection-drag
          onPointerMove={(event) => update(event.clientX, event.clientY)}
          onPointerUp={(event) => { void finish(event.clientX, event.clientY) }}
        >
          {drag.target && (
            <span
              data-panel-connection-target={drag.target.panelId}
              className="pointer-events-none fixed rounded-[10px] ring-2 ring-focus-blue/70"
              style={{ left: drag.target.rect.left, top: drag.target.rect.top, width: drag.target.rect.width, height: drag.target.rect.height }}
            />
          )}
          {preview && (
            <svg className="pointer-events-none absolute inset-0 h-full w-full" aria-hidden>
              <path d={preview} fill="none" stroke="var(--focus-blue)" strokeWidth="1.75" strokeOpacity="0.8" strokeLinecap="round" />
            </svg>
          )}
        </div>,
        document.body,
      )}
    </>
  )
}
