// How each agent appears in the usage overview: label and series colour.
// Declaration order is the reading order of every chart and table.

import type { ReactNode } from 'react'
import { AGENT_DEFS, type AgentId } from '@services/agents/contract'

export const AGENT_COLORS: Record<AgentId, string> = {
  codex: 'var(--text-primary)',
  'claude-code': '#d97757',
  opencode: '#5b9cf5',
  pi: '#e8a33d',
}

export const AGENT_ORDER = Object.keys(AGENT_COLORS) as AgentId[]

export const agentLabel = (agent: AgentId): string => AGENT_DEFS[agent].displayName

/** Agents with real activity, in reading order. */
export function agentsWithUsage(totals: ReadonlyArray<{ agent: AgentId; costUsd: number; totalTokens: number }>): AgentId[] {
  const active = new Set(totals.filter((t) => t.totalTokens > 0 || t.costUsd > 0).map((t) => t.agent))
  return AGENT_ORDER.filter((agent) => active.has(agent))
}

export function Metric({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <span className="text-[12px] text-muted">{label}</span>
      <span className="text-[13px] font-medium tabular-nums text-primary">{value}</span>
    </div>
  )
}
