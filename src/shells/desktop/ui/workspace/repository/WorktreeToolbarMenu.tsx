// The canvas toolbar's parallel worktrees menu, the home of worktree tooling.
// Per worktree: focus its canvas lens (click the row), see its git status, PR
// state and open panels, open a terminal or chat bound to it (click = here,
// drag = drop anywhere on the canvas), recolor and rename inline, and reach
// publish / PR / update / merge / discard through the row menu. Plus starting
// a new worktree, cleaning up missing ones, and git init when the folder is
// not a repository. The heavy subscriptions live in the popover body, mounted
// only while the menu is open.

import React, { useCallback, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { Plus, Check, X, GitPullRequest } from 'lucide-react'
import { TriangleAlert as Warning } from 'lucide-react'
import { Split as ArrowsSplit } from 'lucide-react'
import { useRuntime } from '../../kernel/rpc'
import { errorMessage } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { FloatingLayer, Icon, MoreButton, Spinner, Tooltip, anchorScale, useDismissableLayer } from '../../kernel/interaction'
import { isLiveWorktree, worktreeColor, worktreePalette, type JoinedWorktree, type PrStatusResult } from '@workspace/repository/contract'
import type { WorktreeLaunchType } from '@workspace/repository/client'
import { AttachedFlyout, isTextEntry, useHoverIntent } from '../../kernel/interaction'
import { useRepositoryUi } from './context'
import { CreateWorktreeForm } from './CreateWorktreeForm'
import { useGitStatus } from './gitStatus'
import { useWorktrees } from './worktrees'
import { useParallelWork, runWorktreeContextMenu, type CardCallbacks } from './parallelWork'
import { useWorktreeStatuses, humanStatus } from './worktreeStatuses'
import { useTheme } from './colors'

type PrStatus = PrStatusResult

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

  const show = useCallback(() => {
    // Horizontal bar: the menu hangs from the toolbar card and slides out of it.
    // Compact vertical bar: it flies out to the card's right.
    const cardEl = btnRef.current?.closest('[data-toolbar-card]') as HTMLElement | null
    setBar(cardEl ?? btnRef.current)
    const r = (cardEl ?? btnRef.current)?.getBoundingClientRect()
    if (r && menuSide === 'right') setPos({ left: r.right + 8, bottom: window.innerHeight - r.bottom, scale: (cardEl ?? btnRef.current) ? anchorScale((cardEl ?? btnRef.current)!, r) : undefined })
    setOpen(true)
  }, [menuSide])
  const toggle = useCallback(() => (open ? setOpen(false) : show()), [open, show])
  useEffect(() => bindToggle?.(toggle) ?? undefined, [bindToggle, toggle])

  // Resting the pointer on the button opens the menu and leaving it (and the
  // menu) closes it. A form being typed in keeps the menu until it is done.
  const hover = useHoverIntent({
    open: show,
    close: () => {
      const active = document.activeElement
      if (active instanceof HTMLElement && active.closest('[data-worktree-menu]') && isTextEntry(active)) return
      setOpen(false)
    },
  })

  return (
    <>
      <span className="flex" onMouseEnter={hover.enter} onMouseLeave={hover.leave}>
        {renderTrigger({ ref: btnRef, onClick: show, active, icon: <ArrowsSplit size={16} /> })}
      </span>
      {menuSide === 'right'
        ? open && pos && (
          <FloatingLayer zIndex={1000} onMouseEnter={hover.cancel} onMouseLeave={hover.leave}>
            <WorktreeMenuPopover pos={pos} triggerRef={btnRef} canvasPanelId={canvasPanelId} onClose={close} />
          </FloatingLayer>
        )
        : (
          <AttachedFlyout bar={bar} open={open} onMouseEnter={hover.cancel} onMouseLeave={hover.leave}>
            <WorktreeMenuPopover triggerRef={btnRef} canvasPanelId={canvasPanelId} onClose={close} />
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
  onClose: () => void
}

export const WorktreeMenuPopover: React.FC<WorktreeMenuPopoverProps> = ({
  pos,
  triggerRef,
  canvasPanelId,
  onClose,
}) => {
  const host = useRepositoryUi()
  const { workspaceId, root: rootPath } = host
  const theme = useTheme()
  const runtime = useRuntime(workspaceId)
  const rootRef = useRef<HTMLDivElement>(null)
  const [creating, setCreating] = useState(false)
  const [selected, setSelected] = useState<Set<string>>(() => new Set(host.focusedWorktreeId ? [host.focusedWorktreeId] : []))
  const selectionAnchor = useRef<string | null>(host.focusedWorktreeId)
  const [deleting, setDeleting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // Worktree id with a slow git op (publish / PR / update / merge / discard) in
  // flight — drives that row's inline spinner so the work is visible.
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
  const primaryLabel = useMemo(() => {
    const primary = joined.find((w) => w.isPrimary)
    return primaryBranch || primary?.branch || 'main'
  }, [joined, primaryBranch])

  const { focusWorktree, focusedWorktreeId, setHoveredWorktree, panels } = host
  // What's already open, per worktree and panel type.
  const panelCounts = useMemo(() => {
    const counts: Record<string, Partial<Record<string, number>>> = {}
    for (const p of panels) {
      if (!p.worktreeId) continue
      const c = counts[p.worktreeId] ??= {}
      c[p.type] = (c[p.type] ?? 0) + 1
    }
    return counts
  }, [panels])

  const { statusByPath, prByPath, refreshPr } = useWorktreeStatuses(workspaceId, live)
  const { createWorktree, checkoutPr, launchInWorktree, handlePrune, removeOrphan, makeCallbacks, handleDeleteSelected } = useParallelWork(
    primaryLabel,
    { setError, onPrCreated: refreshPr, setBusy: setBusyId },
  )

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
  const deleteSelected = async () => {
    if (deleting || selectedWorktrees.length === 0) return
    setDeleting(true)
    try {
      const removed = await handleDeleteSelected(selectedWorktrees)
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
        ? 'fixed z-[1000] w-[256px] overflow-y-auto overscroll-contain rounded-lg border border-white/[0.08] bg-surface-1 shadow-[0_12px_32px_-12px_rgb(0_0_0/0.8)] py-1 text-xs'
        : 'cate-rise w-full overflow-y-auto overscroll-contain py-2 text-xs'}
      style={pos
        ? {
          left: pos.left,
          bottom: pos.bottom,
          transform: pos.scale ? `scale(${pos.scale})` : undefined,
          transformOrigin: 'bottom left',
          maxHeight: `min(480px, calc(100dvh - ${pos.bottom + 12}px))`,
        }
        : { maxHeight: 'min(480px, 60vh)' }}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {error && (
        <div className="mx-2.5 mb-1 flex items-start gap-1.5 text-[11px] text-danger">
          <span className="flex-1">{error}</span>
          <button onClick={() => setError(null)} className="opacity-60 hover:opacity-100">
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
        <div className="cate-fade-in">
          <CreateWorktreeForm
            defaultBaseBranch={primaryBranch}
            workspaceId={workspaceId}
            rootPath={rootPath}
            onSubmit={async (name, baseRef) => { await createWorktree(name, baseRef); setCreating(false) }}
            onCheckoutPr={async (pr) => { await checkoutPr(pr); setCreating(false) }}
            onCancel={() => setCreating(false)}
          />
        </div>
      ) : (
        <>
          <div className="px-2.5 pt-0.5 pb-1 text-[11px] font-medium text-muted select-none">
            Parallel work
          </div>
          {live.map((wt) => (
            <WorktreeRow
              workspaceId={workspaceId}
              key={wt.id}
              wt={wt}
              primaryLabel={primaryLabel}
              focused={selected.has(wt.id)}
              status={humanStatus(statusByPath[wt.path], primaryLabel)}
              pr={prByPath[wt.path]}
              panels={panelCounts[wt.id]}
              busy={busyId === wt.id}
              cb={{ ...makeCallbacks(wt), ...(selected.has(wt.id) && selectedWorktrees.length > 0 ? { onDelete: () => void deleteSelected() } : {}) }}
              deleteCount={selected.has(wt.id) ? selectedWorktrees.length : 0}
              disabled={deleting}
              onFocus={(extend) => selectWorktree(wt.id, extend)}
              onHover={(on) => setHoveredWorktree(on ? wt.id : null)}
              launchTypes={host.launchTypes}
              onLaunch={(type) => launch(wt, type)}
            />
          ))}
          <div className="my-1 h-px bg-surface-5 mx-2.5" />
          <button
            onClick={() => setCreating(true)}
            disabled={deleting}
            className="mx-1 w-[calc(100%-0.5rem)] flex items-center gap-2 h-7 px-1.5 rounded-md text-[13px] text-secondary hover:text-primary hover:bg-hover transition-colors"
          >
            <Plus size={13} className="flex-shrink-0" />
            <span>Create new worktree…</span>
          </button>

          {orphans.length > 0 && (
            <div className="mt-1 pt-1 border-t border-subtle">
              <div className="flex items-center gap-1.5 px-2.5 py-0.5 text-[10px] text-muted">
                <Warning size={11} className="flex-shrink-0" />
                <span className="flex-1">
                  Couldn’t find {orphans.length} {orphans.length === 1 ? 'branch' : 'branches'}
                </span>
                <Tooltip label="Remove missing worktrees">
                  <button
                    onClick={() => void handlePrune(orphans)}
                    className="px-1.5 py-0.5 rounded-lg hover:bg-surface-4 text-secondary hover:text-primary"
                  >
                    Clean up
                  </button>
                </Tooltip>
              </div>
              {orphans.map((wt) => (
                <div
                  key={wt.id}
                  className="mx-1 flex items-center gap-2 h-[24px] px-1.5 rounded-lg text-secondary opacity-60"
                >
                  <span
                    className="w-2 h-2 rounded-full flex-shrink-0"
                    style={{ backgroundColor: worktreeColor(wt.color, theme) || 'var(--text-muted)' }}
                  />
                  <span className="flex-1 min-w-0 text-[12px] truncate">{wt.label || wt.branch}</span>
                  <button
                    onClick={() => void removeOrphan(wt.id)}
                    className="text-[11px] text-muted hover:text-danger"
                  >
                    Remove
                  </button>
                </div>
              ))}
            </div>
          )}
        </>
      )}
    </div>
  )
}

// ---------------------------------------------------------------------------
// PR chip
// ---------------------------------------------------------------------------

const PrPill: React.FC<{ pr: PrStatus; onClick: () => void }> = ({ pr, onClick }) => {
  const label = pr.isDraft ? 'draft' : pr.state.toLowerCase()
  const tone =
    pr.state === 'MERGED'
      ? 'text-git-renamed'
      : pr.state === 'CLOSED'
        ? 'text-danger'
        : 'text-success'
  return (
    <Tooltip label="Open pull request on GitHub">
      <button
        onClick={(e) => { e.stopPropagation(); onClick() }}
        className={`inline-flex items-center gap-1 text-[10px] leading-none ${tone} hover:underline`}
      >
        <GitPullRequest size={10} />
        <span className="tabular-nums">#{pr.number}</span>
        <span>{label}</span>
      </button>
    </Tooltip>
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
  <Tooltip label={title}>
    <div
      role="button"
      aria-label={title}
      aria-disabled={disabled}
      draggable={!disabled}
      onDragStart={(e) => {
        if (disabled) { e.preventDefault(); return }
        e.dataTransfer.effectAllowed = 'copy'
        e.dataTransfer.setData('application/cate-spawn', JSON.stringify({ workspaceId, panelType, cwd, worktreeId }))
      }}
      onClick={(e) => { e.stopPropagation(); if (!disabled) onClick() }}
      className="w-5 h-5 flex items-center justify-center rounded-lg text-muted hover:text-primary hover:bg-surface-5 cursor-grab active:cursor-grabbing transition-colors"
    >
      {icon}
    </div>
  </Tooltip>
)

// ---------------------------------------------------------------------------
// A single worktree row: two lines — name + actions, then status + PR + what's
// open on the canvas. Click focuses the lens; inline rename + recolor.
// ---------------------------------------------------------------------------

const WorktreeRow: React.FC<{
  workspaceId: string
  wt: JoinedWorktree
  primaryLabel: string
  focused: boolean
  status: { text: string; tone: string } | null
  pr?: PrStatus
  /** Open panels bound to the worktree, by type. */
  panels?: Partial<Record<string, number>>
  busy?: boolean
  cb: CardCallbacks
  deleteCount: number
  disabled: boolean
  onFocus: (extend: boolean) => void
  onHover: (on: boolean) => void
  launchTypes: readonly WorktreeLaunchType[]
  onLaunch: (type: string) => void
}> = ({ workspaceId, wt, primaryLabel, focused, status, pr, panels, busy, cb, launchTypes, deleteCount, disabled, onFocus, onHover, onLaunch }) => {
  const isPrimary = !!wt.isPrimary
  const label = wt.label || wt.branch || (isPrimary ? 'main' : '(detached)')
  const theme = useTheme()
  const color = worktreeColor(wt.color, theme) || 'var(--text-muted)'
  const open = launchTypes.filter(({ type }) => (panels?.[type] ?? 0) > 0)
  const [renaming, setRenaming] = useState(false)
  const [renameValue, setRenameValue] = useState(label)
  const [recoloring, setRecoloring] = useState(false)

  const commitRename = useCallback(() => {
    setRenaming(false)
    const next = renameValue.trim()
    if (!disabled && next !== label) cb.onRename(next || undefined)
  }, [renameValue, label, cb, disabled])

  const [menuOpen, setMenuOpen] = useState(false)
  const openMenu = useCallback(
    async (anchor?: MenuAnchor) => {
      setMenuOpen(true)
      await runWorktreeContextMenu({
        isPrimary,
        hasPr: !!pr || !!wt.prNumber,
        prUrl: pr?.url,
        primaryLabel,
        cb,
        beginRename: () => { setRenameValue(label); setRenaming(true) },
        beginRecolor: () => setRecoloring((v) => !v),
        deleteCount,
        anchor,
      })
      setMenuOpen(false)
    },
    [isPrimary, pr, primaryLabel, cb, label, wt.prNumber, deleteCount],
  )

  return (
    <div
      onMouseEnter={() => onHover(true)}
      onMouseLeave={() => onHover(false)}
      onClick={(e) => {
        if (busy || disabled) return
        if ((e.target as HTMLElement).closest('button, input, [role="button"]')) return
        onFocus(e.shiftKey)
      }}
      onContextMenu={(e) => { e.preventDefault(); if (!busy && !disabled) void openMenu() }}
      title={busy ? 'Discarding' : wt.path}
      aria-busy={busy || undefined}
      aria-selected={focused}
      className={`mx-1 px-1.5 py-1 rounded-md select-none transition-colors ${
        busy ? 'opacity-60 cursor-wait' : 'cursor-pointer hover:bg-hover'
      }`}
      style={focused ? { backgroundColor: `color-mix(in srgb, ${color} 16%, transparent)` } : undefined}
    >
      {/* Line 1 — name + actions */}
      <div className="flex items-center gap-1.5">
        <Tooltip label="Change color">
          <button
            onClick={(e) => { e.stopPropagation(); setRecoloring((v) => !v) }}
            aria-label="Change color"
            disabled={disabled}
            className="flex-shrink-0 w-3.5 h-3.5 flex items-center justify-center rounded-full hover:scale-110 transition-transform"
          >
            <span className="w-2 h-2 rounded-full" style={{ backgroundColor: color }} />
          </button>
        </Tooltip>

        {renaming ? (
          <input
            autoFocus
            disabled={disabled}
            value={renameValue}
            onChange={(e) => setRenameValue(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') commitRename()
              if (e.key === 'Escape') setRenaming(false)
            }}
            onBlur={commitRename}
            className="flex-1 min-w-0 text-[12px] bg-surface-5 rounded px-1 border border-focus outline-none text-primary"
          />
        ) : (
          <span
            className="flex-1 min-w-0 truncate text-[12px] text-secondary"
            onDoubleClick={(e) => { if (!disabled && !e.shiftKey) { setRenameValue(label); setRenaming(true) } }}
          >
            {label}
          </span>
        )}

        {isPrimary && !renaming && (
          <span className="flex-shrink-0 text-[10px] leading-none text-muted">base</span>
        )}
        {focused && !renaming && (
          <Check size={11} className="flex-shrink-0 text-primary" />
        )}

        {busy && (
          <Spinner size={13} className="text-muted" />
        )}

        {!renaming && !busy && (
          <div className="flex items-center gap-0.5 flex-shrink-0">
            {launchTypes.map(({ type, label: title, icon }) => (
              <SpawnButton
                key={type}
                icon={<Icon name={icon} size={12} />}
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
              className={`w-5 h-5 flex items-center justify-center rounded-lg transition-colors hover:text-primary hover:bg-surface-5 ${menuOpen ? 'text-primary bg-surface-5' : 'text-muted'}`}
            />
          </div>
        )}
      </div>

      {/* Line 2 — status · PR · what's open */}
      {!renaming && (status || pr || open.length > 0) && (
        <div className="flex items-center gap-2 mt-0.5 pl-5 text-[10px] leading-none">
          {status && <span className={status.tone}>{status.text}</span>}
          {pr && <PrPill pr={pr} onClick={() => cb.onOpenPr(pr.url)} />}
          <div className="flex-1" />
          {open.length > 0 && (
            <span className="flex items-center gap-2 text-muted" title="Open on this canvas">
              {open.map(({ type, icon }) => (
                <span key={type} className="flex items-center gap-0.5">
                  <Icon name={icon} size={10} />
                  {panels?.[type]}
                </span>
              ))}
            </span>
          )}
        </div>
      )}

      {recoloring && (
        <div className="flex items-center gap-1.5 flex-wrap mt-1 pl-5 pr-1">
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

