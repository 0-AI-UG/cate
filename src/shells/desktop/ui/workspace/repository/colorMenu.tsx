// The one color picker: a worktree, an area, a note and a skill are all
// recolored with the same row of swatches, inside their menu or an item's bar.

import type { MenuAnchor } from '@kernel/interaction/contract'
import { worktreeColor } from '@workspace/repository/contract'
import { showMenu, Tooltip, type MenuEntry } from '../../kernel/interaction'
import { DEFAULT_COLOR, useTheme } from './colors'

/** The colors on offer, one a hue, so the row fits a menu's width. New
 *  worktrees may get others (`pickWorktreeColor`). */
const CHOICES = ['red', 'yellow', 'green', 'cyan', 'blue', 'magenta'] as const

export function ColorSwatches({ value, onPick, clearable }: { value?: string; onPick: (key: string | null) => void; clearable: boolean }): JSX.Element {
  const theme = useTheme()
  const swatch = (key: string | null, label: string, color: string | undefined) => {
    const selected = key === (value ?? null)
    return (
      <Tooltip key={label} label={label}>
        <button
          type="button"
          aria-label={label}
          aria-pressed={selected}
          onClick={() => onPick(key)}
          className="h-3.5 w-3.5 rounded-full transition-transform hover:scale-110"
          style={{ backgroundColor: color, outline: selected ? '2px solid var(--text-primary)' : 'none', outlineOffset: 1 }}
        />
      </Tooltip>
    )
  }
  return (
    <div role="group" aria-label="Color" className="flex items-center gap-2 px-2 py-1.5">
      {clearable && swatch(null, 'Default', DEFAULT_COLOR)}
      {CHOICES.map((key) => swatch(key, key, worktreeColor(key, theme)))}
    </div>
  )
}

export interface ColorMenuOptions {
  label?: string
  /** The "⋯" it opens under; at the pointer without one. */
  anchor?: MenuAnchor
  /** The palette key in use. */
  color: string | undefined
  /** Null takes the color off; only offered with `clearable`. */
  onColor: (key: string | null) => void
  clearable?: boolean
}

/** Shows the rows `entries` builds around the swatches. Resolves with the
 *  picked row's id; picking a color closes the menu and resolves null. */
export function showColorMenu(entries: (swatches: MenuEntry) => MenuEntry[], { label, anchor, color, onColor, clearable = false }: ColorMenuOptions): Promise<string | null> {
  const menu = new AbortController()
  const pick = (key: string | null) => { menu.abort(); onColor(key) }
  return showMenu(entries({ type: 'custom', key: 'color', node: <ColorSwatches value={color} onPick={pick} clearable={clearable} /> }), { label, anchor, signal: menu.signal })
}
