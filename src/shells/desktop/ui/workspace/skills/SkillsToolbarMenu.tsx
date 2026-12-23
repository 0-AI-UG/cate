// The canvas toolbar's skills menu, the home of skills: the workspace's skills,
// a name a row with the repository it comes from. A row is dragged onto the
// canvas, the only way one gets there, where a line gives it to an agent.
// Pointing at a row shows a button that opens its file and its menu (its page,
// update, uninstall), which its keys open too; a click on the row does nothing.
// Below: adding one from the catalog (AddSkillList), in the menu itself, which
// also has the catalog's repositories. The subscriptions live in the menu's body, mounted only while it is open.

import React, { useEffect, useRef, useState, type ReactNode } from 'react'
import { FileText, Plus, Puzzle } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { documentStoreFor } from '@client/document'
import { skillPlacements } from '@workspace/document/contract'
import {
  ActionBarFlyout, DRAGGABLE_ROW, DragGrip, IconButton, MENU_ROW, MENU_SEPARATOR, MoreButton, Spinner, menuAnchorOf, showMenu,
  useActionBarFlyout, useFocusWhileShown, useListNavigation, type ListRowNavProps, type MenuEntry,
} from '../../kernel/interaction'
import { useRuntime } from '../../kernel/rpc'
import { skillSourceUrl, type WorkspaceSkill } from '@workspace/skills/contract'
import { installSkill, pickedFromWorkspace, type PickedSkill } from '@workspace/skills/client'
import { AddSkillList } from './AddSkillList'
import { useWorkspaceSkills } from './useWorkspaceSkills'

export interface SkillsToolbarMenuProps {
  workspaceId: string
  /** Starts dragging a skill out of the menu. */
  onDragSkill: (e: React.MouseEvent, skill: PickedSkill) => void
  /** Opens a skill's file on the toolbar's canvas. */
  onOpenFile: (path: string) => void
  /** Draws the toolbar button (client layout owns the toolbar chrome). */
  renderTrigger: (props: { onClick: () => void; active: boolean; icon: ReactNode }) => ReactNode
}

/** Goes inside an `ActionBar`. */
export function SkillsToolbarMenu({ workspaceId, onDragSkill, onOpenFile, renderTrigger }: SkillsToolbarMenuProps): JSX.Element {
  const flyout = useActionBarFlyout()
  return (
    <>
      {/* Pressing the button keeps the focus, and so the digits, in the open list. */}
      <div {...flyout.trigger} className="flex" onMouseDown={(e) => { if (flyout.open) e.preventDefault() }}>
        {renderTrigger({ onClick: flyout.show, active: flyout.open, icon: <Puzzle size={16} /> })}
      </div>
      <ActionBarFlyout flyout={flyout} width={236}>
        <SkillsMenu workspaceId={workspaceId} onDragSkill={onDragSkill} onPin={flyout.pin} onOpenFile={(path) => { flyout.close(); onOpenFile(path) }} />
      </ActionBarFlyout>
    </>
  )
}

function SkillsMenu({ workspaceId, onDragSkill, onOpenFile, onPin }: Pick<SkillsToolbarMenuProps, 'workspaceId' | 'onDragSkill' | 'onOpenFile'> & {
  /** Whether the menu should stay open until it is dismissed. */
  onPin: (on: boolean) => void
}): JSX.Element {
  const [adding, setAdding] = useState(false)
  // Adding one pins the menu: leaving it no longer closes it.
  const showAdding = (on: boolean) => { onPin(on); setAdding(on) }
  const state = useWorkspaceSkills(workspaceId)
  const runtime = useRuntime(workspaceId)
  // A person may have put a skill in `.cate/skills/` by hand.
  useEffect(() => { void runtime?.skills.rescan().catch(() => {}) }, [runtime])
  return (
    <div data-skills-menu="">
      {!state ? (
        <div className="flex items-center justify-center py-3"><Spinner size={14} label="Loading skills" className="text-muted" /></div>
      ) : !state.trusted ? (
        <div className="px-3 py-2.5 text-[11px] text-muted">Skills need a trusted workspace.</div>
      ) : adding ? (
        <AddSkillList workspaceId={workspaceId} skills={state.skills} onDragSkill={onDragSkill} onBack={() => showAdding(false)} />
      ) : (
        <SkillList workspaceId={workspaceId} skills={state.skills} onDragSkill={onDragSkill} onOpenFile={onOpenFile} onAdd={() => showAdding(true)} />
      )}
    </div>
  )
}

/** What a row says besides its name: only that something is off. */
const STATE_LABEL: Partial<Record<WorkspaceSkill['state'], string>> = { failed: 'Failed', missing: 'Not installed' }

/** What uninstalling a skill takes with it, for the person to agree to. */
function uninstallQuestion(workspaceId: string, name: string): string {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const placed = doc ? skillPlacements(doc, name).length : 0
  const canvas = placed === 0 ? '' : ` and removes it from the canvas (${placed === 1 ? '1 place' : `${placed} places`})`
  return `Uninstall ${name}? This deletes .cate/skills/${name}${canvas}.`
}

function SkillList({ workspaceId, skills, onDragSkill, onOpenFile, onAdd }: {
  workspaceId: string
  skills: WorkspaceSkill[]
  onDragSkill: SkillsToolbarMenuProps['onDragSkill']
  onOpenFile: (path: string) => void
  onAdd: () => void
}): JSX.Element {
  const runtime = useRuntime(workspaceId)
  const listRef = useRef<HTMLDivElement>(null)
  const [menuOf, setMenuOf] = useState<string | null>(null)
  // The last row that takes keys is "Add skill…".
  const nav = useListNavigation({
    count: skills.length + 1,
    initial: -1,
    onPick: (i) => {
      if (i === skills.length) { onAdd(); return }
      const row = listRef.current?.querySelectorAll('[data-list-row]')[i]
      if (row) void openMenu(skills[i], menuAnchorOf(row))
    },
  })
  useFocusWhileShown(listRef, true)

  const openMenu = async (skill: WorkspaceSkill, anchor?: MenuAnchor) => {
    const { id, name, title, description, source, state, path } = skill
    if (state === 'installing') return
    const from = id && source ? { id, name, description, source } : null
    const ui = clientUi()
    const copies = state === 'installed' && !!ui.writeClipboard
    const entries: MenuEntry[] = [
      ...(source ? [{ id: 'github', label: 'Open on GitHub' }] : []),
      ...(copies ? [{ id: 'copy', label: 'Copy Path' }] : []),
      ...(source || copies ? [{ type: 'separator' as const }] : []),
      ...(from ? [{ id: 'install', label: state === 'installed' ? 'Update' : 'Install again' }] : []),
      { id: 'uninstall', label: 'Uninstall…', danger: true },
    ]
    setMenuOf(name)
    const choice = await showMenu(entries, { label: `${title} actions`, anchor })
    setMenuOf(null)
    if (choice === 'github' && source) ui.openExternal(skillSourceUrl(source))
    if (choice === 'copy') void ui.writeClipboard?.(path)
    if (choice === 'install' && from) installSkill(workspaceId, from)
    if (choice === 'uninstall' && await ui.confirm(uninstallQuestion(workspaceId, name))) {
      runtime?.skills.uninstall({ name }).catch((error: unknown) => ui.showError(errorMessage(error, `Could not uninstall ${name}.`)))
    }
  }

  return (
    <div ref={listRef} role="listbox" aria-label="Skills" tabIndex={-1} data-menu-keys="" onKeyDown={nav.onKeyDown} className="p-1 outline-none">
      {skills.length > 0 && (
        <>
          <p className="px-2 pb-1 pt-0.5 text-[11px] text-muted">Drag onto the canvas</p>
          <div className="no-scrollbar max-h-[240px] overflow-y-auto overscroll-contain">
            {skills.map((skill, i) => (
              <SkillRow
                key={skill.name}
                skill={skill}
                nav={nav.rowProps(i)}
                menuOpen={menuOf === skill.name}
                onLeave={() => nav.setActive(-1)}
                onMenu={(anchor) => void openMenu(skill, anchor)}
                onDragSkill={onDragSkill}
                onOpenFile={onOpenFile}
              />
            ))}
          </div>
          <div role="separator" className={MENU_SEPARATOR} />
        </>
      )}
      <button type="button" {...nav.rowProps(skills.length)} onMouseLeave={() => nav.setActive(-1)} className={`${MENU_ROW} ${nav.active === skills.length ? 'bg-row-selected' : ''}`}>
        <Plus size={14} className="shrink-0 text-muted" />
        <span>Add skill…</span>
      </button>
    </div>
  )
}

function SkillRow({ skill, nav, menuOpen, onLeave, onMenu, onDragSkill, onOpenFile }: {
  skill: WorkspaceSkill
  nav: ListRowNavProps
  menuOpen: boolean
  onLeave: () => void
  /** Opens its menu under `anchor`, else at the pointer. */
  onMenu: (anchor?: MenuAnchor) => void
  onDragSkill: SkillsToolbarMenuProps['onDragSkill']
  onOpenFile: (path: string) => void
}): JSX.Element {
  const { title, description, state } = skill
  const showActions = nav['data-active'] || menuOpen
  return (
    <div
      {...nav}
      // The row is for dragging: only its keys pick it.
      onClick={undefined}
      onMouseLeave={onLeave}
      onMouseDown={(e) => { if (!(e.target as Element).closest('button')) onDragSkill(e, pickedFromWorkspace(skill)) }}
      onContextMenu={(e) => { e.preventDefault(); onMenu() }}
      title={skill.error ?? description}
      aria-busy={state === 'installing' || undefined}
      className={`${MENU_ROW} ${DRAGGABLE_ROW} select-none ${showActions ? 'bg-row-selected' : ''}`}
    >
      <DragGrip />
      {/* The repository gives way before the name does. */}
      <span className="min-w-0 truncate">{title}</span>
      <span className="min-w-0 flex-1 shrink-[100] truncate text-[11px] text-muted">{skill.source?.repo}</span>
      {state === 'installing' ? <Spinner size={13} label={`Installing ${title}`} className="shrink-0 text-muted" /> : (
        <>
          {STATE_LABEL[state] && <span className={`shrink-0 text-[11px] ${state === 'failed' ? 'text-danger' : 'text-muted'}`}>{STATE_LABEL[state]}</span>}
          {showActions && (
            <div className="-my-0.5 flex shrink-0 items-center gap-0.5">
              {state === 'installed' && (
                <IconButton label="Open SKILL.md" size={20} tooltipPlacement="top" onClick={(e) => { e.stopPropagation(); onOpenFile(skill.path) }}><FileText size={13} /></IconButton>
              )}
              <MoreButton
                label={`${title} actions`}
                open={menuOpen}
                onOpen={onMenu}
                className={`inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md transition-colors hover:bg-hover hover:text-primary ${menuOpen ? 'bg-hover text-primary' : 'text-secondary'}`}
              />
            </div>
          )}
        </>
      )}
    </div>
  )
}
