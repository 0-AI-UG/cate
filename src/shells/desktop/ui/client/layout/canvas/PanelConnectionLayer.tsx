import { useEffect, useMemo, useState } from 'react'
import { AREA_PORTS, dockStacks, itemKey, itemsOf, pairedRelations, panelEnd, relationCurve, relationEndKey, type DockNode, type PanelId, type Relation, type RelationEnd, type RelationRects } from '@workspace/document/contract'
import { nearestOnCurve, panelConnectionCurvePath, viewToCanvas, type PanelConnectionCurve, type Point } from '@workspace/canvas/contract'
import { relationHighlight } from '@workspace/relations/contract'
import {
  pressRelation,
  RelationRemoveMark,
  useRelationUi,
  useRelationsEnabled,
} from '../../../workspace/relations'
import { activeTabOf } from '@client/host'
import { useClientState, useDocument } from '../../document'
import type { CanvasDragState } from './ports'
import type { ViewNode } from './store'
import { useCanvasView, useCanvasViewStore } from './context'
import { useCanvasDrag } from './dragState'
import { liveItemRect, useItemGesture } from './items/gesture'
import { canvasContainerFor } from './parts/dom'
import { useCanvasUi } from './uiState'

interface RenderedConnection {
  relation: Relation
  curve: PanelConnectionCurve
}

const EMPTY_RELATIONS: Relation[] = []
/** Screen px across a line that count as on it. */
const HIT_WIDTH = 16

/** The panel each stack shows: its active tab, else its first. */
export function visiblePanelIds(dock: DockNode, activeTabs: Readonly<Record<string, PanelId>>): PanelId[] {
  return dockStacks(dock).flatMap((stack) => {
    const shown = activeTabOf(activeTabs, stack)
    return shown ? [shown] : []
  })
}

export function PanelConnectionLayer({ workspaceId, canvasId }: { workspaceId: string; canvasId: string }) {
  const canvasStore = useCanvasViewStore()
  const nodes = useCanvasView((state) => state.nodes)
  const selection = useCanvasView((state) => state.selection)
  const selectedItems = useCanvasView((state) => state.selectedItems)
  const activeTabs = useClientState(workspaceId, (state) => state.activeTabs)
  const relationMap = useDocument(workspaceId, (doc) => doc.relations)
  const canvas = useDocument(workspaceId, (doc) => doc.canvases[canvasId])
  const moving = useItemGesture((state) => state.moving)
  const resizing = useItemGesture((state) => state.resizing)
  const relations = useMemo(() => Object.values(relationMap), [relationMap])
  /** The line under the pointer, and the pointer in canvas space. */
  const [hover, setHover] = useState<{ id: string; at: Point } | null>(null)
  const hoveredId = hover?.id ?? null
  const handTool = useCanvasUi((state) => state.activeTool === 'hand')
  // Zoomed out, a line stays as wide to hit and its mark as large. In steps, so
  // a zoom does not draw every frame, and a glide none until it lands.
  const enlarge = useCanvasView((state) => Math.max(1, Math.round(4 / state.zoomLevel) / 4),
    (a, b) => a === b || canvasStore.getState().gliding)
  const waypointPreview = useRelationUi((state) => state.waypointPreview)
  const panelRelationsEnabled = useRelationsEnabled(workspaceId)
  const ghosted = useCanvasDrag(selectGhosted)

  const { connections, panelToNode } = useMemo(() => {
    const enabledRelations = panelRelationsEnabled ? relations : EMPTY_RELATIONS
    const panelToNode = new Map<string, ViewNode>()
    for (const node of Object.values(nodes)) {
      if (node.animationState === 'exiting') continue
      let renderedNode = node
      // A dragged node's connections follow its ghost on this canvas, and
      // hide while it is anywhere else.
      if (node.id in ghosted) {
        const ghost = ghosted[node.id]
        if (!ghost) continue
        const origin = { x: ghost.x, y: ghost.y }
        renderedNode = { ...node, origin, rect: { origin, size: node.size } }
      }
      for (const panelId of visiblePanelIds(node.dock, activeTabs)) panelToNode.set(panelId, renderedNode)
    }

    const rects: RelationRects = {
      panel: (id) => {
        const node = panelToNode.get(id)
        return node && { origin: node.origin, size: node.size }
      },
      // An item being moved or resized carries its lines along.
      item: (kind, id) => {
        const rect = canvas && itemsOf(canvas, kind)[id]?.rect
        return rect && liveItemRect({ moving, resizing }, canvasId, kind, id, rect)
      },
    }
    // Panels sharing a node share its lines.
    const drawnEnd = (end: RelationEnd) => end.kind === 'panel' ? `node:${panelToNode.get(end.id)?.id}` : relationEndKey(end)
    const paired = pairedRelations(enabledRelations)
    const byEnds = new Map<string, RenderedConnection>()
    for (const relation of enabledRelations) {
      const from = drawnEnd(relation.from)
      const to = drawnEnd(relation.to)
      if (from === to) continue
      const preview = waypointPreview[relation.id]
      const curve = relationCurve(preview ? { ...relation, waypoint: preview } : relation, rects, paired.has(relation.id))
      if (curve) byEnds.set(`${from} ${to}`, { relation, curve })
    }
    return { connections: [...byEnds.values()], panelToNode }
  }, [activeTabs, canvas, canvasId, ghosted, moving, nodes, panelRelationsEnabled, relations, resizing, waypointPreview])

  // A selected node lights up what flows to and from each panel it shows, a
  // selected item what flows to and from it (relationHighlight, the walk every
  // consumer uses); a hovered curve lights up just itself.
  const highlight = useMemo(() => {
    if (!panelRelationsEnabled) return null
    const panels = selection.flatMap((nodeId) => {
      const node = nodes[nodeId]
      return node ? visiblePanelIds(node.dock, activeTabs).map(panelEnd) : []
    })
    const items = selectedItems.flatMap(({ kind, id }): RelationEnd[] => kind === 'area' ? AREA_PORTS.map((port) => ({ kind, id, port })) : [{ kind, id }])
    return relationHighlight([...panels, ...items], relations)
  }, [activeTabs, nodes, panelRelationsEnabled, relations, selectedItems, selection])
  const isEmphasized = (connection: RenderedConnection) =>
    hoveredId === connection.relation.id || !!highlight?.relationIds.has(connection.relation.id)
  // The lit ends and the hovered curve's are outlined by their nodes and items.
  const hovered = connections.find((connection) => connection.relation.id === hoveredId)
  const connectedIds = [...new Set([
    ...highlight?.ends ?? [],
    ...(hovered ? [hovered.relation.from, hovered.relation.to] : []),
  ].flatMap((end) => (end.kind === 'panel' ? panelToNode.get(end.id)?.id ?? [] : itemKey(end.kind, end.id))))].sort()
  const connectedKey = connectedIds.join('\n')
  useEffect(() => {
    const store = canvasStore.getState()
    store.setEmphasis('connections', 'connected', connectedKey ? connectedKey.split('\n') : [])
  }, [canvasStore, connectedKey])
  useEffect(() => () => canvasStore.getState().setEmphasis('connections', 'connected', []), [canvasStore])

  if (connections.length === 0) return null

  const pointAt = (event: React.MouseEvent): Point => {
    const box = canvasContainerFor(canvasId)?.getBoundingClientRect()
    const { zoomLevel, viewportOffset } = canvasStore.getState()
    return viewToCanvas({ x: event.clientX - (box?.left ?? 0), y: event.clientY - (box?.top ?? 0) }, zoomLevel, viewportOffset)
  }

  return (
    <>
      <svg
        aria-hidden
        data-panel-connection-layer
        width="1"
        height="1"
        style={{ position: 'absolute', left: 0, top: 0, overflow: 'visible', pointerEvents: 'none', zIndex: 500 }}
      >
        {connections.map((connection) => {
          const path = panelConnectionCurvePath(connection.curve)
          const emphasized = isEmphasized(connection)
          const follow = (event: React.MouseEvent) => { if (!event.buttons) setHover({ id: connection.relation.id, at: pointAt(event) }) }
          const color = emphasized ? 'var(--focus-blue)' : 'var(--text-muted)'
          return (
            <g key={connection.relation.id}>
              <path
                data-panel-connection-hit={connection.relation.id}
                d={path}
                fill="none"
                stroke="transparent"
                strokeWidth={HIT_WIDTH * enlarge}
                // Under the hand tool a press pans.
                style={{ pointerEvents: handTool ? 'none' : 'stroke', cursor: 'pointer' }}
                onMouseEnter={follow}
                onMouseMove={follow}
                onMouseLeave={() => setHover((now) => (now?.id === connection.relation.id ? null : now))}
                onPointerDown={(event) => pressRelation(event, {
                  workspaceId, relationId: connection.relation.id, midpoint: connection.curve.midpoint, zoom: canvasStore.getState().zoomLevel,
                })}
                onMouseDown={(event) => event.stopPropagation()}
                onClick={(event) => event.stopPropagation()}
              >
                <title>Click to remove, drag to bend</title>
              </path>
              <path
                data-panel-connection="relation"
                data-panel-relation-id={connection.relation.id}
                d={path}
                fill="none"
                stroke={color}
                strokeWidth={emphasized ? 1.75 : 1.25}
                className="cate-panel-connection"
                style={{ transition: 'stroke-width 150ms ease, stroke 150ms ease', pointerEvents: 'none' }}
              />
              <polygon
                data-panel-connection-arrow={connection.relation.id}
                points={connection.curve.arrow.map((point) => `${point.x},${point.y}`).join(' ')}
                fill={color}
                style={{ transition: 'fill 150ms ease', pointerEvents: 'none' }}
              />
            </g>
          )
        })}
      </svg>
      {connections.map(({ relation, curve }) => (
        <RelationRemoveMark
          key={relation.id}
          workspaceId={workspaceId}
          relationId={relation.id}
          at={hover?.id === relation.id ? nearestOnCurve(curve, hover.at) : curve.midpoint}
          shown={hover?.id === relation.id && !waypointPreview[relation.id]}
          scale={enlarge}
        />
      ))}
    </>
  )
}

const selectGhosted = (state: CanvasDragState) => state.ghosted
