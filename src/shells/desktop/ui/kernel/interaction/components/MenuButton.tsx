// A button that opens a menu: the window's one menu (`showMenu`), under the
// button on a click, at the pointer on a right click, like every menu. The open
// menu follows `entries`, so a control in it shows what it changed.

import { useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import type { ActionId } from '@kernel/interaction/contract'
import { openMenu, type OpenMenu } from './ContextMenu'
import type { MenuEntry } from './Menu'
import { menuAnchorOf } from './MoreButton'
import { Tooltip } from './Tooltip'

/** `onPick` gets the chosen row's id; the caller applies it. */
export function MenuButton({ entries, onPick, onClick, label, buttonLabel = label, className, openClassName = '', tooltip, action, disabled, width, align = 'end', children }: {
  entries: readonly MenuEntry[]
  onPick: (id: string) => void
  /** A click runs this instead of opening the menu; a right click opens it,
   *  at the pointer. Without it a click opens the menu under the button. */
  onClick?: () => void
  /** Names the menu. */
  label: string
  /** Names the button: default `label`; null when its content names it. */
  buttonLabel?: string | null
  className: string
  /** Added to the button while the menu is open. */
  openClassName?: string
  /** Shown on hover while closed. */
  tooltip?: string
  /** The action that opens this menu: the tooltip shows its key. */
  action?: ActionId
  disabled?: boolean
  /** The menu's width, when its rows need one. */
  width?: number
  /** Which edge of the button the menu lines up with. */
  align?: 'start' | 'end'
  /** The button's content, or a function of whether the menu is open. */
  children: ReactNode | ((open: boolean) => ReactNode)
}): JSX.Element {
  const [open, setOpen] = useState(false)
  const menu = useRef<OpenMenu | null>(null)
  // The caller's current `onPick`: it may have rendered since the menu opened.
  const pick = useRef(onPick)
  useLayoutEffect(() => {
    pick.current = onPick
    menu.current?.update(entries)
  })
  const show = async (anchor?: ReturnType<typeof menuAnchorOf>) => {
    setOpen(true)
    try {
      menu.current = openMenu(entries, { anchor, label, width, align })
      const id = await menu.current.picked
      if (id) pick.current(id)
    } finally {
      menu.current = null
      setOpen(false)
    }
  }
  return (
    <Tooltip label={tooltip} action={action} suppressed={open || !(tooltip || action)}>
      <button type="button" aria-label={buttonLabel ?? undefined} disabled={disabled}
        aria-haspopup="menu" aria-expanded={open} data-popup-open={open ? '' : undefined}
        className={`${className} ${open ? openClassName : ''}`}
        onClick={(event) => { if (onClick) onClick(); else void show(menuAnchorOf(event.currentTarget)) }}
        onContextMenu={onClick ? (event) => { event.preventDefault(); event.stopPropagation(); void show() } : undefined}>
        {typeof children === 'function' ? children(open) : children}
      </button>
    </Tooltip>
  )
}
