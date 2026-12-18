import { useEffect, useMemo, useState } from 'react'
import { dockStacks, pairedRelations, relationCurve, relationEndKey, type DockNode, type PanelId, type Relation, type RelationEnd } from '@workspace/document/contract'
import { panelConnectionCurvePath, type PanelConnectionCurve, type Rect } from '@workspace/canvas/contract'
import { relationHighlight } from '@workspace/relations/contract'
import {
  PanelRelationSelector,
  RelationCanvasProvider,
  useRelationUi,
  useRelationsEnabled,
} from '../../../workspace/relations'
import { activeTabOf } from '@client/host'
import { useClientState, useDocument } from '../../document'
import type { CanvasDragState } from './ports'
import type { ViewNode } from './store'
import { useCanvasView, useCanvasViewStore } from './context'
import { useCanvasDrag } from './dragState'
import { useItemGesture } from './items/gesture'

interface RenderedConnection {
  relation: Relation
  curve: PanelConnectionCurve
}

const EMPTY_RELATIONS: Relation[] = []

/** The panel each stack shows: its active tab, else its first. */
function visiblePanelIds(dock: DockNode, activeTabs: Readonly<Record<string, PanelId>>): PanelId[] {
  return dockStacks(dock).flatMap((stack) => {
    const shown = activeTabOf(activeTabs, stack)
    return shown ? [shown] : []
  })
}

export function PanelConnectionLayer({ workspaceId, canvasId }: { workspaceId: string; canvasId: string }) {
  const canvasStore = useCanvasViewStore()
  const nodes = useCanvasView((state) => state.nodes)
  const selection = useCanvasView((state) => state.selection)
  const activeTabs = useClientState(workspaceId, (state) => state.activeTabs)
  const relationMap = useDocument(workspaceId, (doc) => doc.relations)
  const areas = useDocument(workspaceId, (doc) => doc.canvases[canvasId]?.areas)
  const notes = useDocument(workspaceId, (doc) => doc.canvases[canvasId]?.notes)
  const moving = useItemGesture((state) => state.moving)
  const resizing = useItemGesture((state) => state.resizing)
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

    // An area or note being moved or resized carries its lines along.
    const itemRect = (kind: 'area' | 'note', id: string): Rect | undefined => {
      const rect = (kind === 'area' ? areas : notes)?.[id]?.rect
      if (!rect) return undefined
      if (resizing?.kind === kind && resizing.id === id) return resizing.rect
      const follows = moving?.canvasId === canvasId && (kind === 'area' ? moving.areas : moving.notes).has(id)
      return follows ? { origin: { x: rect.origin.x + moving.dx, y: rect.origin.y + moving.dy }, size: rect.size } : rect
    }
    const rects = {
      panel: (id: string) => {
        const node = panelToNode.get(id)
        return node && { origin: node.origin, size: node.size }
      },
      area: (id: string) => itemRect('area', id),
      note: (id: string) => itemRect('note', id),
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
  }, [activeTabs, areas, canvasId, ghosted, moving, nodes, notes, panelRelationsEnabled, relations, resizing, waypointPreview])

  // A selected node lights up what flows to and from each panel it shows
  // (relationHighlight, the walk every consumer uses); a hovered curve
  // lights up just itself.
  const highlight = useMemo(() => {
    if (!panelRelationsEnabled) return null
    const selected = selection.flatMap((nodeId) => {
      const node = nodes[nodeId]
      return node ? visiblePanelIds(node.dock, activeTabs) : []
    })
    return relationHighlight(selected, relations)
  }, [activeTabs, nodes, panelRelationsEnabled, relations, selection])
  const isEmphasized = (connection: RenderedConnection) =>
    hoveredId === connection.relation.id || !!highlight?.relationIds.has(connection.relation.id)
  // The lit panels and the hovered curve's ends are outlined by their nodes.
  const hovered = connections.find((connection) => connection.relation.id === hoveredId)
  const connectedIds = [...new Set([
    ...[...highlight?.panelIds ?? []].flatMap((id) => panelToNode.get(id)?.id ?? []),
    ...(hovered ? [hovered.relation.from, hovered.relation.to] : []).flatMap((end) => (end.kind === 'panel' ? panelToNode.get(end.id)?.id ?? [] : [])),
  ])].sort()
  const connectedKey = connectedIds.join('\n')
  useEffect(() => {
    const store = canvasStore.getState()
    store.setNodeEmphasis('connections', 'connected', connectedKey ? connectedKey.split('\n') : [])
  }, [canvasStore, connectedKey])
  useEffect(() => () => canvasStore.getState().setNodeEmphasis('connections', 'connected', []), [canvasStore])

  if (connections.length === 0) return null

  const selectors = connections.map(({ relation, curve }) => (
    <PanelRelationSelector key={relation.id} workspaceId={workspaceId} relationId={relation.id} position={curve.midpoint} />
  ))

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
          const color = emphasized ? 'var(--focus-blue)' : 'var(--text-muted)'
          return (
            <g key={connection.relation.id}>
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
                points={connection.curve.arrow.map((point) => `${point.x},${point.y}`).join(' ')}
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
