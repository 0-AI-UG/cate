// The button that shows which checkout something is in and moves it to
// another: a fork glyph and the worktree's name (truncated) in its colour.
// Hover highlights the worktree on the canvas; click opens a menu to focus it
// or pick another checkout. A panel's tab (`WorktreeTabSwitch`) and a canvas
// area's header draw it.

import { useEffect, useState } from 'react'
import { GitFork } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { menuAnchorOf, Tooltip } from '../../kernel/interaction'
import { worktreeColor, worktreeLabel, type JoinedWorktree } from '@workspace/repository/contract'
import { useTheme } from './colors'
import { useRepositoryUi } from './context'

const FOCUS = '__focus'
const NONE = '__none'

export function WorktreeSwitch({ worktrees, current, compact = false, onPick, onClear, onPreview }: {
  /** The checkouts to choose from. */
  worktrees: readonly JoinedWorktree[]
  current: JoinedWorktree | undefined
  compact?: boolean
  onPick: (worktreeId: string) => void | Promise<void>
  /** Offers "No worktree", for what can be in none. */
  onClear?: () => void
  /** The checkout under the menu's highlight, null when it leaves. */
  onPreview?: (worktreeId: string | null) => void
}) {
  const { setHoveredWorktree, focusWorktree, focusedWorktreeId } = useRepositoryUi()
  const theme = useTheme()
  const [menuOpen, setMenuOpen] = useState(false)

  // Clear the hover highlight if this switch unmounts while hovered.
  useEffect(() => () => setHoveredWorktree(null), [setHoveredWorktree])

  const focused = !!current && focusedWorktreeId === current.id
  const color = worktreeColor(current?.color, theme) || 'var(--text-muted)'
  const label = current && worktreeLabel(current)
  const known = (id: string | null) => !!id && worktrees.some((worktree) => worktree.id === id)

  // The current checkout is checked and cannot be picked again.
  const row = (id: string, text: string, isCurrent: boolean) => isCurrent
    ? { id, label: text, type: 'checkbox' as const, checked: true, enabled: false }
    : { id, label: text }
  const openMenu = async (anchor: MenuAnchor) => {
    setMenuOpen(true)
    try {
      const choice = await clientUi().showContextMenu([
        ...(current ? [
          { id: FOCUS, label: focused ? 'Clear focus' : `Focus “${label}” on canvas` },
          { type: 'separator' as const },
        ] : []),
        ...(onClear ? [row(NONE, 'No worktree', !current)] : []),
        ...worktrees.map((worktree) => row(worktree.id, worktreeLabel(worktree), worktree.id === current?.id)),
      ], { anchor, onHighlight: (id) => onPreview?.(known(id) ? id : null) })
      if (choice === FOCUS && current) focusWorktree(focused ? null : current.id)
      else if (choice === NONE) onClear?.()
      else if (choice && known(choice)) await onPick(choice)
    } finally {
      onPreview?.(null)
      setMenuOpen(false)
    }
  }

  return (
    <Tooltip label={label ? `Worktree: ${label}` : 'Choose a worktree'} suppressed={menuOpen}>
    <button
      type="button"
      aria-label="Worktree"
      data-tab-bar-state
      aria-haspopup="menu"
      aria-expanded={menuOpen}
      data-value={current?.id}
      className={`flex min-w-0 shrink items-center gap-1 rounded-md px-1 transition-colors hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus ${compact ? 'h-4 max-w-[96px] text-[10px]' : 'h-[18px] max-w-[120px] text-[11px]'} ${menuOpen ? 'bg-hover' : ''}`}
      style={{ color, filter: focused ? `drop-shadow(0 0 3px ${color})` : undefined }}
      onClick={(event) => { event.stopPropagation(); void openMenu(menuAnchorOf(event.currentTarget)) }}
      onMouseDown={(event) => event.stopPropagation()}
      onMouseEnter={() => setHoveredWorktree(current?.id ?? null)}
      onMouseLeave={() => setHoveredWorktree(null)}
    >
      <GitFork size={compact ? 10 : 11} className="shrink-0" />
      {label && <span className="min-w-0 truncate">{label}</span>}
    </button>
    </Tooltip>
  )
}
