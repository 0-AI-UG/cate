// The header of a group of rows that collapses (a sidebar section, a group in
// a menu's list): a chevron that turns, the label, and anything trailing it.

import type { ReactNode } from 'react'
import { ChevronRight } from 'lucide-react'

export function CollapsibleHeader({ open, onToggle, className, children }: {
  open: boolean
  onToggle(): void
  className: string
  children: ReactNode
}): JSX.Element {
  return (
    <button type="button" aria-expanded={open} onClick={onToggle}
      className={`group/section w-full flex items-center gap-1 text-left hover:text-primary focus-visible:outline-offset-[-2px] ${className}`}>
      <ChevronRight size={12} className={`shrink-0 transition-transform ${open ? 'rotate-90' : ''}`} />
      {children}
    </button>
  )
}
