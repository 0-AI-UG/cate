import type { AgentId } from './registry'

/** Whether an agent CLI works with Cate (its hooks). */
export type AgentHookMode = 'on' | 'off'

/** What the person chose per agent; one that is absent is on. */
export type AgentHookConfig = Partial<Record<AgentId, AgentHookMode>>

export function agentHooksOn(config: AgentHookConfig | undefined, agentId: AgentId): boolean {
  return config?.[agentId] !== 'off'
}

/** THE rule for whether Cate's hook files go into a checkout for an agent that
 *  is on: only one in use there gets them, so no project is littered with the
 *  files of an agent nobody has. In use is a terminal launched as it, its own
 *  config folder in the checkout (or the base checkout), or its CLI on the
 *  computer. */
export function agentInUse(signals: { launched?: boolean; folderPresent?: boolean; installed?: boolean }): boolean {
  return !!(signals.launched || signals.folderPresent || signals.installed)
}
