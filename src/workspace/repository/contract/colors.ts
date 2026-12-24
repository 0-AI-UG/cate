// Worktree colors are theme palette keys (`green`, `brightCyan`): the runtime
// gives a worktree its key, each client maps it to its active theme's color.

import { TERMINAL_ANSI_KEYS, type Theme } from '@kernel/interaction/contract'
import type { PanelRecord, WorktreeMeta } from '@workspace/document/contract'
import { panelCheckout, type PanelCheckoutHooks } from './worktrees'

const ANSI_KEYS: ReadonlySet<string> = new Set(TERMINAL_ANSI_KEYS)

/** The theme color of a palette key; a hex color passes through, anything
 *  else is undefined. */
export function worktreeColor(key: string | undefined, theme: Theme): string | undefined {
  if (!key) return undefined
  if (ANSI_KEYS.has(key)) return theme.terminal[key as (typeof TERMINAL_ANSI_KEYS)[number]]
  return /^#[0-9a-f]{3,8}$/i.test(key) ? key : undefined
}

/** The keys a person picks from, and the first ones worktrees get: ordered so
 *  that the first few differ as much as the built-in themes allow. Green
 *  first, for the main checkout; red late, as it reads as an error. */
export const WORKTREE_HUES = ['green', 'magenta', 'blue', 'yellow', 'red', 'cyan'] as const

/** The recolor choices of every client: each hue with its color, dropping
 *  those the theme renders the same as an earlier one. */
export function worktreePalette(theme: Theme): Array<{ key: string; color: string }> {
  const seen = new Set<string>()
  return WORKTREE_HUES.flatMap((key) => {
    const color = theme.terminal[key]
    if (seen.has(color.toLowerCase())) return []
    seen.add(color.toLowerCase())
    return [{ key, color }]
  })
}

export interface PanelTintInput {
  record: PanelRecord | undefined
  /** The workspace's `parallelWorktrees`: empty with fewer than two. */
  parallel: readonly WorktreeMeta[]
  root: string
  hooks: PanelCheckoutHooks
  theme: Theme
  /** The client setting `worktreeTint`. */
  enabled: boolean
  /** A checkout shown in its place for now (a picker's preview). */
  preview?: string | null
}

/** A panel's worktree tint, as every client washes it: the theme color of
 *  its checkout (`panelCheckout`, the primary included) while the workspace
 *  has parallel worktrees and the setting is on; undefined otherwise. */
export function panelWorktreeTint({ record, parallel, root, hooks, theme, enabled, preview }: PanelTintInput): string | undefined {
  if (!enabled) return undefined
  const worktree = (preview ? parallel.find((w) => w.id === preview) : undefined) ?? panelCheckout(record, parallel, root, hooks)
  return worktreeColor(worktree?.color, theme)
}
