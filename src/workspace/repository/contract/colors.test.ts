import { expect, it } from 'vitest'
import { BUILT_IN_THEMES } from '@kernel/interaction/contract'
import type { PanelRecord, WorktreeMeta } from '@workspace/document/contract'
import { WORKTREE_HUES, panelWorktreeTint, worktreeColor, worktreePalette } from './colors'

it('maps palette keys through the theme', () => {
  const theme = BUILT_IN_THEMES[0]
  expect(worktreeColor('green', theme)).toBe(theme.terminal.green)
  expect(worktreeColor('#123456', theme)).toBe('#123456')
  expect(worktreeColor('nope', theme)).toBeUndefined()
  expect(worktreeColor(undefined, theme)).toBeUndefined()
})

it('offers every hue once, dropping one the theme draws like another', () => {
  const theme = BUILT_IN_THEMES[0]
  expect(worktreePalette(theme)).toEqual(WORKTREE_HUES.map((key) => ({ key, color: theme.terminal[key] })))
  const same = { ...theme, terminal: { ...theme.terminal, blue: theme.terminal.green.toUpperCase() } }
  expect(worktreePalette(same).map(({ key }) => key)).toEqual(WORKTREE_HUES.filter((key) => key !== 'blue'))
})

/** Perceived difference of two `#rrggbb` colors (OKLab distance x 100): 0 the
 *  same, under 5 hard to tell apart in small text. */
function difference(a: string, b: string): number {
  const lab = (hex: string) => {
    const [r, g, bl] = [1, 3, 5].map((at) => {
      const c = parseInt(hex.slice(at, at + 2), 16) / 255
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
    })
    const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * bl)
    const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * bl)
    const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * bl)
    return [
      0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
      1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
      0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ]
  }
  const [x, y] = [lab(a), lab(b)]
  return 100 * Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2])
}

it.each(BUILT_IN_THEMES)('tells the hues apart in $name, the first two clearly', (theme) => {
  const closest = (keys: readonly (typeof WORKTREE_HUES)[number][]) =>
    Math.min(...keys.flatMap((a, i) => keys.slice(i + 1).map((b) => difference(theme.terminal[a], theme.terminal[b]))))
  expect(closest(WORKTREE_HUES)).toBeGreaterThan(7)
  expect(closest(WORKTREE_HUES.slice(0, 2))).toBeGreaterThan(12)
})

it('tints a panel by its checkout, the primary included, only with parallel worktrees and the setting on', () => {
  const theme = BUILT_IN_THEMES[0]
  const main = { id: '/r', path: '/r', color: 'green', status: 'ready', isPrimary: true } as WorktreeMeta
  const side = { id: 'w', path: '/r/.cate/worktrees/w', color: 'blue', status: 'ready' } as WorktreeMeta
  const record = { id: 'p', type: 'terminal' } as PanelRecord
  const base = { record, root: '/r', hooks: { bound: () => true }, theme, enabled: true }
  expect(panelWorktreeTint({ ...base, parallel: [main, side] })).toBe(theme.terminal.green)
  expect(panelWorktreeTint({ ...base, parallel: [main, side], preview: 'w' })).toBe(theme.terminal.blue)
  expect(panelWorktreeTint({ ...base, parallel: [] })).toBeUndefined()
  expect(panelWorktreeTint({ ...base, parallel: [main, side], enabled: false })).toBeUndefined()
})
