import { useEffect, useMemo, useState } from 'react'
import { dockStacks, type DockNode, type PanelId, type PanelRelation } from '@workspace/document/contract'
import { panelConnectionCurve, panelConnectionCurvePath, panelConnectionMidpoint } from '@workspace/canvas/contract'
import { relationHighlight } from '@workspace/relations/contract'
import {
  PanelRelationSelector,
  RelationCanvasProvider,
  relationRoleOf,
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
  const panels = useDocument(workspaceId, (doc) => doc.panels)
  const relations = useMemo(() => Object.values(relationMap), [relationMap])
  const [hoveredId, setHoveredId] = useState<string | null>(null)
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
    return { connections: [...byNodePair.values()], panelToNode }
  }, [activeTabs, ghosted, nodes, panelRelationsEnabled, relations, waypointPreview])

  // A selected node lights up the relation graph of each panel it shows
  // (relationHighlight, the walk every consumer uses); a hovered curve
  // lights up just itself.
  const highlight = useMemo(() => {
    if (!panelRelationsEnabled) return null
    const selected = selection.flatMap((nodeId) => {
      const node = nodes[nodeId]
      return node ? visiblePanelIds(node.dock, activeTabs) : []
    })
    return relationHighlight(selected, relations, (id) => panels[id], relationRoleOf)
  }, [activeTabs, nodes, panelRelationsEnabled, panels, relations, selection])
  const isEmphasized = (connection: RenderedConnection) =>
    hoveredId === connection.relation.id || !!highlight?.relationIds.has(connection.relation.id)
  // The lit panels and the hovered curve's ends are outlined by their nodes.
  const hovered = connections.find((connection) => connection.relation.id === hoveredId)
  const connectedIds = [...new Set([
    ...[...highlight?.panelIds ?? []].flatMap((id) => panelToNode.get(id)?.id ?? []),
    ...(hovered ? [hovered.source.id, hovered.target.id] : []),
  ])].sort()
  const connectedKey = connectedIds.join('\n')
  useEffect(() => {
    const store = canvasStore.getState()
    store.setNodeEmphasis('connections', 'connected', connectedKey ? connectedKey.split('\n') : [])
  }, [canvasStore, connectedKey])
  useEffect(() => () => canvasStore.getState().setNodeEmphasis('connections', 'connected', []), [canvasStore])

  if (connections.length === 0) return null

  const selectors = connections.map((connection) => {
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
                style={{ pointerEvents: 'stroke' }}
                onMouseEnter={() => setHoveredId(connection.relation.id)}
                onMouseLeave={() => setHoveredId((id) => (id === connection.relation.id ? null : id))}
                onMouseDown={(event) => event.stopPropagation()}
                onClick={(event) => event.stopPropagation()}
              />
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
                points={fullCurve.arrow.map((point) => `${point.x},${point.y}`).join(' ')}
                fill={color}
                style={{ transition: 'fill 150ms ease', pointerEvents: 'none' }}
              />
            </g>
          )
        })}
      </svg>
      <RelationCanvasProvider canvas={canvasStore}>{selectors}</RelationCanvasProvider>
    </>
  )
}

const selectGhosted = (state: CanvasDragState) => state.ghosted
