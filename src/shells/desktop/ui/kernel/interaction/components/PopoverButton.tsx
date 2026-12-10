import { useRef, useState, type ReactNode } from 'react'
import { PopoverSurface, useDismissableLayer, useViewportPopoverPosition } from './Popover'
import { Tooltip } from './Tooltip'

/** A button that opens content that is not a menu (filters, a note) under
 *  itself: a dialog-like popover, dismissed by Escape or a press outside. A
 *  list of choices is a `MenuButton` instead. */
export function PopoverButton({ label, content, className, openClassName = '', width = 240, align = 'end', disabled, tooltip, children }: {
  /** Names the button and the popover. */
  label: string
  content: ReactNode
  className: string
  /** Added to the button while the popover is open. */
  openClassName?: string
  width?: number
  /** Which edge of the button the popover lines up with. */
  align?: 'start' | 'end'
  disabled?: boolean
  /** Shown on hover while closed. */
  tooltip?: string
  /** The button's content, or a function of whether the popover is open. */
  children: ReactNode | ((open: boolean) => ReactNode)
}): JSX.Element {
  const [open, setOpen] = useState(false)
  const trigger = useRef<HTMLButtonElement>(null)
  const popover = useRef<HTMLDivElement>(null)
  const { pos, portalTarget } = useViewportPopoverPosition(trigger, open, (rect, scale) => ({
    left: Math.max(8, Math.min(align === 'end' ? rect.right - width * scale : rect.left, window.innerWidth - width * scale - 8)),
    gap: 4,
  }), popover)
  useDismissableLayer({ open, contentRef: popover, triggerRefs: [trigger], onDismiss: () => { setOpen(false); trigger.current?.focus() } })
  return <>
    <Tooltip label={tooltip} suppressed={open || !tooltip}>
      <button ref={trigger} type="button" aria-label={label} aria-haspopup="dialog" aria-expanded={open} disabled={disabled}
        className={`${className} ${open ? openClassName : ''}`} onClick={() => setOpen((value) => !value)}>
        {typeof children === 'function' ? children(open) : children}
      </button>
    </Tooltip>
    {open && <PopoverSurface popoverRef={popover} pos={pos} portalTarget={portalTarget} width={width} className="p-3">
      <div role="dialog" aria-label={label}>{content}</div>
    </PopoverSurface>}
  </>
}
