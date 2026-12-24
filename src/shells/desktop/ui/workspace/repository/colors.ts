// The active theme and worktree colors for React views; the mapping itself is
// the repository contract's (`worktreeColor`).

import { useSyncExternalStore } from 'react'
import { getActiveTheme, subscribeTheme } from '../../kernel/interaction'
import type { Theme } from '@kernel/interaction/contract'
import { worktreeColor } from '@workspace/repository/contract'

const subscribe = (cb: () => void) => subscribeTheme(() => cb())

/** The active theme; re-renders when it changes. */
export function useTheme(): Theme {
  return useSyncExternalStore(subscribe, getActiveTheme)
}

/** The color of what has none picked, as the picker shows it. */
export const DEFAULT_COLOR = 'var(--surface-5)'

export function useWorktreeColor(key: string | undefined): string | undefined {
  return worktreeColor(key, useTheme())
}
