// The "⋯" of a row, card or toolbar: the one three-dots icon, and the button
// that opens its object's menu under itself. A "⋯" shows the same menu as a
// right click on its object: the caller builds the items once and opens them
// at the pointer for a right click and at `anchor` (from `onOpen`) for this
// button. A menu that belongs to the button alone is a `MenuButton` with
// `MoreIcon` inside.

import { Ellipsis } from 'lucide-react'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { Tooltip } from './Tooltip'

export function MoreIcon({ size = 14 }: { size?: number }): JSX.Element {
  return <Ellipsis size={size} aria-hidden />
}

/** The box of an element, as a menu anchor. */
export function menuAnchorOf(element: Element): MenuAnchor {
  const { left, top, right, bottom } = element.getBoundingClientRect()
  return { left, top, right, bottom }
}

export function MoreButton({ label, onOpen, open = false, disabled, size, className }: {
  /** Names the button and its tooltip ("Workspace actions"). */
  label: string
  /** Opens the menu under `anchor` (`showContextMenu(items, { anchor })`). */
  onOpen(anchor: MenuAnchor): void
  /** The menu is showing: the button stays drawn as pressed. */
  open?: boolean
  disabled?: boolean
  size?: number
  className: string
}): JSX.Element {
  return (
    <Tooltip label={label} suppressed={open}>
      <button
        type="button"
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        data-popup-open={open ? '' : undefined}
        disabled={disabled}
        className={className}
        onClick={(event) => { event.stopPropagation(); onOpen(menuAnchorOf(event.currentTarget)) }}
      >
        <MoreIcon size={size} />
      </button>
    </Tooltip>
  )
}
