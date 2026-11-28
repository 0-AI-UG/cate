// Worktree colors are theme palette keys (`green`, `brightCyan`); each client
// maps a key to its active theme's terminal color.

import { useSyncExternalStore } from 'react'
import { getActiveTheme, subscribeTheme } from '../../kernel/interaction'
import { TERMINAL_ANSI_KEYS, type Theme } from '@kernel/interaction/contract'
import { WORKTREE_COLORS } from '@workspace/repository/contract'

const ANSI_KEYS: ReadonlySet<string> = new Set(TERMINAL_ANSI_KEYS)

/** The theme color of a palette key; a value that is already a CSS
 *  color passes through, anything else is undefined. */
export function worktreeColor(key: string | undefined, theme: Theme = getActiveTheme()): string | undefined {
  if (!key) return undefined
  if (ANSI_KEYS.has(key)) return theme.terminal[key as (typeof TERMINAL_ANSI_KEYS)[number]]
  return key.startsWith('#') || globalThis.CSS?.supports?.('color', key) ? key : undefined
}

/** The recolor choices: each palette key with its color, dropping keys the
 *  theme renders the same as an earlier one. */
export function worktreePalette(theme: Theme = getActiveTheme()): Array<{ key: string; color: string }> {
  const seen = new Set<string>()
  const out: Array<{ key: string; color: string }> = []
  for (const key of WORKTREE_COLORS) {
    const color = worktreeColor(key, theme)
    if (!color || seen.has(color.toLowerCase())) continue
    seen.add(color.toLowerCase())
    out.push({ key, color })
  }
  return out
}

const subscribe = (cb: () => void) => subscribeTheme(() => cb())

/** The active theme; re-renders when it changes. */
export function useTheme(): Theme {
  return useSyncExternalStore(subscribe, getActiveTheme)
}

export function useWorktreeColor(key: string | undefined): string | undefined {
  return worktreeColor(key, useTheme())
}
