// Starting an agent (`cate.agent.start`): what the CLI runs in a terminal in
// place of the shell, and the agent CLIs a start can pick. Pure.

import { AGENT_DEFS, type AgentId } from './registry'

/** An agent CLI a start can pick (`cate.agent.types`). */
export interface AgentTypeInfo {
  agentId: AgentId
  displayName: string
  /** Its Cate hooks are on here, so it can start in a terminal. */
  ready: boolean
  /** Setup readiness on the runtime host, independent of workspace hooks. */
  setupReason?: string
}

/**
 * The exact executable + argv of a started agent's PTY: its interactive
 * session, from the registry. No shell is involved; callers cannot provide a
 * path or flags. Its first prompt is sent like any other.
 */
export function agentLaunchCommand(agentId: AgentId): { executable: string; args: string[] } {
  const agent = AGENT_DEFS[agentId]
  if (!agent) throw new Error(`Unsupported agent: ${agentId}`)
  return { executable: agent.command, args: [...agent.startArgs] }
}
