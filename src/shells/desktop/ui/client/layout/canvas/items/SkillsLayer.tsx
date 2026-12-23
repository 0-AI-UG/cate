// Canvas skills: a skill of the workspace as a label on the
// canvas, drawn like a note, or several in one list. Dragging moves the item,
// onto another to join its list; dragging a skill of a list takes it out. Its
// port gives the skills to an agent. It only names them: one whose files are not
// there says so and offers to install it again.

import React, { useCallback, useMemo } from 'react'
import { Puzzle, RefreshCw } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { mergeSkills, removeSkill, updateSkill } from '@client/host'
import { relationEndKey, SKILL_LIST, type CanvasSkill, type CanvasSkillId, type RelationEnd, type SkillPatch } from '@workspace/document/contract'
import { skillToReinstall } from '@workspace/skills/contract'
import { installSkill } from '@workspace/skills/client'
import { DRAGGABLE_ROW, DragGrip, IconButton, Spinner } from '../../../../kernel/interaction'
import { useDocument } from '../../../document'
import { relationEndAttribute, RelationCanvasProvider, RelationPort, useRelationUi } from '../../../../workspace/relations'
import { showColorMenu, useWorktreeColor } from '../../../../workspace/repository'
import { useWorkspaceSkills } from '../../../../workspace/skills'
import { openFileOnCanvas } from '../actions'
import { NODE_CORNER_RADIUS } from '../constants'
import { FRAME_SHADOW } from '../emphasis'
import { useCanvasViewStore } from '../context'
import { itemKey, pressesItem, startItemMove, useItemMenu, useLiveItemRect } from './gesture'
import { beginSkillDrag, skillUnder } from './skillDrag'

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
  const isList = item.names.length > 1

  const patch = useCallback((next: SkillPatch) => { updateSkill(workspaceId, canvasId, item.id, next) }, [workspaceId, canvasId, item.id])

  const startMove = useCallback((e: React.MouseEvent) => {
    if (!pressesItem(e)) return
    let into: CanvasSkillId | null = null
    startItemMove(e, store, { canvasId, origin: item.rect.origin, items: new Set([itemKey('skill', item.id)]) }, (by) => {
      if (into) useRelationUi.setState({ dropTarget: null })
      if (!by) return
      if (into) mergeSkills(workspaceId, item.id, into)
      else patch({ rect: { origin: { x: item.rect.origin.x + by.x, y: item.rect.origin.y + by.y }, size: item.rect.size } })
    }, (_by, client) => {
      const under = skillUnder(workspaceId, canvasId, client, item.id)
      if (under === into) return
      into = under
      useRelationUi.setState({ dropTarget: into && relationEndKey({ kind: 'skill', id: into }) })
    })
  }, [store, workspaceId, canvasId, item.id, item.rect, patch])

  const showListMenu = useCallback(async () => {
    const picked = await showColorMenu((swatches) => [swatches, { type: 'separator' }, { id: 'remove', label: 'Remove List from Canvas' }],
      { label: 'Skill list menu', color: item.color, onColor: (color) => patch({ color }), clearable: true })
    if (picked === 'remove') removeSkill(workspaceId, canvasId, item.id)
  }, [workspaceId, canvasId, item.id, item.color, patch])
  const ref = useItemMenu<HTMLDivElement>(showListMenu)

  return (
    <div
      ref={ref}
      data-canvas-item="skill"
      data-canvas-skill-id={item.id}
      {...relationEndAttribute(end)}
      onMouseDown={startMove}
      className="group/skill text-[13px] leading-normal select-none"
      style={{
        position: 'absolute',
        left: rect.origin.x,
        top: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
        zIndex: 900,
        borderRadius: NODE_CORNER_RADIUS,
        border: 'var(--hairline) solid var(--border-subtle)',
        background: color ? `color-mix(in srgb, ${color} 9%, var(--surface-1))` : 'var(--surface-1)',
        boxShadow: targeted ? `${FRAME_SHADOW}, 0 0 0 2px var(--focus-blue)` : FRAME_SHADOW,
        cursor: 'grab',
        color: 'var(--text-primary)',
      }}
    >
      {isList && (
        <div className="flex items-center gap-2 px-[13px] text-[12px] text-muted" style={{ height: SKILL_LIST.header }}>
          <Puzzle size={14} className="shrink-0" />
          {item.names.length} skills
        </div>
      )}
      {item.names.map((name) => <SkillName key={name} workspaceId={workspaceId} canvasId={canvasId} item={item} name={name} patch={patch} />)}
      <RelationCanvasProvider canvas={store}>
        <RelationPort workspaceId={workspaceId} end={end} label={`Drag to a terminal or an area to give it ${isList ? 'these skills' : 'this skill'}`}
          style={{ left: '100%', top: '50%', zIndex: 20 }} className="opacity-0 focus-visible:opacity-100 group-hover/skill:opacity-100" />
      </RelationCanvasProvider>
    </div>
  )
}

/** One skill of an item: the whole of it, or a row of its list, which is
 *  dragged out by itself. */
function SkillName({ workspaceId, canvasId, item, name, patch }: LayerProps & { item: CanvasSkill; name: string; patch: (next: SkillPatch) => void }): React.ReactElement {
  const inList = item.names.length > 1
  const known = useWorkspaceSkills(workspaceId)
  const skill = known?.skills.find((other) => other.name === name)
  const state = !known ? null : skill?.state ?? 'missing'
  const path = state === 'installed' ? skill!.path : null
  const absent = state === 'failed' || state === 'missing'

  const open = useCallback(() => {
    if (path) openFileOnCanvas(workspaceId, canvasId, path)
  }, [workspaceId, canvasId, path])

  const reinstall = useCallback(async () => {
    // The catalog is asked only when the workspace no longer knows the source.
    const index = skill?.source ? [] : await tryRuntimeFor(workspaceId)?.skills.index({}).catch(() => []) ?? []
    const from = skillToReinstall(name, skill, index)
    if (from) installSkill(workspaceId, from)
    else clientUi().showError(`Could not tell where ${name} comes from. Add it from Skills in the canvas toolbar.`)
  }, [workspaceId, name, skill])

  const showSkillMenu = useCallback(async () => {
    const picked = await showColorMenu((swatches) => [
      absent ? { id: 'install', label: 'Install Again' } : { id: 'open', label: 'Open SKILL.md', enabled: !!path },
      { type: 'separator' },
      // A list has one color, in its own menu.
      ...(inList ? [] : [swatches, { type: 'separator' as const }]),
      { id: 'remove', label: 'Remove from Canvas' },
    ], { label: 'Skill menu', color: item.color, onColor: (color) => patch({ color }), clearable: true })
    if (picked === 'open') open()
    else if (picked === 'install') void reinstall()
    else if (picked === 'remove') removeSkill(workspaceId, canvasId, item.id, name)
  }, [workspaceId, canvasId, item.id, item.color, name, inList, absent, path, open, reinstall, patch])

  const ref = useItemMenu<HTMLDivElement>(showSkillMenu)

  return (
    <div
      ref={ref}
      data-canvas-item="skill"
      data-canvas-skill={name}
      data-skill-state={state ?? undefined}
      onMouseDown={inList ? (e) => { if (pressesItem(e)) beginSkillDrag(e, workspaceId, canvasId, { name }, item.id) } : undefined}
      onDoubleClick={open}
      title={[name, skill?.error ?? skill?.description].filter(Boolean).join('\n\n')}
      className={`flex items-center gap-2 ${inList ? `mx-1.5 rounded-md px-[9px] hover:bg-hover ${DRAGGABLE_ROW}` : 'px-[13px]'}`}
      style={{ height: inList ? SKILL_LIST.row : '100%' }}
    >
      {inList ? <DragGrip /> : <Puzzle size={14} className="shrink-0 text-muted" />}
      <span className={`min-w-0 flex-1 truncate ${absent ? 'text-muted' : ''}`}>{name}</span>
      {state === 'installing' && <Spinner size={13} label="Installing" className="shrink-0 text-muted" />}
      {absent && (
        <>
          <span className={`shrink-0 text-[11px] ${state === 'failed' ? 'text-danger' : 'text-muted'}`}>{state === 'failed' ? 'Failed' : 'Not installed'}</span>
          <IconButton label="Install again" size={20} tooltipPlacement="top" className="-mr-1" onMouseDown={(e) => e.stopPropagation()} onClick={() => void reinstall()}><RefreshCw size={13} /></IconButton>
        </>
      )}
    </div>
  )
}
