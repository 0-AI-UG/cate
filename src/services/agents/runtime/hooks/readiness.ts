// Which agents a checkout can start, and the one pick when nobody named one.

import { AGENTS, agentHooksOn, isAgentId, type AgentDef, type AgentHookConfig } from '../../contract'
import type { AgentFolderState } from './agentHooks'

interface AgentCliHookState {
  agent: AgentDef
  folderPresent: boolean
  installed: boolean
}

/** What readiness reads of a checkout. */
type InspectFolders = (cwd: string) => Promise<AgentFolderState[]>

export class AgentCliHookError extends Error {
  constructor(
    readonly code: 'inspect-failed' | 'unknown-preference' | 'preferred-not-ready' | 'none-ready',
    message: string,
  ) {
    super(message)
    this.name = 'AgentCliHookError'
  }
}

/** Inspection results in canonical registry order. */
export async function inspectAgentCliHooks(
  inspect: InspectFolders,
  cwd: string,
): Promise<AgentCliHookState[]> {
  let live: Awaited<ReturnType<InspectFolders>>
  try {
    live = await inspect(cwd)
  } catch (cause) {
    throw new AgentCliHookError(
      'inspect-failed',
      `Cate could not verify agent hooks in this worktree: ${cause instanceof Error ? cause.message : String(cause)}`,
    )
  }
  const byId = new Map(live.map((state) => [state.agentId, state]))
  return AGENTS.map((agent) => ({
    agent,
    folderPresent: byId.get(agent.id)?.folderPresent ?? false,
    installed: byId.get(agent.id)?.installed ?? false,
  }))
}

/** Whether an agent in a checkout is one to offer: on, and in use, by its
 *  config folder there or its CLI on the computer. */
export function agentReady(state: AgentCliHookState, hookConfig?: AgentHookConfig): boolean {
  return agentHooksOn(hookConfig, state.agent.id) && (state.folderPresent || state.installed)
}

/**
 * The one CLI a started agent uses. A named one is strict: silently falling
 * back would violate the person's choice, and starting it is what puts it in
 * use, so it only has to be on. Without one, the first agent the project is
 * set up for (its config folder here or in `fallbackCwd`, the base checkout of
 * a fresh worktree), else the first on the computer, in registry order.
 */
export async function resolveDriverAgent(
  inspect: InspectFolders,
  cwd: string,
  preferredId: string,
  options: { fallbackCwd?: string; hookConfig?: AgentHookConfig } = {},
): Promise<AgentDef> {
  const normalized = preferredId.trim()
  if (normalized) {
    if (!isAgentId(normalized)) {
      throw new AgentCliHookError('unknown-preference', `The configured engineering agent “${normalized}” is no longer available.`)
    }
    const agent = AGENTS.find((known) => known.id === normalized)!
    if (!agentHooksOn(options.hookConfig, normalized)) {
      throw new AgentCliHookError('preferred-not-ready', `${agent.displayName} is off in Settings → Agents.`)
    }
    return agent
  }
  const on = (states: AgentCliHookState[]) => states.filter((state) => agentHooksOn(options.hookConfig, state.agent.id))
  const states = on(await inspectAgentCliHooks(inspect, cwd))
  const fallback = options.fallbackCwd && options.fallbackCwd !== cwd ? on(await inspectAgentCliHooks(inspect, options.fallbackCwd)) : []
  const configured = new Set([...states, ...fallback].filter((state) => state.folderPresent).map((state) => state.agent.id))
  const first = (states.find((state) => configured.has(state.agent.id)) ?? states.find((state) => state.installed))?.agent
  if (first) return first
  throw new AgentCliHookError('none-ready', 'No agent CLI is installed on this computer, or all are off in Settings → Agents.')
}
