// What sidebar rows, dock tabs and panel titles show about the agent a panel
// hosts: its phase, name and logo.

import { agentPhase, type AgentPanelStates, type AgentPhase, type PanelAgentState } from '@services/agents/contract'
import { openAgentName } from '@services/agents/client'
import { agentLogo } from './logos'

export interface AgentPanelInfo {
  phase: AgentPhase | null
  /** The open agent's name, or null once a terminal's agent exited. */
  name: string | null
  /** Logo URL for the agent, or null. */
  logo: string | null
}

export function agentPanelInfo(state: PanelAgentState): AgentPanelInfo {
  // Name and logo go with the open agent, so the icon reverts to the panel's
  // once the agent is gone.
  const name = openAgentName(state)
  return {
    phase: agentPhase(state),
    name,
    logo: name ? agentLogo(state.agentId) : null,
  }
}

export function agentInfoByPanel(states: AgentPanelStates): Record<string, AgentPanelInfo> {
  const out: Record<string, AgentPanelInfo> = {}
  for (const [panelId, state] of Object.entries(states)) out[panelId] = agentPanelInfo(state)
  return out
}

export function agentInfoEqual(a: AgentPanelInfo | undefined, b: AgentPanelInfo | undefined): boolean {
  if (!a || !b) return a === b
  return a.phase === b.phase && a.name === b.name && a.logo === b.logo
}

export function recordEqual<T>(a: Record<string, T>, b: Record<string, T>, eq: (x: T, y: T) => boolean = Object.is): boolean {
  const keys = Object.keys(a)
  return keys.length === Object.keys(b).length && keys.every((key) => key in b && eq(a[key], b[key]))
}
