// The canvas toolbar's skills menu: one list, a line per skill, of what the
// workspace has and what the catalog offers. Picking a row puts the skill on
// the canvas (a catalog skill is installed first), where a line gives it to an
// agent; dragging a row puts it where it is dropped. Pointing at a row shows
// its buttons and its menu. It opens and behaves as the worktrees menu beside
// it does; the subscriptions live in the popover body, mounted only while the
// menu is open.

import React, { useCallback, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { Download, Plus, Puzzle, RefreshCw, Search, Settings, X } from 'lucide-react'
import { useRuntime } from '../../kernel/rpc'
import { clientUi, errorMessage } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import {
  AttachedFlyout, Button, CollapsibleHeader, FloatingLayer, IconButton, MENU_HEADING, MENU_ROW, MENU_SEPARATOR, MoreButton, PaletteTextInput, POPOVER_SURFACE,
  Spinner, anchorScale, isTextEntry, showMenu, useDismissableLayer, useFocusWhileShown, useHoverIntent, useListNavigation, type ListRowNavProps, type MenuEntry,
} from '../../kernel/interaction'
import { skillRows, skillSearchTerms, skillSourceUrl, type SkillEntry, type SkillSourceRef, type WorkspaceSkill } from '@workspace/skills/contract'
import { installSkill, pickedFromCatalog, pickedFromWorkspace, SKILL_DRAG_TYPE, skillDragData, type PickedSkill } from '@workspace/skills/client'
import { useWorkspaceSkills } from './useWorkspaceSkills'

/** Catalog rows drawn at first, and how many scrolling to the end adds: the
 *  whole catalog would make every key slow. */
const CATALOG_STEP = 60

export interface SkillsToolbarMenuProps {
  workspaceId: string
  menuSide?: 'up' | 'right'
  onOpenChange?: (open: boolean) => void
  /** Puts a skill on the toolbar's canvas, installing it first if needed. */
  onPlace: (skill: PickedSkill) => void
  /** Draws the toolbar button (client layout owns the toolbar chrome). */
  renderTrigger: (props: { ref: RefObject<HTMLButtonElement>; onClick: () => void; active: boolean; icon: ReactNode }) => ReactNode
}

interface PopoverPos {
  left: number
  bottom: number
  scale?: number
}

export function SkillsToolbarMenu({ workspaceId, menuSide = 'up', onOpenChange, onPlace, renderTrigger }: SkillsToolbarMenuProps): JSX.Element {
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<PopoverPos | null>(null)
  // The toolbar card the menu hangs from (horizontal bar only).
  const [bar, setBar] = useState<HTMLElement | null>(null)
  const btnRef = useRef<HTMLButtonElement>(null)
  const onOpenChangeRef = useRef(onOpenChange)
  onOpenChangeRef.current = onOpenChange
  useEffect(() => { onOpenChangeRef.current?.(open) }, [open])

  const close = useCallback(() => setOpen(false), [])
  // Installing something pins the menu: leaving it no longer closes it.
  const pinned = useRef(false)
  const pin = useCallback(() => { pinned.current = true }, [])
  useEffect(() => { if (!open) pinned.current = false }, [open])

  const show = useCallback(() => {
    const card = btnRef.current?.closest<HTMLElement>('[data-toolbar-card]') ?? btnRef.current
    setBar(card)
    if (card && menuSide === 'right') {
      const r = card.getBoundingClientRect()
      setPos({ left: r.right + 8, bottom: window.innerHeight - r.bottom, scale: anchorScale(card, r) })
    }
    setOpen(true)
  }, [menuSide])

  // Resting the pointer on the button opens the menu and leaving it (and the
  // menu) closes it, unless it is pinned or a search is being typed in it.
  const hover = useHoverIntent({
    open: show,
    close: () => {
      if (pinned.current) return
      const active = document.activeElement
      if (active instanceof HTMLElement && active.closest('[data-skills-menu]') && isTextEntry(active)) return
      setOpen(false)
    },
  })

  const popover = (at?: PopoverPos) => <SkillsMenuPopover pos={at} workspaceId={workspaceId} triggerRef={btnRef} onPlace={onPlace} onPin={pin} onClose={close} />
  return (
    <>
      {/* Pressing the button keeps the focus, and so the digits, in the open list. */}
      <span className="flex" onMouseEnter={hover.enter} onMouseLeave={hover.leave} onMouseDown={(e) => { if (open) e.preventDefault() }}>
        {renderTrigger({ ref: btnRef, onClick: show, active: open, icon: <Puzzle size={16} /> })}
      </span>
      {menuSide === 'right'
        ? open && pos && <FloatingLayer zIndex={1000} onMouseEnter={hover.cancel} onMouseLeave={hover.leave}>{popover(pos)}</FloatingLayer>
        : <AttachedFlyout bar={bar} open={open} onMouseEnter={hover.cancel} onMouseLeave={hover.leave}>{popover()}</AttachedFlyout>}
    </>
  )
}

/** The catalog, read while the menu is shown; `retry` fetches it again. */
function useCatalog(workspaceId: string): { index: SkillEntry[] | null; failed: boolean; retry(): void } {
  const skills = useRuntime(workspaceId)?.skills
  const [index, setIndex] = useState<SkillEntry[] | null>(null)
  const [failed, setFailed] = useState(false)
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    if (!skills) return
    let gone = false
    setFailed(false)
    skills.index(attempt > 0 ? { refresh: true } : {}).then(
      (entries) => { if (!gone) setIndex(entries) },
      () => { if (!gone) setFailed(true) },
    )
    return () => { gone = true }
  }, [skills, attempt])
  // A person may have put a skill in `.cate/skills/` by hand.
  useEffect(() => { void skills?.rescan().catch(() => {}) }, [skills])
  return { index, failed, retry: () => setAttempt((n) => n + 1) }
}

function SkillsMenuPopover({ pos, workspaceId, triggerRef, onPlace, onPin, onClose }: {
  /** Where a floating menu sits; omitted when an `AttachedFlyout` holds it. */
  pos?: PopoverPos
  workspaceId: string
  triggerRef: RefObject<HTMLButtonElement>
  onPlace: (skill: PickedSkill) => void
  /** The menu should stay open until it is dismissed. */
  onPin: () => void
  onClose: () => void
}): JSX.Element {
  const rootRef = useRef<HTMLDivElement>(null)
  const state = useWorkspaceSkills(workspaceId)
  useDismissableLayer({ open: true, contentRef: rootRef, triggerRefs: [triggerRef], onDismiss: onClose })
  return (
    <div
      ref={rootRef}
      data-skills-menu=""
      className={pos ? `fixed w-[236px] ${POPOVER_SURFACE}` : 'w-full'}
      style={pos ? { left: pos.left, bottom: pos.bottom, transform: pos.scale ? `scale(${pos.scale})` : undefined, transformOrigin: 'bottom left' } : undefined}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {!state ? (
        <div className="flex items-center justify-center py-6"><Spinner size={18} label="Loading skills" className="text-muted" /></div>
      ) : !state.trusted ? (
        <div className="flex flex-col items-center gap-2.5 px-3 py-4 text-center">
          <Puzzle size={18} className="text-muted opacity-50" />
          <span className="text-[11px] text-muted leading-relaxed">Skills need a trusted workspace.<br />This one isn’t trusted.</span>
        </div>
      ) : (
        <SkillList workspaceId={workspaceId} skills={state.skills} maxHeight={pos ? `min(472px, calc(100dvh - ${pos.bottom + 60}px))` : 'min(472px, calc(60vh - 48px))'} onPlace={onPlace} onPin={onPin} onClose={onClose} />
      )}
    </div>
  )
}

type Row = { skill: WorkspaceSkill } | { entry: SkillEntry }

function SkillList({ workspaceId, skills, maxHeight, onPlace, onPin, onClose }: {
  workspaceId: string
  skills: WorkspaceSkill[]
  maxHeight: string
  onPlace: (skill: PickedSkill) => void
  onPin: () => void
  onClose: () => void
}): JSX.Element {
  const runtime = useRuntime(workspaceId)
  const { index, failed, retry } = useCatalog(workspaceId)
  const [query, setQuery] = useState('')
  const [closed, setClosed] = useState({ workspace: false, catalog: false })
  const [limit, setLimit] = useState(CATALOG_STEP)
  const [error, setError] = useState<string | null>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const rowsRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)

  const found = useMemo(() => skillRows(index ?? [], skills, skillSearchTerms(query)), [index, skills, query])
  // A search looks in both groups, whichever is closed.
  const searching = query.trim() !== ''
  const workspace: Row[] = searching || !closed.workspace ? found.workspace.map((skill) => ({ skill })) : []
  const catalog: Row[] = searching || !closed.catalog ? found.catalog.slice(0, limit).map((entry) => ({ entry })) : []
  const rows = [...workspace, ...catalog]
  const more = !(closed.catalog && !searching) && found.catalog.length > limit

  const install = (skill: Parameters<typeof installSkill>[1]) => { onPin(); installSkill(workspaceId, skill) }
  const place = (row: Row) => {
    const picked = pickedOf(row)
    if (picked.install) onPin()
    onPlace(picked)
    if (!picked.install) onClose()
  }
  const uninstall = async (skill: WorkspaceSkill) => {
    if (!(await clientUi().confirm(`Uninstall ${skill.name}? This deletes .cate/skills/${skill.name}.`))) return
    try { await runtime?.skills.uninstall({ name: skill.name }) } catch (e) { setError(errorMessage(e, `Could not uninstall ${skill.name}.`)) }
  }

  const nav = useListNavigation({ count: rows.length, initial: -1, onPick: (i) => place(rows[i]), typeInto: inputRef })
  useFocusWhileShown(listRef, true)
  // The end is near, by key or by scrolling: draw more of the catalog.
  const extend = () => setLimit((n) => n + CATALOG_STEP)
  useEffect(() => { if (more && nav.active >= rows.length - 5) extend() }, [more, nav.active, rows.length])

  const rowAt = (row: Row, i: number) => (
    <SkillRow
      key={'skill' in row ? `w:${row.skill.name}` : row.entry.id}
      workspaceId={workspaceId}
      row={row}
      nav={nav.rowProps(i)}
      onLeave={() => nav.setActive(-1)}
      onPlace={() => place(row)}
      onInstall={install}
      onUninstall={uninstall}
    />
  )
  const heading = (group: 'workspace' | 'catalog', label: string, count: number | null) => (
    <CollapsibleHeader
      className={MENU_HEADING}
      open={searching || !closed[group]}
      onToggle={() => setClosed((was) => ({ ...was, [group]: !was[group] }))}
    >
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {count !== null && <span className="font-normal tabular-nums">{count}</span>}
    </CollapsibleHeader>
  )

  return (
    <div ref={listRef} role="listbox" aria-label="Skills" tabIndex={-1} data-menu-keys="" onKeyDown={nav.onKeyDown} className="p-1 outline-none">
      <div className="flex items-center gap-1 px-0.5 py-1.5">
        <PaletteTextInput
          ref={inputRef}
          {...nav.fieldProps}
          icon={<Search size={14} />}
          containerClassName="min-w-0 flex-1"
          value={query}
          spellCheck={false}
          placeholder="Search skills"
          aria-label="Search skills"
          onChange={(e) => {
            setQuery(e.target.value)
            setLimit(CATALOG_STEP)
            nav.setActive(e.target.value.trim() ? 0 : -1)
            rowsRef.current?.scrollTo?.({ top: 0 })
          }}
        />
        <IconButton label="Skill sources" tooltipPlacement="top" onClick={() => { onClose(); clientUi().openSettings('skills') }}><Settings size={14} /></IconButton>
      </div>
      {error && (
        <div role="alert" className="px-2 pb-1 flex items-start gap-1.5 text-[11px] text-danger">
          <span className="flex-1">{error}</span>
          <button onClick={() => setError(null)} aria-label="Dismiss" className="opacity-60 hover:opacity-100"><X size={11} /></button>
        </div>
      )}
      <div
        ref={rowsRef}
        className="no-scrollbar overflow-y-auto overscroll-contain"
        style={{ maxHeight }}
        onScroll={(e) => {
          const box = e.currentTarget
          if (more && box.scrollHeight - box.scrollTop - box.clientHeight < 200) extend()
        }}
      >
        {(!searching || found.workspace.length > 0) && (
          <>
            {heading('workspace', 'In this workspace', skills.length ? found.workspace.length : null)}
            {workspace.map(rowAt)}
            {!skills.length && !closed.workspace && <div className="px-2 py-1 text-[11px] text-muted">No skills yet. Pick one below.</div>}
            <div role="separator" className={MENU_SEPARATOR} />
          </>
        )}
        {heading('catalog', 'Catalog', index ? found.catalog.length : null)}
        {catalog.map((row, i) => rowAt(row, workspace.length + i))}
        {failed ? (
          <div role="alert" className="flex items-center gap-1.5 px-2 py-1 text-[11px] text-muted">
            <span className="flex-1">Couldn’t load the catalog</span>
            <Button size="sm" variant="ghost" className="-my-1" onClick={retry}>Retry</Button>
          </div>
        ) : !index ? (
          <div className="flex items-center justify-center py-3"><Spinner size={14} label="Loading the catalog" className="text-muted" /></div>
        ) : searching && rows.length === 0 && <div className="px-2 py-1 text-[11px] text-muted">No skills found</div>}
      </div>
    </div>
  )
}

const pickedOf = (row: Row): PickedSkill => 'skill' in row ? pickedFromWorkspace(row.skill) : pickedFromCatalog(row.entry)

/** The one thing a row says about its skill. */
function rowStatus(row: Row): { text: string; tone: string } | null {
  if ('entry' in row) {
    const { firstParty, stars } = row.entry
    if (firstParty) return { text: 'Cate', tone: 'text-muted' }
    return stars ? { text: `★ ${stars >= 1000 ? `${Math.round(stars / 1000)}k` : stars}`, tone: 'text-muted tabular-nums' } : null
  }
  switch (row.skill.state) {
    case 'failed': return { text: 'Failed', tone: 'text-danger' }
    case 'missing': return { text: 'Not installed', tone: 'text-muted' }
    case 'installing': return null
    case 'installed': return row.skill.source ? null : { text: 'Local', tone: 'text-muted' }
  }
}

function SkillRow({ workspaceId, row, nav, onLeave, onPlace, onInstall, onUninstall }: {
  workspaceId: string
  row: Row
  nav: ListRowNavProps
  onLeave: () => void
  onPlace: () => void
  onInstall: (skill: NonNullable<PickedSkill['install']>) => void
  onUninstall: (skill: WorkspaceSkill) => void
}): JSX.Element {
  const [menuOpen, setMenuOpen] = useState(false)
  const skill = 'skill' in row ? row.skill : null
  const label = 'skill' in row ? row.skill.title : row.entry.name
  const { description } = 'skill' in row ? row.skill : row.entry
  const source: SkillSourceRef | undefined = 'skill' in row ? row.skill.source : row.entry.source
  const picked = pickedOf(row)
  const installing = skill?.state === 'installing'
  const status = rowStatus(row)
  const showActions = !installing && (nav['data-active'] || menuOpen)
  const { 'data-menu-item': menuItem, 'data-key': digit, ...rowNav } = nav

  const openMenu = async (anchor?: MenuAnchor) => {
    const update = skill?.state === 'installed' && skill.id && skill.source
      ? { id: skill.id, name: skill.name, description: skill.description, source: skill.source } : null
    const entries: MenuEntry[] = [
      { id: 'place', label: 'Place on Canvas' },
      ...(picked.install ? [{ id: 'install', label: skill ? 'Install Again' : 'Install' }] : []),
      ...(update ? [{ id: 'update', label: 'Update' }] : []),
      ...(source ? [{ id: 'github', label: 'Open on GitHub' }] : []),
      ...(skill ? [{ type: 'separator' as const }, { id: 'uninstall', label: 'Uninstall…', danger: true }] : []),
    ]
    setMenuOpen(true)
    const choice = await showMenu(entries, { label: `${label} actions`, anchor })
    setMenuOpen(false)
    if (choice === 'place') onPlace()
    else if (choice === 'install' && picked.install) onInstall(picked.install)
    else if (choice === 'update' && update) onInstall(update)
    else if (choice === 'github' && source) clientUi().openExternal(skillSourceUrl(source))
    else if (choice === 'uninstall' && skill) onUninstall(skill)
  }

  return (
    <div
      {...rowNav}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.effectAllowed = 'copy'
        e.dataTransfer.setData(SKILL_DRAG_TYPE, skillDragData(workspaceId, picked))
      }}
      onMouseLeave={onLeave}
      onClick={(e) => { if (!(e.target as HTMLElement).closest('button')) onPlace() }}
      // Enter on one of the row's own buttons presses it, not the row.
      onKeyDown={(e) => { if (e.key === 'Enter' && e.target !== e.currentTarget) e.stopPropagation() }}
      onContextMenu={(e) => { e.preventDefault(); if (!installing) void openMenu() }}
      title={[skill?.error, description, source?.repo].filter(Boolean).join('\n\n')}
      aria-busy={installing || undefined}
      className={`rounded-md select-none cursor-pointer ${nav['data-active'] ? 'bg-row-selected' : ''}`}
    >
      <div className={MENU_ROW} data-menu-item={menuItem} data-key={digit}>
        <span className="flex-1 min-w-0 truncate">{label}</span>
        {installing ? <Spinner size={13} label={`Installing ${label}`} className="shrink-0 text-muted" /> : (
          <>
            {status && <span className={`${showActions ? 'hidden' : ''} shrink-0 text-[11px] ${status.tone}`}>{status.text}</span>}
            <div className={`${showActions ? 'flex' : 'hidden'} shrink-0 items-center gap-0.5`}>
              {picked.install && (
                <IconButton label={skill ? 'Install again' : 'Install'} size={20} tooltipPlacement="top" onClick={(e) => { e.stopPropagation(); onInstall(picked.install!) }}>
                  {skill ? <RefreshCw size={13} /> : <Download size={13} />}
                </IconButton>
              )}
              <IconButton label="Place on canvas" size={20} tooltipPlacement="top" onClick={(e) => { e.stopPropagation(); onPlace() }}><Plus size={13} /></IconButton>
              <MoreButton
                label="More actions"
                open={menuOpen}
                onOpen={(anchor) => void openMenu(anchor)}
                className={`inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md transition-colors hover:bg-hover hover:text-primary ${menuOpen ? 'bg-hover text-primary' : 'text-secondary'}`}
              />
            </div>
          </>
        )}
      </div>
    </div>
  )
}
