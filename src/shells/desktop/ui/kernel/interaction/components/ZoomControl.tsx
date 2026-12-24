// The zoom of a page or a document: out, the current zoom (a press resets it),
// in. The canvas has its own, drawn with its toolbar's buttons.

import { Minus, Plus } from 'lucide-react'
import { IconButton } from './Button'
import { Tooltip } from './Tooltip'

export function ZoomControl({ percent, min, max, onZoomOut, onZoomIn, onReset, resetLabel = 'Reset zoom', size = 24 }: {
  percent: number
  /** At these percents the button that goes further is disabled. */
  min: number
  max: number
  onZoomOut(): void
  onZoomIn(): void
  onReset(): void
  resetLabel?: string
  size?: number
}): JSX.Element {
  const icon = size < 24 ? 12 : 13
  return (
    <div role="group" aria-label="Zoom" className="inline-flex shrink-0 items-center gap-0.5">
      <IconButton label="Zoom out" size={size} disabled={percent <= min} onClick={onZoomOut}><Minus size={icon} /></IconButton>
      <Tooltip label={resetLabel}>
        <button type="button" aria-label={resetLabel} onClick={onReset} style={{ height: size }}
          className="min-w-11 rounded-md px-1 text-center text-xs tabular-nums text-secondary transition-colors hover:bg-hover hover:text-primary">
          {Math.round(percent)}%
        </button>
      </Tooltip>
      <IconButton label="Zoom in" size={size} disabled={percent >= max} onClick={onZoomIn}><Plus size={icon} /></IconButton>
    </div>
  )
}
