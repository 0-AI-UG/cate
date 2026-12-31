// How a panel's running agent takes relation context (the relation UI's
// `useContextTransport`). An agent running without Cate's hooks gets the
// panel's own Hooks off chip instead. What would go is the runtime's preview
// (`agentContextPreview`).

import type { PanelRecord } from '@workspace/document/contract'
import { tryWorkspaceFor } from '@kernel/rpc/client'
import type { RelationContextTransport } from '../../workspace/relations'
import { useAgentPanelState } from './useAgentPanels'

export function useAgentContextTransport(workspaceId: string, panel: PanelRecord): RelationContextTransport | null {
  const state = useAgentPanelState(workspaceId, panel.id)
  if (!state?.agentId) return null
  return { sentAt: state.contextSentAt, pending: state.contextPending }
}

/** The relation context the panel's next prompt would take, as the runtime
 *  would send it. */
export async function agentContextPreview(workspaceId: string, panelId: string): Promise<string | null> {
  return (await tryWorkspaceFor(workspaceId)?.agents.previewContext({ panelId })) ?? null
}
