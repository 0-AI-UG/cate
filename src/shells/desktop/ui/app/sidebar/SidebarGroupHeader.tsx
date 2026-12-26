// The header of a collapsible sidebar section ("Needs attention", "Not connected",
// ...). Every section starts open; the collapsed ones are kept in the device's
// ui-state, so they stay collapsed across restarts.

import type { ReactNode } from 'react'
import { CollapsibleHeader, Tooltip } from '../../kernel/interaction'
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
  const header = (
    <CollapsibleHeader open={!collapsed} onToggle={() => toggleSection(id)} className={className}>{children}</CollapsibleHeader>
  )
  return tooltip ? <Tooltip label={tooltip}>{header}</Tooltip> : header
}
