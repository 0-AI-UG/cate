// The worktree color picker: a row of swatches inside a worktree's menu. Color
// stands for a worktree, so nothing else is colored by hand.

import type { MenuAnchor } from '@kernel/interaction/contract'
import { worktreePalette } from '@workspace/repository/contract'
import { showMenu, Tooltip, type MenuEntry } from '../../kernel/interaction'
import { useTheme } from './colors'

function ColorSwatches({ value, onPick }: { value?: string; onPick: (key: string) => void }): JSX.Element {
  const theme = useTheme()
  return (
    <div role="group" aria-label="Color" className="flex items-center gap-2 px-2 py-1.5">
      {worktreePalette(theme).map(({ key, color }) => (
        <Tooltip key={key} label={key}>
          <button
            type="button"
            aria-label={key}
            aria-pressed={key === value}
            onClick={() => onPick(key)}
            className="h-3.5 w-3.5 rounded-full transition-transform hover:scale-110"
            style={{ backgroundColor: color, outline: key === value ? '2px solid var(--text-primary)' : 'none', outlineOffset: 1 }}
          />
        </Tooltip>
      ))}
    </div>
  )
}

export interface ColorMenuOptions {
  label?: string
  /** The "⋯" it opens under; at the pointer without one. */
  anchor?: MenuAnchor
  /** The palette key in use. */
  color: string | undefined
  onColor: (key: string) => void
}

/** Shows the rows `entries` builds around the swatches. Resolves with the
 *  picked row's id; picking a color closes the menu and resolves null. */
export function showColorMenu(entries: (swatches: MenuEntry) => MenuEntry[], { label, anchor, color, onColor }: ColorMenuOptions): Promise<string | null> {
  const menu = new AbortController()
  const pick = (key: string) => { menu.abort(); onColor(key) }
  return showMenu(entries({ type: 'custom', key: 'color', node: <ColorSwatches value={color} onPick={pick} /> }), { label, anchor, signal: menu.signal })
}
