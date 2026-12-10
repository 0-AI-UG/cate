import { expect, it } from 'vitest'
import { BUILT_IN_THEMES } from '@kernel/interaction/contract'
import type { PanelRecord, WorktreeMeta } from '@workspace/document/contract'
import { panelWorktreeTint, worktreeColor, worktreePalette } from './colors'

it('maps palette keys through the theme', () => {
  const theme = BUILT_IN_THEMES[0]
  expect(worktreeColor('green', theme)).toBe(theme.terminal.green)
  expect(worktreeColor('#123456', theme)).toBe('#123456')
  expect(worktreeColor('nope', theme)).toBeUndefined()
  expect(worktreeColor(undefined, theme)).toBeUndefined()
  const palette = worktreePalette(theme)
  expect(palette.length).toBeGreaterThan(3)
  expect(new Set(palette.map((p) => p.color.toLowerCase())).size).toBe(palette.length)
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
