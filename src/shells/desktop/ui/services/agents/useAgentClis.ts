import type { MachineProxy } from '@kernel/rpc/contract'
import type { AgentClisState } from '@services/agents/contract'
import { followChannel, useLive, useMachine } from '../../kernel/rpc'

const clisState = followChannel(
  (clis: MachineProxy['agentClis']) => clis.state(undefined, { resume: true }),
  (_previous: AgentClisState, change: AgentClisState) => change,
)

/** The agent CLIs of a computer, live; null until it answered. */
export function useAgentClis(machine: string): AgentClisState | null {
  return useLive(useMachine(machine)?.agentClis ?? null, clisState)
}
