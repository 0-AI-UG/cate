// The sidebar's thread rows: what the core's threads (`ThreadWatch`,
// services/agents/client) are, plus what a row shows.

import type { PanelRecord } from '@workspace/document/contract'
import type { PanelAgentState } from '@services/agents/contract'
import type { ThreadActivity } from '@services/agents/client'

export function threadKey(workspaceId: string, panelId: string): string {
  return JSON.stringify([workspaceId, panelId])
}

export interface SidebarThread extends ThreadActivity {
  key: string
  workspaceId: string
  workspaceName: string
  panel: PanelRecord
  title: string
  agentId: PanelAgentState['agentId']
  agentName?: string | null
  machineName?: string
  focused?: boolean
}
