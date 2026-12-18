// The canvas toolbar's parallel worktrees menu, the home of worktree tooling.
// Per worktree: focus its canvas lens (click the row), see where its work
// stands (local work, distance from the base, the PR and its checks), agents
// at work and open panels, take its one next step (publish, push, create PR),
// open a terminal or chat bound to it (click = here, drag = drop anywhere on
// the canvas), recolor and rename inline, and reach the rest through a row
// menu that follows its state. Plus starting a new worktree (new branch,
// existing branch or PR), cleaning up merged and missing ones, and git init
// when the folder is not a repository. The heavy subscriptions live in the popover body, mounted
// only while the menu is open.

import React, { useCallback, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { Plus, Check, X, GitPullRequest, RefreshCw } from 'lucide-react'
import { TriangleAlert as Warning } from 'lucide-react'
import { Split as ArrowsSplit } from 'lucide-react'
import { useRuntime } from '../../kernel/rpc'
import { clientUi, errorMessage } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { FloatingLayer, Icon, MoreButton, Spinner, Tooltip, anchorScale, useDismissableLayer } from '../../kernel/interaction'
import { isLiveWorktree, worktreeColor, worktreePalette, type JoinedWorktree } from '@workspace/repository/contract'
import { nextWorktreeStep, worktreeState, type WorktreeLaunchType, type WorktreeStep } from '@workspace/repository/client'
import { agentPhase, type AgentPanelStates } from '@services/agents/contract'
import { useAgentPanels } from '../../services/agents/useAgentPanels'
import { AttachedFlyout, isTextEntry, useHoverIntent } from '../../kernel/interaction'
import { useRepositoryUi } from './context'
import { CreateWorktreeForm } from './CreateWorktreeForm'
import { useGitStatus } from './gitStatus'
import { useWorktrees } from './worktrees'
import { useParallelWork, runWorktreeContextMenu, type CardCallbacks, type WorktreeMenuContext } from './parallelWork'
import { fetchedLabel, useWorktreeStatuses, worktreeFacts, type WorktreeFact } from './worktreeStatuses'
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
  const agents = useAgentPanels(workspaceId, useCallback((states: AgentPanelStates) => {
    const out: Record<string, { working: number; waiting: number }> = {}
    for (const p of panels) {
      if (!p.worktreeId) continue
      const phase = agentPhase(states[p.id])
      if (phase !== 'running' && phase !== 'attention' && phase !== 'blocked') continue
      const entry = out[p.worktreeId] ??= { working: 0, waiting: 0 }
      if (phase === 'running') entry.working++
      else entry.waiting++
    }
    return out
  }, [panels]), sameAgentCounts)

  const { statusByPath, prByPath, fetchedAt, fetching, fetchFailed, refresh } = useWorktreeStatuses(workspaceId, rootPath, live)
  const onChanged = useCallback(() => refresh(), [refresh])
  const { createWorktree, openBranch, checkoutPr, launchInWorktree, handlePrune, removeOrphan, makeCallbacks, handleDeleteSelected } = useParallelWork(
    { setError, onChanged, setBusy: setBusyId },
  )
  const baseRef = useMemo(() => Object.values(statusByPath).find((s) => s.base)?.base?.ref ?? null, [statusByPath])
  const states = useMemo(() => Object.fromEntries(live.map((wt) => [wt.id, worktreeState(wt, statusByPath[wt.path], prByPath[wt.path])])), [live, statusByPath, prByPath])
  const merged = live.filter((wt) => !wt.isPrimary && states[wt.id].stage === 'pr-merged')
  const shown = showMerged ? live : live.filter((wt) => !merged.includes(wt))
  const now = useNow(60_000)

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
        ? 'fixed z-[1000] w-[272px] overflow-y-auto overscroll-contain rounded-lg border border-white/[0.08] bg-surface-1 shadow-[0_12px_32px_-12px_rgb(0_0_0/0.8)] py-1 text-xs'
        : 'cate-rise w-full overflow-y-auto overscroll-contain py-2 text-xs'}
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
        <div className="mx-2.5 mb-1 flex items-start gap-1.5 text-[11px] text-danger">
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
        <div className="cate-fade-in">
          <CreateWorktreeForm
            defaultBaseBranch={baseRef ?? primaryBranch}
            workspaceId={workspaceId}
            rootPath={rootPath}
            worktrees={live}
            onSubmit={async (name, base) => { await createWorktree(name, base); setCreating(false) }}
            onOpenBranch={async (branch) => { await openBranch(branch); setCreating(false) }}
            onCheckoutPr={async (pr) => { await checkoutPr(pr); setCreating(false) }}
            onCancel={() => setCreating(false)}
          />
        </div>
      ) : (
        <>
          <div className="flex items-center gap-1.5 pl-2.5 pr-1.5 pt-0.5 pb-1 select-none">
            <span className="flex-1 text-[11px] font-medium text-muted">Parallel work</span>
            <span className="text-[10px] text-muted">{fetchFailed ? 'couldn’t fetch' : fetching ? 'fetching…' : fetchedLabel(fetchedAt, now)}</span>
            <Tooltip label="Fetch and refresh">
              <button
                onClick={() => refresh({ fetch: true })}
                disabled={fetching}
                aria-label="Fetch and refresh"
                className="w-5 h-5 flex items-center justify-center rounded-md text-muted hover:text-primary hover:bg-hover disabled:opacity-40 transition-colors"
              >
                {fetching ? <Spinner size={11} /> : <RefreshCw size={11} />}
              </button>
            </Tooltip>
          </div>
          {shown.map((wt) => {
            const state = states[wt.id]
            const status = statusByPath[wt.path]
            const cb = makeCallbacks(wt, baseRef)
            return (
              <WorktreeRow
                workspaceId={workspaceId}
                key={wt.id}
                wt={wt}
                focused={selected.has(wt.id)}
                facts={worktreeFacts(status, state)}
                step={nextWorktreeStep(state, prByPath[wt.path] !== undefined)}
                toPush={state.toPush}
                menu={{
                  isPrimary: !!wt.isPrimary,
                  state,
                  baseRef,
                  upstream: status?.upstream ?? null,
                  deleteCount: selected.has(wt.id) ? selectedWorktrees.length : 0,
                  canCopy: !!clientUi().writeClipboard,
                }}
                agents={agents[wt.id]}
                panels={panelCounts[wt.id]}
                busy={busyId === wt.id}
                cb={{ ...cb, ...(selected.has(wt.id) && selectedWorktrees.length > 0 ? { onDelete: () => void deleteWorktrees(selectedWorktrees) } : {}) }}
                disabled={deleting}
                onFocus={(extend) => selectWorktree(wt.id, extend)}
                onHover={(on) => setHoveredWorktree(on ? wt.id : null)}
                launchTypes={host.launchTypes}
                onLaunch={(type) => launch(wt, type)}
              />
            )
          })}
          {merged.length > 0 && (
            <div className="mx-1 mt-1 flex items-center gap-1.5 h-7 pl-1.5 pr-1 rounded-md bg-hover">
              <Check size={11} className="flex-shrink-0 text-success" />
              <button
                onClick={() => setShowMerged((v) => !v)}
                aria-expanded={showMerged}
                className="flex-1 min-w-0 truncate text-left text-[11px] text-secondary hover:text-primary"
              >
                {merged.length} merged ({merged.map((wt) => `#${states[wt.id].pr?.number}`).join(', ')})
              </button>
              <button
                onClick={() => void deleteWorktrees(merged)}
                disabled={deleting}
                className="h-5 px-1.5 rounded-md bg-surface-4 hover:bg-surface-5 text-[11px] text-secondary hover:text-primary disabled:opacity-40 transition-colors"
              >
                Clean up
              </button>
            </div>
          )}
          <div className="my-1 h-px bg-surface-5 mx-2.5" />
          <button
            onClick={() => setCreating(true)}
            disabled={deleting}
            className="mx-1 w-[calc(100%-0.5rem)] flex items-center gap-2 h-7 px-1.5 rounded-md text-[13px] text-secondary hover:text-primary hover:bg-hover transition-colors"
          >
            <Plus size={13} className="flex-shrink-0" />
            <span>New worktree…</span>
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

const sameAgentCounts = (a: Record<string, { working: number; waiting: number }>, b: Record<string, { working: number; waiting: number }>) =>
  JSON.stringify(a) === JSON.stringify(b)

/** The time, ticking every `ms` while mounted. */
function useNow(ms: number): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), ms)
    return () => clearInterval(timer)
  }, [ms])
  return now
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

const STEP_LABEL: Record<WorktreeStep, (toPush: number) => string> = {
  publish: () => 'Publish',
  push: (n) => `Push ${n}`,
  createPr: () => 'Create PR',
}

// ---------------------------------------------------------------------------
// A single worktree row: two lines. Name and actions; then where its work
// stands (local work, distance from the base, the PR), agents at work in it,
// what's open on the canvas and its one next step. Click focuses the lens; inline
// rename + recolor.
// ---------------------------------------------------------------------------

const WorktreeRow: React.FC<{
  workspaceId: string
  wt: JoinedWorktree
  focused: boolean
  facts: WorktreeFact[]
  step: WorktreeStep | null
  toPush: number
  menu: WorktreeMenuContext
  agents?: { working: number; waiting: number }
  /** Open panels bound to the worktree, by type. */
  panels?: Partial<Record<string, number>>
  busy?: boolean
  cb: CardCallbacks
  disabled: boolean
  onFocus: (extend: boolean) => void
  onHover: (on: boolean) => void
  launchTypes: readonly WorktreeLaunchType[]
  onLaunch: (type: string) => void
}> = ({ workspaceId, wt, focused, facts, step, toPush, menu, agents, panels, busy, cb, launchTypes, disabled, onFocus, onHover, onLaunch }) => {
  const isPrimary = !!wt.isPrimary
  const label = wt.label || wt.branch || (isPrimary ? 'main' : '(detached)')
  const theme = useTheme()
  const color = worktreeColor(wt.color, theme) || 'var(--text-muted)'
  const open = launchTypes.filter(({ type }) => (panels?.[type] ?? 0) > 0)
  const [renaming, setRenaming] = useState(false)
  const [renameValue, setRenameValue] = useState(label)
  const [recoloring, setRecoloring] = useState(false)
  const pr = menu.state.pr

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
        ctx: menu,
        cb,
        beginRename: () => { setRenameValue(label); setRenaming(true) },
        beginRecolor: () => setRecoloring((v) => !v),
        anchor,
      })
      setMenuOpen(false)
    },
    [menu, cb, label],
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
      title={busy ? 'Working…' : wt.path}
      aria-busy={busy || undefined}
      aria-selected={focused}
      className={`group mx-1 px-1.5 py-1 rounded-md select-none transition-colors ${
        busy ? 'opacity-60 cursor-wait' : 'cursor-pointer hover:bg-hover'
      }`}
      style={focused ? { backgroundColor: `color-mix(in srgb, ${color} 16%, transparent)` } : undefined}
    >
      {/* Line 1: name, next step, actions */}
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

      {/* Line 2: where the work stands, agents, what's open */}
      {!renaming && (facts.length > 0 || agents || open.length > 0 || step) && (
        <div className="flex items-center gap-x-2 gap-y-1 flex-wrap mt-1 pl-5 text-[10px] leading-none">
          {facts.map((fact) => {
            if (pr && fact.kind === 'pr') {
              return (
                <Tooltip key={fact.text} label="Open pull request on GitHub">
                  <button onClick={(e) => { e.stopPropagation(); cb.onOpenPr(pr.url) }} className={`inline-flex items-center gap-1 ${fact.tone} hover:underline`}>
                    <GitPullRequest size={10} />{fact.text}
                  </button>
                </Tooltip>
              )
            }
            if (fact.kind === 'pr-unknown') {
              return (
                <Tooltip key={fact.text} label="GitHub couldn’t be asked. Check again">
                  <button onClick={(e) => { e.stopPropagation(); cb.onRefresh() }} className={`${fact.tone} hover:underline`}>{fact.text}</button>
                </Tooltip>
              )
            }
            return <span key={fact.text} className={fact.tone}>{fact.text}</span>
          })}
          {agents && agents.working > 0 && <span className="text-accent">{agents.working} working</span>}
          {agents && agents.waiting > 0 && <span className="text-warning">{agents.waiting} waiting</span>}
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
          {!busy && step && (
            <button
              onClick={(e) => { e.stopPropagation(); if (step === 'createPr') cb.onCreatePR(); else cb.onPublish() }}
              disabled={disabled}
              className="flex-shrink-0 -my-1 h-5 px-1.5 rounded-md bg-surface-4 hover:bg-surface-5 text-[10px] text-secondary hover:text-primary disabled:opacity-40 transition-colors"
            >
              {STEP_LABEL[step](toPush)}
            </button>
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
