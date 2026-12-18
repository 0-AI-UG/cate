// Canvas skills (architecture 9.3): a skill of the workspace as a label on the
// canvas, drawn like a note. Dragging moves it and its port gives the skill to
// an agent. It only names the skill: one whose files are not there says so and
// offers to install it again.

import React, { useCallback, useMemo } from 'react'
import { Puzzle, RefreshCw } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { openLink, removeSkill, updateSkill } from '@client/host'
import { relationEndKey, type CanvasSkill, type RelationEnd, type SkillPatch } from '@workspace/document/contract'
import { skillToReinstall } from '@workspace/skills/contract'
import { installSkill } from '@workspace/skills/client'
import { IconButton, Spinner } from '../../../../kernel/interaction'
import { useDocument } from '../../../document'
import { relationEndAttribute, RelationCanvasProvider, RelationPort, useRelationUi } from '../../../../workspace/relations'
import { useWorktreeColor } from '../../../../workspace/repository'
import { useWorkspaceSkills } from '../../../../workspace/skills'
import { createPanelOnCanvas } from '../actions'
import { NODE_CORNER_RADIUS } from '../constants'
import { FRAME_SHADOW } from '../emphasis'
import { useCanvasViewStore } from '../context'
import { itemKey, pressesItem, startItemMove, useItemMenu, useLiveItemRect } from './gesture'
import { showItemMenu } from './itemMenu'

interface LayerProps {
  workspaceId: string
  canvasId: string
}

export function SkillsLayer({ workspaceId, canvasId }: LayerProps): React.ReactElement | null {
  const skills = useDocument(workspaceId, (d) => d.canvases[canvasId]?.skills)
  const list = useMemo(() => Object.values(skills ?? {}), [skills])
  if (!list.length) return null
  return <>{list.map((item) => <Skill key={item.id} workspaceId={workspaceId} canvasId={canvasId} item={item} />)}</>
}

function Skill({ workspaceId, canvasId, item }: LayerProps & { item: CanvasSkill }): React.ReactElement {
  const store = useCanvasViewStore()
  const end: RelationEnd = { kind: 'skill', id: item.id }
  const rect = useLiveItemRect(canvasId, 'skill', item.id, item.rect)
  const color = useWorktreeColor(item.color)
  const targeted = useRelationUi((s) => s.dropTarget === relationEndKey(end))
  const known = useWorkspaceSkills(workspaceId)
  const skill = known?.skills.find((other) => other.name === item.name)
  const state = !known ? null : skill?.state ?? 'missing'
  const path = state === 'installed' ? skill!.path : null
  const absent = state === 'failed' || state === 'missing'

  const patch = useCallback((next: SkillPatch) => { updateSkill(workspaceId, canvasId, item.id, next) }, [workspaceId, canvasId, item.id])

  const startMove = useCallback((e: React.MouseEvent) => {
    if (!pressesItem(e)) return
    startItemMove(e, store, { canvasId, origin: item.rect.origin, items: new Set([itemKey('skill', item.id)]) }, (by) => {
      if (by) patch({ rect: { origin: { x: item.rect.origin.x + by.x, y: item.rect.origin.y + by.y }, size: item.rect.size } })
    })
  }, [store, canvasId, item.id, item.rect, patch])

  const open = useCallback(() => {
    if (path) void openLink(workspaceId, { kind: 'file', path }, { place: (type, options) => createPanelOnCanvas(workspaceId, canvasId, type, options) })
  }, [workspaceId, canvasId, path])

  const reinstall = useCallback(async () => {
    // The catalog is asked only when the workspace no longer knows the source.
    const index = skill?.source ? [] : await tryRuntimeFor(workspaceId)?.skills.index({}).catch(() => []) ?? []
    const from = skillToReinstall(item.name, skill, index)
    if (from) installSkill(workspaceId, from)
    else clientUi().showError(`Could not tell where ${item.name} comes from. Pick it from Skills in the canvas toolbar.`)
  }, [workspaceId, item.name, skill])

  const showSkillMenu = useCallback(async () => {
    const picked = await showItemMenu((swatches) => [
      absent ? { id: 'install', label: 'Install Again' } : { id: 'open', label: 'Open SKILL.md', enabled: !!path },
      { type: 'separator' },
      swatches,
      { type: 'separator' },
      { id: 'remove', label: 'Remove from Canvas' },
    ], { label: 'Skill menu', color: item.color, onColor: (color) => patch({ color }) })
    if (picked === 'open') open()
    else if (picked === 'install') void reinstall()
    else if (picked === 'remove') removeSkill(workspaceId, canvasId, item.id)
  }, [workspaceId, canvasId, item.id, item.color, absent, path, open, reinstall, patch])

  const ref = useItemMenu<HTMLDivElement>(showSkillMenu)

  return (
    <div
      ref={ref}
      data-canvas-item="skill"
      data-canvas-skill-id={item.id}
      data-skill-state={state ?? undefined}
      {...relationEndAttribute(end)}
      onMouseDown={startMove}
      onDoubleClick={open}
      title={[item.name, skill?.error ?? skill?.description].filter(Boolean).join('\n\n')}
      className="group/skill flex items-center gap-2 text-[13px] leading-normal select-none"
      style={{
        position: 'absolute',
        left: rect.origin.x,
        top: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
        zIndex: 900,
        padding: '0 13px',
        borderRadius: NODE_CORNER_RADIUS,
        border: 'var(--hairline) solid var(--border-subtle)',
        background: color ? `color-mix(in srgb, ${color} 9%, var(--surface-1))` : 'var(--surface-1)',
        boxShadow: targeted ? `${FRAME_SHADOW}, 0 0 0 2px var(--focus-blue)` : FRAME_SHADOW,
        cursor: 'grab',
        color: 'var(--text-primary)',
      }}
    >
      <Puzzle size={14} className="shrink-0 text-muted" />
      <span className={`min-w-0 flex-1 truncate ${absent ? 'text-muted' : ''}`}>{item.name}</span>
      {state === 'installing' && <Spinner size={13} label="Installing" className="shrink-0 text-muted" />}
      {absent && (
        <>
          <span className={`shrink-0 text-[11px] ${state === 'failed' ? 'text-danger' : 'text-muted'}`}>{state === 'failed' ? 'Failed' : 'Not installed'}</span>
          <IconButton label="Install again" size={20} tooltipPlacement="top" className="-mr-1" onMouseDown={(e) => e.stopPropagation()} onClick={() => void reinstall()}><RefreshCw size={13} /></IconButton>
        </>
      )}
      <RelationCanvasProvider canvas={store}>
        <RelationPort workspaceId={workspaceId} end={end} label="Drag to a terminal or an area to give it this skill"
          style={{ left: '100%', top: '50%', zIndex: 20 }} className="opacity-0 focus-visible:opacity-100 group-hover/skill:opacity-100" />
      </RelationCanvasProvider>
    </div>
  )
}
