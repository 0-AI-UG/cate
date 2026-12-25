import { useEffect, useState } from 'react'
import { mirrorChannel } from '@kernel/rpc/client'
import type { AgentClisState } from '@services/agents/contract'
import { useMachine } from '../../kernel/rpc'

/** The agent CLIs of a computer, live; null until it answered. */
export function useAgentClis(machine: string): AgentClisState | null {
  const clis = useMachine(machine)?.agentClis ?? null
  // With who said it: another computer's never show as this one's.
  const [said, setSaid] = useState<{ clis: typeof clis; state: AgentClisState } | null>(null)
  useEffect(() => {
    if (!clis) return
    const mirror = mirrorChannel<AgentClisState, AgentClisState>(() => clis.state(undefined, { resume: true }), (_previous, change) => change)
    const stop = mirror.subscribe((channel) => { if (channel) setSaid({ clis, state: channel.snapshot }) })
    return () => { stop(); mirror.dispose() }
  }, [clis])
  return clis !== null && said?.clis === clis ? said!.state : null
}
