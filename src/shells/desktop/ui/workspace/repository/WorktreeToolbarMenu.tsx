// The canvas toolbar's parallel worktrees menu, the home of worktree tooling:
// one list, a line per worktree. Picking a row focuses its canvas lens; the
// row says the one thing that matters about where its work stands. Pointing at
// it shows buttons that open a terminal or chat bound to it (click = here,
// drag = drop anywhere on the canvas) and its menu, which has everything that
// applies to its state, its next step first. Below: a new
// worktree (new branch, existing branch or PR), cleaning up merged and
// missing ones, and git init when the folder is not a repository. The heavy
// subscriptions live in the popover body, mounted only while the menu is open.

import React, { useCallback, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { Plus, Check, X } from 'lucide-react'
import { TriangleAlert as Warning } from 'lucide-react'
import { Split as ArrowsSplit } from 'lucide-react'
import { useRuntime } from '../../kernel/rpc'
import { clientUi, errorMessage } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { Button, FloatingLayer, Icon, IconButton, MENU_HEADING, MENU_ROW, MENU_SEPARATOR, MoreButton, POPOVER_SURFACE, Spinner, Tooltip, anchorScale, useDismissableLayer, useFocusWhileShown, useListNavigation, type ListNavigation, type ListRowNavProps } from '../../kernel/interaction'
import { isLiveWorktree, worktreeColor, worktreePalette, type JoinedWorktree } from '@workspace/repository/contract'
import { worktreeState, type WorktreeLaunchType } from '@workspace/repository/client'
import { AttachedFlyout, isTextEntry, useHoverIntent } from '../../kernel/interaction'
import { useRepositoryUi } from './context'
import { CreateWorktreeForm } from './CreateWorktreeForm'
import { useGitStatus } from './gitStatus'
import { useWorktrees } from './worktrees'
import { useParallelWork, runWorktreeContextMenu, type CardCallbacks, type WorktreeMenuContext } from './parallelWork'
import { useWorktreeStatuses, worktreeFact, type WorktreeFact } from './worktreeStatuses'
import { useTheme } from './colors'

export interface WorktreeMenuTriggerProps {
  ref: RefObject<HTMLButtonElement>
  onClick: () => void
  /** The menu is open or a worktree is focused on the canvas. */
  active: boolean
  icon: ReactNode
}

export interface WorktreeToolbarMenuProps {
  /** The canvas new panels open on. */
  canvasPanelId: string
  menuSide?: 'up' | 'right'
  onOpenChange?: (open: boolean) => void
  /** Draws the toolbar button (client layout owns the toolbar chrome). */
  renderTrigger: (props: WorktreeMenuTriggerProps) => ReactNode
  /** Registers the toggle for the toolbar's keyboard action; may return a
   *  cleanup. */
  bindToggle?: (toggle: () => void) => void | (() => void)
}

interface PopoverPos {
  left: number
  bottom: number
  scale?: number
}

export const WorktreeToolbarMenu: React.FC<WorktreeToolbarMenuProps> = ({
  canvasPanelId,
  menuSide = 'up',
  onOpenChange,
  renderTrigger,
  bindToggle,
}) => {
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<PopoverPos | null>(null)
  // The toolbar card the menu hangs from (horizontal bar only).
  const [bar, setBar] = useState<HTMLElement | null>(null)
  const btnRef = useRef<HTMLButtonElement>(null)
  const { focusedWorktreeId } = useRepositoryUi()
  const active = open || !!focusedWorktreeId

  // Notify the parent card on real open/close transitions only (not on every
  // render), so an open fly-out keeps the collapsing toolbar expanded.
  const onOpenChangeRef = useRef(onOpenChange)
  onOpenChangeRef.current = onOpenChange
  useEffect(() => {
    onOpenChangeRef.current?.(open)
  }, [open])

  const close = useCallback(() => setOpen(false), [])
  // Starting a new worktree pins the menu: leaving it no longer closes it.
  const pinned = useRef(false)
  const pin = useCallback(() => { pinned.current = true }, [])
  useEffect(() => {
    if (!open) pinned.current = false
  }, [open])

  const show = useCallback(() => {
    // Horizontal bar: the menu hangs from the toolbar card and slides out of it.
    // Compact vertical bar: it flies out to the card's right.
    const card = btnRef.current?.closest<HTMLElement>('[data-toolbar-card]') ?? btnRef.current
    setBar(card)
    if (card && menuSide === 'right') {
      const r = card.getBoundingClientRect()
      setPos({ left: r.right + 8, bottom: window.innerHeight - r.bottom, scale: anchorScale(card, r) })
    }
    setOpen(true)
  }, [menuSide])
  const toggle = useCallback(() => (open ? setOpen(false) : show()), [open, show])
  useEffect(() => bindToggle?.(toggle) ?? undefined, [bindToggle, toggle])

  // Resting the pointer on the button opens the menu and leaving it (and the
  // menu) closes it, unless it is pinned or a name is being typed in it.
  const hover = useHoverIntent({
    open: show,
    close: () => {
      if (pinned.current) return
      const active = document.activeElement
      if (active instanceof HTMLElement && active.closest('[data-worktree-menu]') && isTextEntry(active)) return
      setOpen(false)
    },
  })

  return (
    <>
      {/* Pressing the button keeps the focus, and so the digits, in the open list. */}
      <span className="flex" onMouseEnter={hover.enter} onMouseLeave={hover.leave} onMouseDown={(e) => { if (open) e.preventDefault() }}>
        {renderTrigger({ ref: btnRef, onClick: show, active, icon: <ArrowsSplit size={16} /> })}
      </span>
      {menuSide === 'right'
        ? open && pos && (
          <FloatingLayer zIndex={1000} onMouseEnter={hover.cancel} onMouseLeave={hover.leave}>
            <WorktreeMenuPopover pos={pos} triggerRef={btnRef} canvasPanelId={canvasPanelId} onPin={pin} onClose={close} />
          </FloatingLayer>
        )
        : (
          <AttachedFlyout bar={bar} open={open} onMouseEnter={hover.cancel} onMouseLeave={hover.leave}>
            <WorktreeMenuPopover triggerRef={btnRef} canvasPanelId={canvasPanelId} onPin={pin} onClose={close} />
          </AttachedFlyout>
        )}
    </>
  )
}

export interface WorktreeMenuPopoverProps {
  /** Where a floating menu sits; omitted when an `AttachedFlyout` holds it. */
  pos?: PopoverPos
  triggerRef: React.RefObject<HTMLButtonElement>
  canvasPanelId: string
  /** The menu should stay open until it is dismissed. */
  onPin?: () => void
  onClose: () => void
}

export const WorktreeMenuPopover: React.FC<WorktreeMenuPopoverProps> = ({
  pos,
  triggerRef,
  canvasPanelId,
  onPin,
  onClose,
}) => {
  const host = useRepositoryUi()
  const { workspaceId, root: rootPath } = host
  const theme = useTheme()
  const runtime = useRuntime(workspaceId)
  const rootRef = useRef<HTMLDivElement>(null)
  // The "new worktree" view; `from` is the branch it was started from.
  const [creating, setCreating] = useState<{ from?: string } | null>(null)
  const beginCreate = (from?: string) => { onPin?.(); setCreating({ from }) }
  const [selected, setSelected] = useState<Set<string>>(() => new Set(host.focusedWorktreeId ? [host.focusedWorktreeId] : []))
  const selectionAnchor = useRef<string | null>(host.focusedWorktreeId)
  const [deleting, setDeleting] = useState(false)
  const [showMerged, setShowMerged] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // Worktree id with a slow git op (publish / PR / update / merge / discard) in
  // flight: drives that row's inline spinner so the work is visible.
  const [busyId, setBusyId] = useState<string | null>(null)

  const snapshot = useGitStatus(workspaceId, rootPath)
  const isRepo = rootPath ? snapshot.isRepo : false
  const joined = useWorktrees()
  const live = useMemo(() => joined.filter(isLiveWorktree), [joined])
  const orphans = useMemo(() => joined.filter((w) => !isLiveWorktree(w)), [joined])
  const primaryBranch = useMemo(
    () => snapshot.worktrees.find((w) => w.isCurrent)?.branch ?? '',
    [snapshot.worktrees],
  )

  const { focusWorktree, focusedWorktreeId, setHoveredWorktree } = host
  const { statusByPath, prByPath, fetching, fetchFailed, refresh } = useWorktreeStatuses(workspaceId, rootPath, live)
  const onChanged = useCallback(() => refresh(), [refresh])
  const { createWorktree, openBranch, checkoutPr, launchInWorktree, handlePrune, removeOrphan, makeCallbacks, handleDeleteSelected } = useParallelWork(
    { setError, onChanged, setBusy: setBusyId },
  )
  const baseRef = useMemo(() => Object.values(statusByPath).find((s) => s.base)?.base?.ref ?? null, [statusByPath])
  const states = useMemo(() => Object.fromEntries(live.map((wt) => [wt.id, worktreeState(wt, statusByPath[wt.path], prByPath[wt.path])])), [live, statusByPath, prByPath])
  const merged = live.filter((wt) => !wt.isPrimary && states[wt.id].stage === 'pr-merged')
  const shown = showMerged ? live : live.filter((wt) => !merged.includes(wt))

  useDismissableLayer({ open: !deleting, contentRef: rootRef, triggerRefs: [triggerRef], onDismiss: onClose })

  // Never leave a worktree highlighted on the canvas once the menu is gone.
  useEffect(() => () => setHoveredWorktree(null), [setHoveredWorktree])

  const launch = useCallback(
    (wt: JoinedWorktree, type: string) => {
      void launchInWorktree(wt, type, canvasPanelId)
      onClose()
    },
    [launchInWorktree, canvasPanelId, onClose],
  )

  const selectWorktree = (id: string, extend: boolean) => {
    if (deleting) return
    if (extend) {
      const anchor = live.findIndex((wt) => wt.id === selectionAnchor.current)
      const end = live.findIndex((wt) => wt.id === id)
      setSelected((current) => new Set([
        ...current,
        ...live.slice(anchor < 0 ? end : Math.min(anchor, end), Math.max(anchor, end) + 1).map((wt) => wt.id),
      ]))
      if (anchor < 0) selectionAnchor.current = id
    } else {
      const next = selected.size === 1 && selected.has(id) ? null : id
      setSelected(new Set(next ? [next] : []))
      selectionAnchor.current = next
      focusWorktree(next)
    }
  }
  const selectedWorktrees = live.filter((wt) => !wt.isPrimary && selected.has(wt.id))
  const deleteWorktrees = async (targets: JoinedWorktree[]) => {
    if (deleting || targets.length === 0) return
    setDeleting(true)
    try {
      const removed = await handleDeleteSelected(targets)
      setSelected((current) => new Set([...current].filter((id) => !removed.includes(id))))
      if (focusedWorktreeId && removed.includes(focusedWorktreeId)) focusWorktree(null)
    } finally {
      setDeleting(false)
    }
  }

  const handleInit = useCallback(async () => {
    if (!rootPath || !runtime) return
    setError(null)
    try {
      await runtime.vcs.init({ cwd: rootPath })
    } catch (err: unknown) {
      setError(`Couldn’t initialize git: ${errorMessage(err, 'The operation failed.')}`)
    }
  }, [rootPath, runtime])

  return (
    <div
      ref={rootRef}
      data-worktree-menu=""
      className={pos
        ? `fixed w-[236px] no-scrollbar overflow-y-auto overscroll-contain ${POPOVER_SURFACE}`
        : 'w-full no-scrollbar overflow-y-auto overscroll-contain'}
      style={pos
        ? {
          left: pos.left,
          bottom: pos.bottom,
          transform: pos.scale ? `scale(${pos.scale})` : undefined,
          transformOrigin: 'bottom left',
          maxHeight: `min(520px, calc(100dvh - ${pos.bottom + 12}px))`,
        }
        : { maxHeight: 'min(520px, 60vh)' }}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {error && (
        <div className="px-3 pt-2 flex items-start gap-1.5 text-[11px] text-danger">
          <span className="flex-1 whitespace-pre-line">{error}</span>
          <button onClick={() => setError(null)} aria-label="Dismiss" className="opacity-60 hover:opacity-100">
            <X size={11} />
          </button>
        </div>
      )}

      {rootPath && snapshot.loading ? (
        <div className="flex items-center justify-center py-6">
          <Spinner size={18} label="Loading worktrees" className="text-muted" />
        </div>
      ) : snapshot.error ? (
        <div role="alert" className="px-3 py-4 text-center text-[11px] text-muted">{snapshot.error}</div>
      ) : !isRepo ? (
        <div className="flex flex-col items-center gap-2.5 px-3 py-4 text-center">
          <ArrowsSplit size={18} className="text-muted opacity-50" />
          <span className="text-[11px] text-muted leading-relaxed">
            Parallel branches need a git repository.
            <br />
            This folder isn’t one yet.
          </span>
          <button
            onClick={() => void handleInit()}
            className="px-3 py-1.5 rounded-lg bg-surface-3 hover:bg-surface-4 text-secondary hover:text-primary text-[12px] transition-colors"
          >
            Initialize git repository
          </button>
        </div>
      ) : creating ? (
        <CreateWorktreeForm
          defaultBaseBranch={baseRef ?? primaryBranch}
          workspaceId={workspaceId}
          rootPath={rootPath}
          worktrees={live}
          from={creating.from}
          onSubmit={async (name, base) => { await createWorktree(name, base); setCreating(null) }}
          onOpenBranch={async (branch) => { await openBranch(branch); setCreating(null) }}
          onCheckoutPr={async (pr) => { await checkoutPr(pr); setCreating(null) }}
          onFocusWorktree={(wt) => {
            setSelected(new Set([wt.id]))
            selectionAnchor.current = wt.id
            focusWorktree(wt.id)
            setCreating(null)
          }}
          onCancel={() => setCreating(null)}
        />
      ) : (
        // The last row that takes keys is "New worktree…".
        <WorktreeList
          count={shown.length + 1}
          onPick={(index) => {
            if (deleting) return
            if (index === shown.length) beginCreate()
            else if (busyId !== shown[index].id) selectWorktree(shown[index].id, false)
          }}
        >
          {(nav) => (
            <>
              {shown.map((wt, index) => {
                const state = states[wt.id]
                const status = statusByPath[wt.path]
                const cb = makeCallbacks(wt, baseRef)
                return (
                  <WorktreeRow
                    workspaceId={workspaceId}
                    key={wt.id}
                    nav={nav.rowProps(index)}
                    wt={wt}
                    focused={selected.has(wt.id)}
                    fact={worktreeFact(status, state)}
                    menu={{
                      isPrimary: !!wt.isPrimary,
                      state,
                      baseRef,
                      upstream: status?.upstream ?? null,
                      behindBase: status?.base?.behind,
                      deleteCount: selected.has(wt.id) ? selectedWorktrees.length : 0,
                      canCopy: !!clientUi().writeClipboard,
                      canBranch: !!wt.branch,
                    }}
                    busy={busyId === wt.id}
                    cb={{ ...cb, ...(selected.has(wt.id) && selectedWorktrees.length > 0 ? { onDelete: () => void deleteWorktrees(selectedWorktrees) } : {}) }}
                    disabled={deleting}
                    onFocus={(extend) => selectWorktree(wt.id, extend)}
                    onHover={(on) => {
                      setHoveredWorktree(on ? wt.id : null)
                      // Left: the row shows its status again, not its buttons.
                      if (!on) nav.setActive(-1)
                    }}
                    launchTypes={host.launchTypes}
                    onLaunch={(type) => launch(wt, type)}
                    onBranch={() => beginCreate(wt.branch)}
                  />
                )
              })}
              {merged.length > 0 && (
                <div className={MENU_ROW}>
                  <Check size={14} className="shrink-0 text-success" />
                  <button
                    onClick={() => setShowMerged((v) => !v)}
                    aria-expanded={showMerged}
                    className="flex-1 min-w-0 truncate text-left text-secondary hover:text-primary"
                  >
                    {merged.length} merged ({merged.map((wt) => `#${states[wt.id].pr?.number}`).join(', ')})
                  </button>
                  <Button size="sm" variant="ghost" className="-my-1" onClick={() => void deleteWorktrees(merged)} disabled={deleting}>Clean up</Button>
                </div>
              )}
              <div role="separator" className={MENU_SEPARATOR} />
              <button
                type="button"
                {...nav.rowProps(shown.length)}
                onMouseLeave={() => nav.setActive(-1)}
                disabled={deleting}
                className={`${MENU_ROW} ${nav.active === shown.length ? 'bg-row-selected' : ''}`}
              >
                <Plus size={14} className="shrink-0 text-muted" />
                <span>New worktree…</span>
              </button>
              {fetchFailed && !fetching && (
                <div className="flex items-center gap-1.5 px-2 py-1 text-[11px] text-muted">
                  <span className="flex-1">Couldn’t fetch from the remote</span>
                  <Button size="sm" variant="ghost" className="-my-1" onClick={() => refresh({ fetch: true })}>Retry</Button>
                </div>
              )}
              {orphans.length > 0 && (
                <>
                  <div role="separator" className={MENU_SEPARATOR} />
                  <div className="flex items-center gap-1.5 pr-2">
                    <span className={`flex-1 flex items-center gap-1.5 ${MENU_HEADING}`}>
                      <Warning size={11} className="shrink-0" />
                      Couldn’t find {orphans.length} {orphans.length === 1 ? 'branch' : 'branches'}
                    </span>
                    <Tooltip label="Remove missing worktrees">
                      <Button size="sm" variant="ghost" className="-my-1" onClick={() => void handlePrune(orphans)}>Clean up</Button>
                    </Tooltip>
                  </div>
                  {orphans.map((wt) => (
                    <div key={wt.id} className={`${MENU_ROW} opacity-60`}>
                      <span className="flex-1 min-w-0 truncate" style={{ color: worktreeColor(wt.color, theme) }}>{wt.label || wt.branch}</span>
                      <Button size="sm" variant="danger" className="-my-1" onClick={() => void removeOrphan(wt.id)}>Remove</Button>
                    </div>
                  ))}
                </>
              )}
            </>
          )}
        </WorktreeList>
      )}
    </div>
  )
}

/** The rows with every list's keys: ↑/↓, Home/End, Enter and digits. It takes
 *  focus when shown, like every menu, and gives it back when it closes. */
const WorktreeList: React.FC<{
  count: number
  onPick: (index: number) => void
  children: (nav: ListNavigation) => ReactNode
}> = ({ count, onPick, children }) => {
  const ref = useRef<HTMLDivElement>(null)
  const nav = useListNavigation({ count, initial: -1, onPick })
  useFocusWhileShown(ref, true)
  return (
    <div ref={ref} role="listbox" aria-label="Worktrees" aria-multiselectable tabIndex={-1} data-menu-keys="" onKeyDown={nav.onKeyDown} className="p-1 outline-none">
      {children(nav)}
    </div>
  )
}

// ---------------------------------------------------------------------------
// A draggable spawn button: click opens on this canvas, drag drops anywhere.
// ---------------------------------------------------------------------------

const SpawnButton: React.FC<{
  icon: React.ReactNode
  title: string
  workspaceId: string
  panelType: string
  cwd: string
  worktreeId: string
  onClick: () => void
  disabled: boolean
}> = ({ icon, title, workspaceId, panelType, cwd, worktreeId, onClick, disabled }) => (
  <IconButton
    label={title}
    size={20}
    tooltipPlacement="top"
    aria-disabled={disabled}
    draggable={!disabled}
    onDragStart={(e) => {
      e.dataTransfer.effectAllowed = 'copy'
      e.dataTransfer.setData('application/cate-spawn', JSON.stringify({ workspaceId, panelType, cwd, worktreeId }))
    }}
    onClick={(e) => { e.stopPropagation(); if (!disabled) onClick() }}
    className="cursor-grab active:cursor-grabbing"
  >
    {icon}
  </IconButton>
)

// ---------------------------------------------------------------------------
// A single worktree row: its name, in its color, and the one fact on where its
// work stands. On the active row (pointed at, or reached by key) its buttons take
// the fact's place: open a panel in it, and its menu. Click focuses the lens;
// inline rename + recolor.
// ---------------------------------------------------------------------------

const WorktreeRow: React.FC<{
  workspaceId: string
  nav: ListRowNavProps
  wt: JoinedWorktree
  focused: boolean
  fact: WorktreeFact | null
  menu: WorktreeMenuContext
  busy?: boolean
  cb: CardCallbacks
  disabled: boolean
  onFocus: (extend: boolean) => void
  onHover: (on: boolean) => void
  launchTypes: readonly WorktreeLaunchType[]
  onLaunch: (type: string) => void
  /** Starts a new worktree from this one's branch. */
  onBranch: () => void
}> = ({ workspaceId, nav, wt, focused, fact, menu, busy, cb, launchTypes, disabled, onFocus, onHover, onLaunch, onBranch }) => {
  const isPrimary = !!wt.isPrimary
  const label = wt.label || wt.branch || (isPrimary ? 'main' : '(detached)')
  const theme = useTheme()
  const color = worktreeColor(wt.color, theme) || 'var(--text-primary)'
  const [renaming, setRenaming] = useState(false)
  const [renameValue, setRenameValue] = useState(label)
  const [recoloring, setRecoloring] = useState(false)

  const commitRename = useCallback(() => {
    setRenaming(false)
    const next = renameValue.trim()
    if (!disabled && next !== label) cb.onRename(next || undefined)
  }, [renameValue, label, cb, disabled])

  const [menuOpen, setMenuOpen] = useState(false)
  // The digit is drawn at the end of the row's line, not of its whole box.
  const { 'data-menu-item': menuItem, 'data-key': digit, ...rowNav } = nav
  const showActions = nav['data-active'] || menuOpen
  const openMenu = useCallback(
    async (anchor?: MenuAnchor) => {
      setMenuOpen(true)
      await runWorktreeContextMenu({
        ctx: menu,
        cb,
        beginRename: () => { setRenameValue(label); setRenaming(true) },
        beginRecolor: () => setRecoloring((v) => !v),
        beginBranch: onBranch,
        anchor,
      })
      setMenuOpen(false)
    },
    [menu, cb, label, onBranch],
  )

  return (
    <div
      {...rowNav}
      onMouseEnter={() => onHover(true)}
      onMouseLeave={() => onHover(false)}
      onClick={(e) => {
        if (busy || disabled) return
        if ((e.target as HTMLElement).closest('button, input, [role="button"]')) return
        onFocus(e.shiftKey)
      }}
      // Enter on one of the row's own buttons presses it, not the row.
      onKeyDown={(e) => { if (e.key === 'Enter' && e.target !== e.currentTarget) e.stopPropagation() }}
      onContextMenu={(e) => { e.preventDefault(); if (!busy && !disabled) void openMenu() }}
      title={busy ? 'Working…' : wt.path}
      aria-busy={busy || undefined}
      aria-selected={focused}
      className={`group rounded-md select-none ${busy ? 'opacity-60 cursor-wait' : 'cursor-pointer'} ${nav['data-active'] ? 'bg-row-selected' : ''}`}
      style={focused ? { backgroundColor: `color-mix(in srgb, ${color} 16%, transparent)` } : undefined}
    >
      <div className={MENU_ROW} data-menu-item={menuItem} data-key={digit}>
        {renaming ? (
          <input
            autoFocus
            disabled={disabled}
            value={renameValue}
            onChange={(e) => setRenameValue(e.target.value)}
            onKeyDown={(e) => {
              // Back to the list; leaving the field saves the name.
              if (e.key === 'Enter') e.currentTarget.closest<HTMLElement>('[role="listbox"]')?.focus()
              if (e.key === 'Escape') setRenaming(false)
            }}
            onBlur={commitRename}
            className="flex-1 min-w-0 bg-surface-5 rounded px-1 border border-focus outline-none text-primary"
          />
        ) : (
          <span
            className="flex-1 min-w-0 truncate"
            style={{ color }}
            onDoubleClick={(e) => { if (!disabled && !e.shiftKey) { setRenameValue(label); setRenaming(true) } }}
          >
            {label}
          </span>
        )}

        {!renaming && (busy ? <Spinner size={13} className="text-muted" /> : (
          <>
            <div className={`${showActions ? 'hidden' : 'flex'} shrink-0 items-center gap-1.5 text-[11px]`}>
              {isPrimary && <span className="text-muted">base</span>}
              {fact && <span className={fact.tone}>{fact.text}</span>}
            </div>
            <div className={`${showActions ? 'flex' : 'hidden'} shrink-0 items-center gap-0.5`}>
              {launchTypes.map(({ type, label: title, icon }) => (
                <SpawnButton
                  key={type}
                  icon={<Icon name={icon} size={13} />}
                  title={title}
                  workspaceId={workspaceId}
                  panelType={type}
                  disabled={disabled}
                  cwd={wt.path}
                  worktreeId={wt.id}
                  onClick={() => onLaunch(type)}
                />
              ))}
              <MoreButton
                label="More actions"
                open={menuOpen}
                disabled={disabled}
                onOpen={(anchor) => void openMenu(anchor)}
                className={`inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md transition-colors hover:bg-hover hover:text-primary ${menuOpen ? 'bg-hover text-primary' : 'text-secondary'}`}
              />
            </div>
          </>
        ))}
      </div>

      {recoloring && (
        <div className="flex items-center gap-1.5 flex-wrap pb-1.5 px-2">
          {worktreePalette(theme).map(({ key, color: c }) => (
            <Tooltip key={key} label={key}>
            <button
              aria-label={key}
              disabled={disabled}
              onClick={(e) => { e.stopPropagation(); cb.onRecolor(key); setRecoloring(false) }}
              className="w-3.5 h-3.5 rounded-full transition-transform hover:scale-110"
              style={{
                backgroundColor: c,
                outline: key === wt.color ? '2px solid var(--text-primary)' : 'none',
                outlineOffset: 1,
              }}
            />
            </Tooltip>
          ))}
        </div>
      )}
    </div>
  )
}
