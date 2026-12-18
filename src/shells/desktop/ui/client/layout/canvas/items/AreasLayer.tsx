// Canvas areas (architecture 9.3): each a tinted frame behind the nodes with
// a header above it. Dragging the header moves the area with what it holds;
// the corner resizes it; the header's menu names, binds, colors and removes
// it. What an area holds is derived from position, so nothing here stores it.

import React, { useCallback, useMemo } from 'react'
import { clientUi } from '@kernel/interaction'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { documentStoreFor } from '@client/document'
import { moveArea, removeArea, updateArea, worktreeChoices } from '@client/host'
import { agentPhase, type AgentPanelStates } from '@services/agents/contract'
import { areaColorKey, areaHoldings, areaWorktree, type AreaPatch, type CanvasArea } from '@workspace/document/contract'
import { worktreeColor, worktreePalette } from '@workspace/repository/contract'
import { useWorkspaceRoot } from '../../../connections'
import { useDocument } from '../../../document'
import { useTheme } from '../../../../workspace/repository/colors'
import { useAgentPanels } from '../../../../services/agents/useAgentPanels'
import { Tooltip } from '../../../../kernel/interaction'
import { useCanvasViewStore } from '../context'
import { canMoveNode } from '../rules'
import { endEditing, resizedRect, trackDrag, useItemGesture, useItemMenu, useMoveOffset } from './gesture'
import { openAreaChanges } from '@panels/review/client'

export const AREA_HEADER_HEIGHT = 32
const AREA_MIN = { width: 240, height: 160 }

interface LayerProps {
  workspaceId: string
  canvasId: string
}

export function AreasLayer({ workspaceId, canvasId }: LayerProps): React.ReactElement | null {
  const areas = useDocument(workspaceId, (d) => d.canvases[canvasId]?.areas)
  // Larger areas first, so a nested area draws (and takes presses) on top.
  const ordered = useMemo(() => Object.values(areas ?? {})
    .sort((a, b) => b.rect.size.width * b.rect.size.height - a.rect.size.width * a.rect.size.height), [areas])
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
  const root = useWorkspaceRoot(workspaceId)
  const worktrees = useDocument(workspaceId, (d) => d.worktrees)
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
  const editing = useItemGesture((s) => s.editing?.kind === 'area' && s.editing.id === area.id)
  const rect = resizing ?? area.rect
  const x = rect.origin.x + (offset?.dx ?? 0)
  const y = rect.origin.y + (offset?.dy ?? 0)

  const colorKey = useDocument(workspaceId, (d) => areaColorKey(d, area))
  const color = worktreeColor(colorKey, theme) ?? 'var(--text-muted)'
  const choices = useMemo(() => worktreeChoices(worktrees, root), [worktrees, root])
  const boundLabel = boundId ? choices.find((c) => c.id === boundId)?.label : undefined

  const patch = useCallback((next: AreaPatch) => { updateArea(workspaceId, canvasId, area.id, next) }, [workspaceId, canvasId, area.id])

  const startMove = useCallback((e: React.PointerEvent) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest('button, input')) return
    e.stopPropagation()
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    if (!doc) return
    const held = areaHoldings(doc, canvasId, area.id)
    const view = store.getState()
    const nodes = held.nodes.filter((id) => canMoveNode(view.nodes[id]))
    trackDrag(e, view.zoomLevel, 'grabbing', (dx, dy) => {
      useItemGesture.setState({ moving: { canvasId, areas: new Set([area.id, ...held.areas]), notes: new Set(held.notes.map((n) => n.id)), dx, dy } })
      store.getState().previewRects(nodes.map((id) => {
        const r = doc.canvases[canvasId].nodes[id].rect
        return { nodeId: id, rect: { origin: { x: r.origin.x + dx, y: r.origin.y + dy }, size: r.size } }
      }))
    }, (dx, dy, moved) => {
      if (moved) moveArea(workspaceId, canvasId, area.id, { x: dx, y: dy }, (id) => canMoveNode(store.getState().nodes[id]))
      store.getState().clearPreview()
      useItemGesture.setState({ moving: null })
    })
  }, [workspaceId, canvasId, area.id, store])

  const startResize = useCallback((e: React.PointerEvent) => {
    if (e.button !== 0) return
    e.stopPropagation()
    trackDrag(e, store.getState().zoomLevel, 'nwse-resize', (dx, dy) => {
      useItemGesture.setState({ resizing: { canvasId, kind: 'area', id: area.id, rect: resizedRect(area.rect, dx, dy, AREA_MIN) } })
    }, (dx, dy, moved) => {
      if (moved) patch({ rect: resizedRect(area.rect, dx, dy, AREA_MIN) })
      useItemGesture.setState({ resizing: null })
    })
  }, [store, canvasId, area.id, area.rect, patch])

  const rename = useCallback((title: string) => {
    if (!endEditing('area', area.id)) return
    const next = title.trim()
    if (next && next !== area.title) patch({ title: next })
  }, [area.title, area.id, patch])

  // The header's menu: shown on a right click (the canvas sends
  // `useItemMenu`) and from its "⋯" button.
  const showMenu = useCallback(async () => {
    const items: ContextMenuItem[] = [
      { id: 'rename', label: 'Rename' },
      { id: 'review', label: 'Review Changes', enabled: panels.length > 0 || !!boundId },
      { type: 'separator' },
      {
        label: 'Worktree',
        submenu: [
          { id: 'worktree:', label: 'None', type: 'checkbox', checked: !boundId },
          ...choices.map((c) => ({ id: `worktree:${c.id}`, label: c.label, type: 'checkbox' as const, checked: c.id === boundId })),
        ],
      },
      {
        label: 'Color',
        enabled: !boundId,
        submenu: [
          { id: 'color:', label: 'Default', type: 'checkbox', checked: !area.color },
          ...worktreePalette(theme).map(({ key }) => ({ id: `color:${key}`, label: key, type: 'checkbox' as const, checked: key === area.color })),
        ],
      },
      { type: 'separator' },
      { id: 'remove', label: 'Remove Area' },
    ]
    const picked = await clientUi().showContextMenu(items)
    if (!picked) return
    if (picked === 'rename') useItemGesture.getState().setEditing({ kind: 'area', id: area.id })
    else if (picked === 'review') openAreaChanges(workspaceId, area.id)
    else if (picked === 'remove') removeArea(workspaceId, canvasId, area.id)
    else if (picked.startsWith('worktree:')) patch({ worktreeId: picked.slice(9) || null })
    else if (picked.startsWith('color:')) patch({ color: picked.slice(6) || null })
  }, [panels.length, boundId, choices, theme, area.color, area.id, workspaceId, canvasId, patch])

  const headerRef = useItemMenu<HTMLDivElement>(showMenu)

  const tint = (percent: number) => `color-mix(in srgb, ${color} ${percent}%, transparent)`
  return (
    <>
      <div
        data-canvas-area-id={area.id}
        style={{
          position: 'absolute', left: x, top: y, width: rect.size.width, height: rect.size.height, zIndex: 10 + z,
          border: `1.5px solid ${tint(55)}`, background: tint(6), borderRadius: 14, pointerEvents: 'none',
        }}
      >
        <div
          data-canvas-item="area"
          onPointerDown={startResize}
          style={{ position: 'absolute', right: -6, bottom: -6, width: 18, height: 18, cursor: 'nwse-resize', pointerEvents: 'auto' }}
        />
      </div>
      <div
        ref={headerRef}
        data-canvas-item="area"
        onPointerDown={startMove}
        onDoubleClick={() => useItemGesture.getState().setEditing({ kind: 'area', id: area.id })}
        className="flex items-center gap-2 select-none text-[13px]"
        style={{
          position: 'absolute', left: x, top: y - AREA_HEADER_HEIGHT - 4, height: AREA_HEADER_HEIGHT,
          maxWidth: rect.size.width, zIndex: 10 + z, cursor: 'grab', color: 'var(--text-primary)',
        }}
      >
        <span className="shrink-0 rounded-full" style={{ width: 10, height: 10, background: color }} />
        {editing ? (
          <input
            autoFocus
            defaultValue={area.title}
            onFocus={(e) => e.currentTarget.select()}
            onBlur={(e) => rename(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') e.currentTarget.blur()
              if (e.key === 'Escape') endEditing('area', area.id)
              e.stopPropagation()
            }}
            className="bg-surface-2 rounded px-1 outline-none font-semibold min-w-0"
          />
        ) : (
          <span className="font-semibold truncate">{area.title || 'Untitled'}</span>
        )}
        {boundLabel && <span className="truncate text-muted">{boundLabel}</span>}
        {stats.running > 0 && <span className="shrink-0 text-muted">{stats.running} working</span>}
        {stats.waiting > 0 && <span className="shrink-0 text-warning">{stats.waiting} waiting</span>}
        {(stats.additions > 0 || stats.deletions > 0) && (
          <Tooltip label="Review the changes in this area">
            <button
              type="button"
              aria-label="Review the changes in this area"
              onClick={() => { openAreaChanges(workspaceId, area.id) }}
              className="shrink-0 tabular-nums hover:underline"
            >
              <span className="text-git-added">+{stats.additions}</span> <span className="text-git-deleted">−{stats.deletions}</span>
            </button>
          </Tooltip>
        )}
        <Tooltip label="Area menu">
          <button type="button" aria-label="Area menu" onClick={() => { void showMenu() }} className="shrink-0 px-1 text-muted opacity-70 hover:opacity-100">⋯</button>
        </Tooltip>
      </div>
    </>
  )
}
