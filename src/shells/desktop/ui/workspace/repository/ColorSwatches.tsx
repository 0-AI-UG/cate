// The row of color swatches a worktree, a canvas area or a canvas note is
// recolored with: the palette's colors in the active theme.

import { worktreePalette } from '@workspace/repository/contract'
import { Tooltip } from '../../kernel/interaction'
import { useTheme } from './colors'

export function ColorSwatches({ value, onPick, onClear, disabled }: {
  /** The palette key in use. */
  value?: string
  onPick: (key: string) => void
  /** Offers "Default" first, which takes the color off. */
  onClear?: () => void
  disabled?: boolean
}): JSX.Element {
  const swatch = (label: string, color: string, selected: boolean, pick: () => void) => (
    <Tooltip key={label} label={label}>
      <button
        type="button"
        aria-label={label}
        aria-pressed={selected}
        disabled={disabled}
        onClick={(e) => { e.stopPropagation(); pick() }}
        className="w-3.5 h-3.5 rounded-full transition-transform hover:scale-110"
        style={{ backgroundColor: color, outline: selected ? '2px solid var(--text-primary)' : 'none', outlineOffset: 1 }}
      />
    </Tooltip>
  )
  return (
    <div role="group" aria-label="Color" className="flex items-center gap-1.5 flex-wrap">
      {onClear && swatch('Default', 'var(--surface-5)', !value, onClear)}
      {worktreePalette(useTheme()).map(({ key, color }) => swatch(key, color, key === value, () => onPick(key)))}
    </div>
  )
}
