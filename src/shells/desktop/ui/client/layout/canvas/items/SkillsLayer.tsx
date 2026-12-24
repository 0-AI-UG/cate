// Canvas skills: a skill of the workspace, or several in one list, each an
// `ItemCard`. Dragged onto another it joins that list; dragging a skill of a
// list takes it out. It only names them: one whose files are not there says so
// and offers to install it again.

import React, { useCallback, useMemo } from 'react'
import { Puzzle, RefreshCw } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { mergeSkills, removeCanvasItem, removeSkill } from '@client/host'
import { itemKey, SKILL_LIST, type CanvasSkill, type CanvasSkillId } from '@workspace/document/contract'
import { skillToReinstall } from '@workspace/skills/contract'
import { installSkill } from '@workspace/skills/client'
import { DRAGGABLE_ROW, DragGrip, IconButton, Spinner } from '../../../../kernel/interaction'
import { useDocument } from '../../../document'
import { useWorkspaceSkills } from '../../../../workspace/skills'
import { openFileOnCanvas } from '../actions'
import { useCanvasViewStore } from '../context'
import { isGroupMember } from '../selection'
import { ItemCard, useItemContextMenu, type CanvasItemProps, type ItemDrag } from './CanvasItem'
import { pressesItem } from './gesture'
import { beginSkillDrag, SKILL_DROP, skillUnder } from './skillDrag'

export function SkillsLayer({ workspaceId, canvasId }: CanvasItemProps): React.ReactElement | null {
  const skills = useDocument(workspaceId, (d) => d.canvases[canvasId]?.skills)
  const list = useMemo(() => Object.values(skills ?? {}), [skills])
  if (!list.length) return null
  return <>{list.map((item) => <Skill key={item.id} workspaceId={workspaceId} canvasId={canvasId} item={item} />)}</>
}

function Skill({ workspaceId, canvasId, item: skill }: CanvasItemProps & { item: CanvasSkill }): React.ReactElement {
  const item = { kind: 'skill' as const, item: skill }
  const isList = skill.names.length > 1
  const store = useCanvasViewStore()

  const drag = (): ItemDrag => {
    let into: CanvasSkillId | null = null
    const mark = (id: CanvasSkillId | null) => store.getState().setEmphasis(SKILL_DROP, 'dropTarget', id ? [itemKey('skill', id)] : [])
    return {
      onMove(_by, client) {
        const under = skillUnder(workspaceId, canvasId, client, skill.id)
        if (under === into) return
        into = under
        mark(into)
      },
      onEnd(by) {
        if (!into) return false
        mark(null)
        if (by) mergeSkills(workspaceId, skill.id, into)
        return true
      },
    }
  }

  const menuRef = useItemContextMenu({
    workspaceId, canvasId, item, label: 'Skill list menu', removeLabel: 'Remove List from Canvas',
    onRemove: () => removeCanvasItem(workspaceId, canvasId, { kind: 'skill', id: skill.id }),
  })

  return (
    <ItemCard workspaceId={workspaceId} canvasId={canvasId} item={item} menuRef={menuRef} drag={drag}
      portLabel={`Drag to a terminal or an area to give it ${isList ? 'these skills' : 'this skill'}`}>
      {() => (
        <>
          {isList && (
            <div className="flex items-center gap-2 px-[13px] text-[12px] text-muted" style={{ height: SKILL_LIST.header }}>
              <Puzzle size={14} className="shrink-0" />
              {skill.names.length} skills
            </div>
          )}
          {skill.names.map((name) => <SkillName key={name} workspaceId={workspaceId} canvasId={canvasId} item={skill} name={name} />)}
        </>
      )}
    </ItemCard>
  )
}

/** One skill of an item: the whole of it, or a row of its list, which is
 *  dragged out by itself. */
function SkillName({ workspaceId, canvasId, item, name }: CanvasItemProps & { item: CanvasSkill; name: string }): React.ReactElement {
  const store = useCanvasViewStore()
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

  const ref = useItemContextMenu({
    workspaceId, canvasId, item: { kind: 'skill', item }, label: 'Skill menu', removeLabel: 'Remove from Canvas',
    // A list has one color, in its own menu.
    recolors: !inList,
    rows: () => [absent ? { id: 'install', label: 'Install Again' } : { id: 'open', label: 'Open SKILL.md', enabled: !!path }],
    onPick: (picked) => { if (picked === 'open') open(); else void reinstall() },
    onRemove: () => { removeSkill(workspaceId, canvasId, item.id, name) },
  })

  return (
    <div
      ref={ref}
      data-canvas-item="skill"
      data-canvas-skill={name}
      data-skill-state={state ?? undefined}
      // In a group, or with Shift, a row is its list, whose press this is.
      onMouseDown={inList ? (e) => {
        const list = { kind: 'skill' as const, id: item.id }
        if (e.shiftKey || isGroupMember(store.getState(), list) || !pressesItem(e)) return
        store.getState().selectItem(list)
        beginSkillDrag(e, workspaceId, canvasId, { name }, item.id)
      } : undefined}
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
