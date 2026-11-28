import { useId, useMemo } from 'react'
import type { Point } from '@workspace/canvas/contract'
import { dockStacks, type DockNode, type PanelId, type PanelRelation } from '@workspace/document/contract'
import { panelConnectionMidpoint, panelConnectionPath } from '@workspace/canvas/contract'
import {
  PanelRelationSelector,
  RelationCanvasProvider,
  useRelationUi,
  useRelationsEnabled,
} from '../../../workspace/relations'
import { useClientState, useDocument } from '../../document'
import type { CanvasDragState } from './ports'
import type { ViewNode } from './store'
import { useCanvasRelationOverlayTarget, useCanvasView, useCanvasViewStore } from './context'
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
  const markerPrefix = useId().replace(/[^a-zA-Z0-9_-]/g, '')
  const canvasStore = useCanvasViewStore()
  const overlayTarget = useCanvasRelationOverlayTarget()
  const nodes = useCanvasView((state) => state.nodes)
  const activeTabs = useClientState(workspaceId, (state) => state.activeTabs)
  const panels = useDocument(workspaceId, (doc) => doc.panels)
  const relationMap = useDocument(workspaceId, (doc) => doc.relations)
  const relations = useMemo(() => Object.values(relationMap), [relationMap])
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
      const key = `${source.id}\0${target.id}`
      byNodePair.set(key, {
        key, source, target,
        relation: preview ? { ...relation, waypoint: preview } : relation,
      })
    }
    return [...byNodePair.values()]
  }, [activeTabs, dragGhost, dragSourceNodeId, nodes, panelRelationsEnabled, relations, waypointPreview])

  if (connections.length === 0) return null

  const defaultMarker = `${markerPrefix}-relation`
  const selectors = connections.map((connection) => {
    const sourcePanel = panels[connection.relation.fromPanelId]
    const targetPanel = panels[connection.relation.toPanelId]
    if (!sourcePanel || !targetPanel) return null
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
        relation={connection.relation}
        sourcePanel={sourcePanel}
        targetPanel={targetPanel}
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
        <defs>
          <marker
            id={defaultMarker}
            viewBox="0 0 8 8"
            refX="7"
            refY="4"
            markerWidth="8"
            markerHeight="8"
            orient="auto"
            markerUnits="userSpaceOnUse"
          >
            <path d="M 0 0 L 8 4 L 0 8 z" fill="var(--text-muted)" />
          </marker>
        </defs>
        {connections.map((connection) => {
          const path = panelConnectionPath(
            { origin: connection.source.origin, size: connection.source.size },
            { origin: connection.target.origin, size: connection.target.size },
            connection.relation.fromSide,
            connection.relation.toSide,
            connection.relation.waypoint,
          )
          if (!path) return null
          return (
            <path
              key={connection.key}
              data-panel-connection="relation"
              data-panel-relation-id={connection.relation.id}
              d={path}
              fill="none"
              stroke="var(--text-muted)"
              strokeWidth={2.25}
              strokeLinecap="round"
              markerEnd={`url(#${defaultMarker})`}
              vectorEffect="non-scaling-stroke"
              className="cate-panel-connection"
            />
          )
        })}
      </svg>
      <RelationCanvasProvider canvas={canvasStore} overlayTarget={overlayTarget}>{selectors}</RelationCanvasProvider>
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
