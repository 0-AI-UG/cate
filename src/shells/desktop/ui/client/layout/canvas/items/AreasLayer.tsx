// Canvas areas (architecture 9.3): each a raised floor behind the nodes with
// its header along the top. Dragging the header moves the area with what it
// holds; its edges resize it; the header switches its worktree, and its menu
// names, colors and removes it. Context flows into it by the port on its left
// edge and out by the one on its right. What an area holds is derived from position,
// so nothing here stores it.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { clientUi } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { documentStoreFor } from '@client/document'
import { moveArea, removeArea, updateArea } from '@client/host'
import { agentPhase, type AgentPanelStates } from '@services/agents/contract'
import { areaPortRect, largestFirst, type Point } from '@workspace/canvas/contract'
import { isReadyWorktree } from '@workspace/repository/contract'
import { AREA_PORTS, areaColorKey, areaHoldings, areaWorktree, type AreaPatch, type CanvasArea } from '@workspace/document/contract'
import { useDocument } from '../../../document'
import { InlineEditInput } from '../../../../workspace/files'
import { RelationCanvasProvider, RelationPort } from '../../../../workspace/relations'
import { useRepositoryUi, useTheme, useWorktreeColor, useWorktrees, WorktreeSwitch } from '../../../../workspace/repository'
import { useAgentPanels } from '../../../../services/agents/useAgentPanels'
import { MoreButton, Tooltip } from '../../../../kernel/interaction'
import { NodeResizeOverlay } from '../NodeResizeOverlay'
import { useCanvasViewStore } from '../context'
import { canMoveNode } from '../rules'
import { endEditing, moveDelta, pressesItem, startItemResize, trackMove, useItemEditing, useItemGesture, useItemMenu, useMoveOffset } from './gesture'
import { showItemMenu } from './itemMenu'
import { openAreaChanges } from '@panels/review/client'

/** Fits the room a new area leaves around its nodes (`newAreaRect`). */
const AREA_HEADER_HEIGHT = 36
const AREA_CORNER_RADIUS = 16
const PORT_LABELS = {
  in: 'Context into this area. Drag to or from it to connect',
  out: 'Context out of this area. Drag to or from it to connect',
}
const AREA_MIN = { width: 240, height: 160 }

interface LayerProps {
  workspaceId: string
  canvasId: string
}

export function AreasLayer({ workspaceId, canvasId }: LayerProps): React.ReactElement | null {
  const areas = useDocument(workspaceId, (d) => d.canvases[canvasId]?.areas)
  // Larger areas first, so a nested area draws (and takes presses) on top.
  const ordered = useMemo(() => largestFirst(Object.values(areas ?? {})), [areas])
  if (!ordered.length) return null
  return (
    <>
      {ordered.map((area, index) => (
        <Area key={area.id} workspaceId={workspaceId} canvasId={canvasId} area={area} z={index} />
      ))}
    </>
  )
}

interface AreaStats { running: number; waiting: number; additions: number; deletions: number }
const NO_STATS: AreaStats = { running: 0, waiting: 0, additions: 0, deletions: 0 }
const sameStats = (a: AreaStats, b: AreaStats) =>
  a.running === b.running && a.waiting === b.waiting && a.additions === b.additions && a.deletions === b.deletions
const sameList = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i])

function Area({ workspaceId, canvasId, area, z }: LayerProps & { area: CanvasArea; z: number }): React.ReactElement {
  const store = useCanvasViewStore()
  const theme = useTheme()
  const boundId = useDocument(workspaceId, (d) => areaWorktree(d, area))
  const panels = useDocument(workspaceId, (d) => areaHoldings(d, canvasId, area.id).panels, sameList)
  const stats = useAgentPanels(workspaceId, useCallback((states: AgentPanelStates) => {
    if (!panels.length) return NO_STATS
    const out = { ...NO_STATS }
    for (const id of panels) {
      const state = states[id]
      const phase = agentPhase(state)
      if (phase === 'running') out.running++
      else if (phase === 'attention' || phase === 'blocked') out.waiting++
      out.additions += state?.changedLines?.additions ?? 0
      out.deletions += state?.changedLines?.deletions ?? 0
    }
    return out
  }, [panels]), sameStats)

  const offset = useMoveOffset(canvasId, 'area', area.id)
  const resizing = useItemGesture((s) => s.resizing?.kind === 'area' && s.resizing.id === area.id ? s.resizing.rect : null)
  const editing = useItemEditing('area', area.id)
  const rect = resizing ?? area.rect
  const x = rect.origin.x + (offset?.dx ?? 0)
  const y = rect.origin.y + (offset?.dy ?? 0)

  // A worktree highlighted in the switch's menu tints the area while it is.
  const [previewId, setPreviewId] = useState<string | null>(null)
  const color = useWorktreeColor(useDocument(workspaceId, (d) => areaColorKey(d, previewId ? { ...area, worktreeId: previewId } : area)))

  const patch = useCallback((next: AreaPatch) => { updateArea(workspaceId, canvasId, area.id, next) }, [workspaceId, canvasId, area.id])

  const startMove = useCallback((e: React.MouseEvent) => {
    if (!pressesItem(e)) return
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    if (!doc) return
    const held = areaHoldings(doc, canvasId, area.id)
    const view = store.getState()
    const nodes = held.nodes.filter((id) => canMoveNode(view.nodes[id]))
    let by: Point = { x: 0, y: 0 }
    trackMove(e, view.zoomLevel, (delta, snap) => {
      by = moveDelta(area.rect.origin, delta, snap)
      useItemGesture.setState({ moving: { canvasId, areas: new Set([area.id, ...held.areas]), notes: new Set(held.notes.map((n) => n.id)), dx: by.x, dy: by.y } })
      store.getState().previewRects(nodes.map((id) => {
        const r = doc.canvases[canvasId].nodes[id].rect
        return { nodeId: id, rect: { origin: { x: r.origin.x + by.x, y: r.origin.y + by.y }, size: r.size } }
      }))
    }, (keep) => {
      if (keep) moveArea(workspaceId, canvasId, area.id, by, (id) => canMoveNode(store.getState().nodes[id]))
      store.getState().clearPreview()
      useItemGesture.setState({ moving: null })
    })
  }, [workspaceId, canvasId, area.id, area.rect, store])

  const openChanges = useCallback(() => {
    if (!openAreaChanges(workspaceId, area.id)) clientUi().showError('Could not open the changes in this area')
  }, [workspaceId, area.id])

  // The header's menu: shown on a right click (the canvas sends
  // `useItemMenu`) and from its "⋯" button.
  const [menuOpen, setMenuOpen] = useState(false)
  const showAreaMenu = useCallback(async (anchor?: MenuAnchor) => {
    setMenuOpen(true)
    const picked = await showItemMenu((swatches) => [
      { id: 'rename', label: 'Rename' },
      { id: 'review', label: 'Review Changes', enabled: panels.length > 0 || !!boundId },
      { type: 'separator' },
      // A bound area draws in its worktree's color.
      ...(boundId ? [] : [swatches, { type: 'separator' as const }]),
      { id: 'remove', label: 'Remove Area' },
    ], { label: 'Area menu', anchor, color: area.color, onColor: (color) => patch({ color }) })
    setMenuOpen(false)
    if (!picked) return
    if (picked === 'rename') useItemGesture.getState().setEditing({ kind: 'area', id: area.id })
    else if (picked === 'review') openChanges()
    else if (picked === 'remove') removeArea(workspaceId, canvasId, area.id)
  }, [panels.length, boundId, area.color, area.id, workspaceId, canvasId, patch, openChanges])

  const headerRef = useItemMenu<HTMLDivElement>(showAreaMenu)

  return (
    <>
    <div
      data-canvas-area-id={area.id}
      style={{
        position: 'absolute', left: x, top: y, width: rect.size.width, height: rect.size.height, zIndex: 10 + z,
        border: 'var(--hairline) solid var(--border-subtle)', borderRadius: AREA_CORNER_RADIUS, pointerEvents: 'none',
        background: color
          ? `color-mix(in srgb, ${color} 6%, var(--canvas-bg))`
          : `color-mix(in srgb, white ${theme.type === 'dark' ? 2.5 : 14}%, var(--canvas-bg))`,
      }}
    >
      <NodeResizeOverlay
        onResizeStart={(e, edge) => startItemResize(e, edge, store, { canvasId, kind: 'area', id: area.id, rect: area.rect }, AREA_MIN, (next) => patch({ rect: next }))}
      />
      <div
        ref={headerRef}
        data-canvas-item="area"
        onMouseDown={startMove}
        onDoubleClick={(e) => {
          if (!(e.target as HTMLElement).closest('button')) useItemGesture.getState().setEditing({ kind: 'area', id: area.id })
        }}
        className="flex items-center gap-2.5 overflow-hidden pl-3.5 pr-2 select-none text-[12px]"
        style={{ height: AREA_HEADER_HEIGHT, cursor: 'grab', pointerEvents: 'auto' }}
      >
        {editing
          ? <AreaTitleInput area={area} onRename={(title) => patch({ title })} />
          : <span className="min-w-0 truncate font-medium text-primary">{area.title || 'Untitled'}</span>}
        <AreaWorktreeSwitch boundId={boundId} onBind={(worktreeId) => patch({ worktreeId })} onPreview={setPreviewId} />
        <div className="flex-1" />
        {stats.running > 0 && <span className="shrink-0 text-muted">{stats.running} working</span>}
        {stats.waiting > 0 && <span className="shrink-0 text-warning">{stats.waiting} waiting</span>}
        {(stats.additions > 0 || stats.deletions > 0) && (
          <Tooltip label="Review the changes in this area">
            <button
              type="button"
              aria-label="Review the changes in this area"
              onClick={openChanges}
              className="shrink-0 rounded-md px-1 py-0.5 font-mono text-[11px] tabular-nums hover:bg-hover"
            >
              <span className="text-git-added">+{stats.additions}</span> <span className="text-git-deleted">−{stats.deletions}</span>
            </button>
          </Tooltip>
        )}
        <MoreButton
          label="Area menu"
          open={menuOpen}
          onOpen={(anchor) => void showAreaMenu(anchor)}
          className={`flex h-[22px] w-[22px] shrink-0 items-center justify-center rounded-md hover:bg-hover hover:text-primary ${menuOpen ? 'bg-hover text-primary' : 'text-muted'}`}
        />
      </div>
    </div>
    {/* Above the connections, so a port with lines can still be pressed. */}
    <RelationCanvasProvider canvas={store}>
      {AREA_PORTS.map((port) => {
        const { origin } = areaPortRect({ origin: { x, y }, size: rect.size }, port)
        return (
          <RelationPort key={port} workspaceId={workspaceId} end={{ kind: 'area', id: area.id, port }} label={PORT_LABELS[port]}
            style={{ left: origin.x, top: origin.y, zIndex: 600 }} />
        )
      })}
    </RelationCanvasProvider>
    </>
  )
}

/** The area's worktree, switched as on a terminal's tab. Hidden while there
 *  is nothing to choose: fewer than two worktrees and none bound. */
function AreaWorktreeSwitch({ boundId, onBind, onPreview }: {
  boundId: string | undefined
  onBind: (worktreeId: string | null) => void
  onPreview: (worktreeId: string | null) => void
}): React.ReactElement | null {
  const recorded = useRepositoryUi().worktrees
  const worktrees = useWorktrees()
  const live = worktrees.filter(isReadyWorktree)
  if (live.length < 2 && !boundId) return null
  return (
    <WorktreeSwitch
      // An area binds to a worktree the document records.
      worktrees={live.filter((worktree) => recorded.some((meta) => meta.id === worktree.id))}
      current={worktrees.find((worktree) => worktree.id === boundId)}
      onPick={onBind}
      onClear={() => onBind(null)}
      onPreview={onPreview}
    />
  )
}

/** The field that renames an area, in its title's place. */
function AreaTitleInput({ area, onRename }: { area: CanvasArea; onRename: (title: string) => void }): React.ReactElement {
  const [value, setValue] = useState(area.title)
  const ref = useRef<HTMLInputElement>(null)
  useEffect(() => { ref.current?.focus(); ref.current?.select() }, [])
  return (
    <InlineEditInput
      ref={ref}
      stopKeyPropagation
      className="min-w-0 bg-surface-3 border border-subtle rounded px-1 py-0 outline-none font-medium text-primary"
      value={value}
      onChange={setValue}
      onSubmit={() => {
        const next = value.trim()
        if (endEditing('area', area.id) && next && next !== area.title) onRename(next)
      }}
      onCancel={() => endEditing('area', area.id)}
    />
  )
}
