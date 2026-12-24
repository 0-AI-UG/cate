// Canvas areas: each a quiet floor behind the nodes, with its header along
// the top. A click anywhere on its floor selects it (`SelectedItemBar`; the
// canvas takes that press, so a drag there still draws a selection window), and another
// on the header renames it. Dragging the header moves the area with what it
// holds. Its edges resize it; the header switches its worktree,
// and its menu names, colors and removes it. Context flows into it by the port on its left
// edge and out by the one on its right. What an area holds is derived from
// position, so nothing here stores it.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { removeCanvasItem, updateArea } from '@client/host'
import { agentPhase, type AgentPanelStates } from '@services/agents/contract'
import { areaPortRect, largestFirst, REGION_HEADER } from '@workspace/canvas/contract'
import { isReadyWorktree } from '@workspace/repository/contract'
import { AREA_PORTS, areaHoldings, areaWorktree, MAX_ITEM_NAME, relationEndKey, type AreaPatch, type CanvasArea } from '@workspace/document/contract'
import { useDocument } from '../../../document'
import { InlineEditInput } from '../../../../workspace/files'
import { RelationCanvasProvider, RelationPort } from '../../../../workspace/relations'
import { useRepositoryUi, useTheme, useWorktrees, WorktreeSwitch } from '../../../../workspace/repository'
import { useAgentPanels } from '../../../../services/agents/useAgentPanels'
import { Tooltip } from '../../../../kernel/interaction'
import { NodeResizeOverlay } from '../NodeResizeOverlay'
import { useCanvasView, useCanvasViewStore } from '../context'
import { emphasisShadow, layeredEmphasisOf } from '../emphasis'
import { useCanvasItem, useItemColor, useItemContextMenu, type CanvasItemProps } from './CanvasItem'
import { editItem, endEditing } from './gesture'
import { reviewArea } from './itemActions'

const AREA_CORNER_RADIUS = 12
const PORT_LABELS = {
  in: 'Context into this area. Drag to or from it to connect',
  out: 'Context out of this area. Drag to or from it to connect',
}
const AREA_MIN = { width: 240, height: 160 }

export function AreasLayer({ workspaceId, canvasId }: CanvasItemProps): React.ReactElement | null {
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

function Area({ workspaceId, canvasId, area, z }: CanvasItemProps & { area: CanvasArea; z: number }): React.ReactElement {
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

  const { rect, emphasis, editing, handlers, startResize } = useCanvasItem({ workspaceId, canvasId, kind: 'area', item: area })

  const targetedPort = useCanvasView((s) =>
    AREA_PORTS.find((port) => layeredEmphasisOf(s.emphasis, relationEndKey({ kind: 'area', id: area.id, port })) === 'dropTarget'))

  // A worktree highlighted in the switch's menu tints the area while it is.
  const [previewId, setPreviewId] = useState<string | null>(null)
  const color = useItemColor(workspaceId, { kind: 'area', item: previewId ? { ...area, worktreeId: previewId } : area })

  const patch = useCallback((next: AreaPatch) => { updateArea(workspaceId, canvasId, area.id, next) }, [workspaceId, canvasId, area.id])
  const openChanges = useCallback(() => reviewArea(workspaceId, area.id), [workspaceId, area.id])

  const headerRef = useItemContextMenu({
    workspaceId, canvasId, item: { kind: 'area', item: area }, label: 'Area menu', removeLabel: 'Delete Area…',
    rows: () => [
      { id: 'rename', label: 'Rename' },
      { id: 'review', label: 'Review Changes', enabled: panels.length > 0 || !!boundId },
    ],
    onPick: (picked) => { if (picked === 'rename') editItem({ kind: 'area', id: area.id }); else openChanges() },
    onRemove: () => removeCanvasItem(workspaceId, canvasId, { kind: 'area', id: area.id }),
  })

  return (
    <>
    <div
      data-canvas-area-id={area.id}
      data-emphasis={emphasis ?? undefined}
      style={{
        position: 'absolute', left: rect.origin.x, top: rect.origin.y, width: rect.size.width, height: rect.size.height, zIndex: 10 + z,
        border: `var(--hairline) solid color-mix(in srgb, ${color} 30%, transparent)`,
        borderRadius: AREA_CORNER_RADIUS, pointerEvents: 'none',
        boxShadow: emphasis ? emphasisShadow(emphasis) : undefined,
        // What is behind it shows through.
        background: `color-mix(in srgb, color-mix(in srgb, ${color} 10%, color-mix(in srgb, white ${theme.type === 'dark' ? 3 : 14}%, var(--canvas-bg))) 70%, transparent)`,
      }}
    >
      <NodeResizeOverlay
        onResizeStart={(e, edge) => startResize(e, edge, AREA_MIN)}
      />
      <div
        ref={headerRef}
        data-canvas-item="area"
        {...handlers}
        className="flex items-center gap-2.5 overflow-hidden whitespace-nowrap pl-3.5 pr-3 select-none text-[12px]"
        style={{ height: REGION_HEADER, cursor: 'grab', pointerEvents: 'auto' }}
      >
        <span aria-hidden className="h-2 w-2 shrink-0 rounded-[3px]" style={{ backgroundColor: color }} />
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
      </div>
    </div>
    {/* Above the connections, so a port with lines can still be pressed. */}
    <RelationCanvasProvider canvas={store}>
      {AREA_PORTS.map((port) => {
        const { origin } = areaPortRect(rect, port)
        return (
          <RelationPort key={port} workspaceId={workspaceId} end={{ kind: 'area', id: area.id, port }} label={PORT_LABELS[port]} targeted={port === targetedPort}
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
  useEffect(() => { ref.current?.focus({ preventScroll: true }); ref.current?.select() }, [])
  return (
    <InlineEditInput
      ref={ref}
      stopKeyPropagation
      className="min-w-0 bg-surface-3 border border-subtle rounded px-1 py-0 outline-none font-medium text-primary"
      value={value}
      onChange={(next) => setValue(next.slice(0, MAX_ITEM_NAME))}
      onSubmit={() => {
        const next = value.trim()
        if (endEditing('area', area.id) && next && next !== area.title) onRename(next)
      }}
      onCancel={() => endEditing('area', area.id)}
    />
  )
}
