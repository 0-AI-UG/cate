import { useMemo, useState } from 'react'
import type { Point } from '@workspace/canvas/contract'
import { dockStacks, type DockNode, type PanelId, type PanelRelation } from '@workspace/document/contract'
import { panelConnectionCurve, panelConnectionCurvePath, panelConnectionMidpoint } from '@workspace/canvas/contract'
import {
  PanelRelationSelector,
  manageConnection,
  RelationCanvasProvider,
  useRelationUi,
  useRelationsEnabled,
} from '../../../workspace/relations'
import { useClientState, useDocument } from '../../document'
import type { CanvasDragState } from './ports'
import type { ViewNode } from './store'
import { useCanvasView, useCanvasViewStore } from './context'
import { useCanvasDrag } from './dragState'

interface RenderedConnection {
  key: string
  source: ViewNode
  target: ViewNode
  relation: PanelRelation
}

const EMPTY_RELATIONS: PanelRelation[] = []

/** The panel each stack shows: its active tab, else its first. */
function visiblePanelIds(dock: DockNode, activeTabs: Readonly<Record<string, PanelId>>): PanelId[] {
  return dockStacks(dock).flatMap((stack) => {
    const active = activeTabs[stack.id]
    const shown = active && stack.panels.includes(active) ? active : stack.panels[0]
    return shown ? [shown] : []
  })
}

export function PanelConnectionLayer({ workspaceId }: { workspaceId: string }) {
  const canvasStore = useCanvasViewStore()
  const nodes = useCanvasView((state) => state.nodes)
  const selection = useCanvasView((state) => state.selection)
  const activeTabs = useClientState(workspaceId, (state) => state.activeTabs)
  const relationMap = useDocument(workspaceId, (doc) => doc.relations)
  const relations = useMemo(() => Object.values(relationMap), [relationMap])
  const [hoveredId, setHoveredId] = useState<string | null>(null)
  const waypointPreview = useRelationUi((state) => state.waypointPreview)
  const panelRelationsEnabled = useRelationsEnabled(workspaceId)
  const dragSourceNodeId = useCanvasDrag(selectSourceNode)
  const dragGhost = useCanvasDrag(selectGhostOrigin)

  const connections = useMemo(() => {
    const enabledRelations = panelRelationsEnabled ? relations : EMPTY_RELATIONS
    const panelToNode = new Map<string, ViewNode>()
    for (const node of Object.values(nodes)) {
      if (node.animationState === 'exiting') continue
      let renderedNode = node
      // A dragged node's connections follow its ghost on this canvas, and
      // hide while it is anywhere else.
      if (dragSourceNodeId === node.id) {
        if (!dragGhost) continue
        const origin = { x: dragGhost.x, y: dragGhost.y }
        renderedNode = { ...node, origin, rect: { origin, size: node.size } }
      }
      for (const panelId of visiblePanelIds(node.dock, activeTabs)) panelToNode.set(panelId, renderedNode)
    }

    const byNodePair = new Map<string, RenderedConnection>()
    for (const relation of enabledRelations) {
      const preview = waypointPreview[relation.id]
      const source = panelToNode.get(relation.fromPanelId)
      const target = panelToNode.get(relation.toPanelId)
      if (!source || !target || source.id === target.id) continue
      const key = JSON.stringify([source.id, target.id].sort())
      byNodePair.set(key, {
        key, source, target,
        relation: preview ? { ...relation, waypoint: preview } : relation,
      })
    }
    return [...byNodePair.values()]
  }, [activeTabs, dragGhost, dragSourceNodeId, nodes, panelRelationsEnabled, relations, waypointPreview])

  if (connections.length === 0) return null

  const isEmphasized = (connection: RenderedConnection) =>
    hoveredId === connection.relation.id || selection.includes(connection.source.id) || selection.includes(connection.target.id)
  const outlined = new Map<string, ViewNode>()
  for (const connection of connections) {
    if (!isEmphasized(connection)) continue
    for (const node of [connection.source, connection.target]) {
      if (!selection.includes(node.id)) outlined.set(node.id, node)
    }
  }

  const selectors = connections.map((connection) => {
    if (!selection.includes(connection.source.id) && !selection.includes(connection.target.id)) return null
    const position = panelConnectionMidpoint(
      { origin: connection.source.origin, size: connection.source.size },
      { origin: connection.target.origin, size: connection.target.size },
      connection.relation.fromSide,
      connection.relation.toSide,
      connection.relation.waypoint,
    )
    if (!position) return null
    return (
      <PanelRelationSelector
        key={`${connection.key}-selector`}
        workspaceId={workspaceId}
        relationId={connection.relation.id}
        position={position}
      />
    )
  })

  return (
    <>
      <svg
        aria-hidden
        data-panel-connection-layer
        width="1"
        height="1"
        style={{ position: 'absolute', left: 0, top: 0, overflow: 'visible', pointerEvents: 'none', zIndex: 500 }}
      >
        {[...outlined.values()].map((node) => (
          <rect
            key={`outline-${node.id}`}
            data-panel-connection-outline={node.id}
            x={node.origin.x - 3}
            y={node.origin.y - 3}
            width={node.size.width + 6}
            height={node.size.height + 6}
            rx={13}
            fill="none"
            stroke="var(--focus-blue)"
            strokeWidth={1}
            strokeOpacity={0.4}
            vectorEffect="non-scaling-stroke"
            style={{ pointerEvents: 'none' }}
          />
        ))}
        {connections.map((connection) => {
          const fullCurve = panelConnectionCurve(
            { origin: connection.source.origin, size: connection.source.size },
            { origin: connection.target.origin, size: connection.target.size },
            connection.relation.fromSide,
            connection.relation.toSide,
            connection.relation.waypoint,
          )
          if (!fullCurve) return null
          const path = panelConnectionCurvePath(fullCurve)
          const emphasized = isEmphasized(connection)
          const color = emphasized ? 'var(--focus-blue)' : 'var(--text-muted)'
          return (
            <g key={connection.key}>
              <path
                data-panel-connection-hit={connection.relation.id}
                d={path}
                fill="none"
                stroke="transparent"
                strokeWidth={14}
                vectorEffect="non-scaling-stroke"
                style={{ pointerEvents: 'stroke', cursor: 'pointer' }}
                onMouseEnter={() => setHoveredId(connection.relation.id)}
                onMouseLeave={() => setHoveredId((id) => (id === connection.relation.id ? null : id))}
                onMouseDown={(event) => event.stopPropagation()}
                onClick={(event) => {
                  event.stopPropagation()
                  void manageConnection(workspaceId, connection.relation.id)
                }}
              />
              <path
                data-panel-connection="relation"
                data-panel-relation-id={connection.relation.id}
                d={path}
                fill="none"
                stroke={color}
                strokeWidth={emphasized ? 1.75 : 1.25}
                vectorEffect="non-scaling-stroke"
                className="cate-panel-connection"
                style={{ transition: 'stroke-width 150ms ease, stroke 150ms ease', pointerEvents: 'none' }}
              />
            </g>
          )
        })}
      </svg>
      <RelationCanvasProvider canvas={canvasStore}>{selectors}</RelationCanvasProvider>
    </>
  )
}

const selectSourceNode = (state: CanvasDragState): string | null => (state.dragging ? state.sourceNodeId : null)

// A stable object per ghost position so the selector result compares equal.
let lastGhost: Point | null = null
const selectGhostOrigin = (state: CanvasDragState): Point | null => {
  const origin = state.dragging ? state.ghostOrigin ?? null : null
  if (!origin) return (lastGhost = null)
  if (lastGhost && lastGhost.x === origin.x && lastGhost.y === origin.y) return lastGhost
  return (lastGhost = { x: origin.x, y: origin.y })
}
