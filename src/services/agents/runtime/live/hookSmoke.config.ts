import { AGENTS, type AgentId } from '../../contract'

/** Agents these harnesses cannot drive: the CLI talks only to its vendor's
 *  backend, so there is no mock provider to point it at. Their hook contract
 *  was verified by hand against the real CLI instead (see AGENT_HOOK_SPECS). */
export const NO_LIVE_FIXTURE: readonly AgentId[] = ['antigravity']

/** An explicit selection must never turn a misspelling into a green, empty run. */
export function selectHookSmokeAgents(selection?: string): AgentId[] {
  if (selection === undefined) return AGENTS.map((agent) => agent.id).filter((id) => !NO_LIVE_FIXTURE.includes(id))
  const ids = selection.split(',').map((id) => id.trim())
  for (const id of ids) {
    if (!AGENTS.some((agent) => agent.id === id)) throw new Error(`Unknown hook smoke agent: ${JSON.stringify(id)}`)
    if (NO_LIVE_FIXTURE.includes(id as AgentId)) throw new Error(`No live fixture for hook smoke agent: ${JSON.stringify(id)}`)
  }
  return [...new Set(ids)] as AgentId[]
}

export function redactHookSmokeOutput(output: string, env: NodeJS.ProcessEnv): string {
  for (const [key, value] of Object.entries(env)) {
    if (value && value.length >= 8 && /KEY|TOKEN|SECRET|PASSWORD/i.test(key)) output = output.replaceAll(value, '[REDACTED]')
  }
  return output
}
