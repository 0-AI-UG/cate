import type { AgentId } from './registry'

/** Whether an agent CLI works with Cate (its hooks). */
export type AgentHookMode = 'on' | 'off'

/** What the person chose per agent; one that is absent is on. */
export type AgentHookConfig = Partial<Record<AgentId, AgentHookMode>>

export function agentHooksOn(config: AgentHookConfig | undefined, agentId: AgentId): boolean {
  return config?.[agentId] !== 'off'
}
