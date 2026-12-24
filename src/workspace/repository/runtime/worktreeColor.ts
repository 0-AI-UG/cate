// The color a new worktree gets. Only the runtime gives one, so every client
// shows the same.

import { WORKTREE_HUES } from '../contract'

/** The bright shades come last: several themes render them as their hue. */
const KEYS = [...WORKTREE_HUES, 'brightGreen', 'brightMagenta', 'brightBlue', 'brightYellow', 'brightRed', 'brightCyan'] as const

/** The first of the least used palette keys. */
export function nextWorktreeColor(existing: readonly { color: string }[]): string {
  const uses = (key: string) => existing.filter((worktree) => worktree.color === key).length
  return KEYS.reduce((best, key) => (uses(key) < uses(best) ? key : best), KEYS[0] as string)
}
