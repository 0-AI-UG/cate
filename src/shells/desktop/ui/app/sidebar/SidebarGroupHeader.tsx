// The header of a collapsible sidebar section ("Needs attention", "Not open",
// ...). Every section starts open; the collapsed ones are kept in the device's
// ui-state, so they stay collapsed across restarts.

import type { ReactNode } from 'react'
import { ChevronRight } from 'lucide-react'
import { Tooltip } from '../../kernel/interaction'
import { setUiState, uiState, useUiState } from '../../kernel/state'

export function useSectionCollapsed(id: string): boolean {
  return useUiState().sidebarSectionsCollapsed.includes(id)
}

function toggleSection(id: string): void {
  const collapsed = uiState()?.getSnapshot().sidebarSectionsCollapsed ?? []
  setUiState('sidebarSectionsCollapsed', collapsed.includes(id) ? collapsed.filter((k) => k !== id) : [...collapsed, id])
}

export function SidebarGroupHeader({ id, collapsed, className, tooltip, children }: {
  id: string
  collapsed: boolean
  className: string
  tooltip?: string
  /** The label, and anything trailing it (a count). */
  children: ReactNode
}): JSX.Element {
  const button = (
    <button type="button" aria-expanded={!collapsed} onClick={() => toggleSection(id)}
      className={`group/section w-full flex items-center gap-1 text-left hover:text-primary focus-visible:outline-offset-[-2px] ${className}`}>
      <ChevronRight size={12} className={`shrink-0 transition-transform ${collapsed ? '' : 'rotate-90'}`} />
      {children}
    </button>
  )
  return tooltip ? <Tooltip label={tooltip}>{button}</Tooltip> : button
}
