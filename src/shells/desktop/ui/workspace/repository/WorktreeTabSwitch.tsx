// The worktree switch on the tab of a panel that moves between checkouts
// (`switchesWorktree`): a fork glyph and the worktree's name (truncated) in
// its colour. Hover
// highlights the worktree on the canvas; click opens a menu to focus it or
// move the panel to another checkout. Hidden with fewer than two worktrees.

import { useEffect, useState } from 'react'
import { GitFork } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { panelCheckoutHooks } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import { panelCheckout } from '@workspace/repository/contract'
import { useTheme, worktreeColor } from './colors'
import { useRepositoryUi } from './context'
import { useWorktrees, worktreeLabel } from './worktrees'

const FOCUS = '__focus'

export function WorktreeTabSwitch({ panel, compact = false }: { panel: PanelRecord; compact?: boolean }) {
  const host = useRepositoryUi()
  const worktrees = useWorktrees()
  const theme = useTheme()
  const [menuOpen, setMenuOpen] = useState(false)
  const { setHoveredWorktree, focusWorktree, focusedWorktreeId, switchPanelWorktree, previewPanelWorktree } = host

  // Clear the hover highlight if this switch unmounts while hovered.
  useEffect(() => () => setHoveredWorktree(null), [setHoveredWorktree])

  const live = worktrees.filter((w) => !w.isOrphan && (w.status === 'ready' || (w.isPrimary && !w.status)))
  if (!panelCheckoutHooks.bound?.(panel.type) || live.length < 2) return null
  const current = panelCheckout(panel, live, host.root, panelCheckoutHooks)
  if (!current) return null

  const focused = focusedWorktreeId === current.id
  const color = worktreeColor(current.color, theme) || 'var(--text-muted)'
  const label = worktreeLabel(current)

  const openMenu = async () => {
    const ui = clientUi()
    if (menuOpen || !ui.showContextMenu) return
    setMenuOpen(true)
    try {
      const choice = await ui.showContextMenu([
        { id: FOCUS, label: focused ? 'Clear focus' : `Focus “${label}” on canvas` },
        { type: 'separator' },
        ...live.map((worktree) => ({ id: worktree.id, label: worktreeLabel(worktree) + (worktree.id === current.id ? '  ✓' : '') })),
      ], { onHighlight: (id) => previewPanelWorktree(panel.id, id && live.some((worktree) => worktree.id === id) ? id : null) })
      if (choice === FOCUS) focusWorktree(focused ? null : current.id)
      else if (choice && choice !== current.id && live.some((worktree) => worktree.id === choice)) await switchPanelWorktree(panel.id, choice)
    } finally {
      previewPanelWorktree(panel.id, null)
      setMenuOpen(false)
    }
  }

  return (
    <button
      type="button"
      aria-label="Worktree"
      data-tab-bar-state
      aria-haspopup="menu"
      aria-expanded={menuOpen}
      data-value={current.id}
      title={`Worktree: ${label}`}
      className={`flex min-w-0 shrink items-center gap-1 rounded-md px-1 transition-colors hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus ${compact ? 'h-4 max-w-[96px] text-[10px]' : 'h-[18px] max-w-[120px] text-[11px]'} ${menuOpen ? 'bg-hover' : ''}`}
      style={{ color, filter: focused ? `drop-shadow(0 0 3px ${color})` : undefined }}
      onClick={(event) => { event.stopPropagation(); void openMenu() }}
      onMouseDown={(event) => event.stopPropagation()}
      onMouseEnter={() => setHoveredWorktree(current.id)}
      onMouseLeave={() => setHoveredWorktree(null)}
    >
      <GitFork size={compact ? 10 : 11} className="shrink-0" />
      <span className="min-w-0 truncate">{label}</span>
    </button>
  )
}
