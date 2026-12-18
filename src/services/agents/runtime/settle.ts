// The agent panel states as clients see them (the `agents.panels` stream): a
// panel that starts to wait on the person (`attention`, `blocked`) shows so
// only once it has waited AGENT_WAIT_SETTLE_MS without a break. A wait that a
// turn ends within that time (a queued prompt, an agent that reports its
// session before its first prompt's turn) never reaches a client, so threads
// and titles do not flicker. Nor does one while a prompt is being typed into
// the agent: its turn follows, however slow the CLI. Everything else passes at once: going to work,
// exiting, and changes to a panel that already waits. The runtime itself
// (prompt delivery, the `cate` API) reads the unsettled states.

import { agentPhase, type AgentPanelStates, type AgentPanelStatesChange, type PanelAgentState } from '../contract'
import type { AgentPanels } from './panels'

/** How long a panel must wait on the person before clients see it waiting,
 *  and before its attention notification goes out. */
export const AGENT_WAIT_SETTLE_MS = 1_500

export interface SettledAgentPanels {
  all(): AgentPanelStates
  subscribe(listener: (change: AgentPanelStatesChange) => void): () => void
  dispose(): void
}

const waits = (state: PanelAgentState | null | undefined): boolean => {
  const phase = agentPhase(state ?? undefined)
  return phase === 'attention' || phase === 'blocked'
}

export function createSettledAgentPanels(
  panels: AgentPanels,
  /** A prompt is being sent to the panel's agent. */
  sending: (panelId: string) => boolean,
  settleMs = AGENT_WAIT_SETTLE_MS,
): SettledAgentPanels {
  const shown = new Map<string, PanelAgentState>()
  const held = new Map<string, ReturnType<typeof setTimeout>>()
  const listeners = new Set<(change: AgentPanelStatesChange) => void>()

  const show = (panelId: string, next: PanelAgentState | null): void => {
    const current = shown.get(panelId) ?? null
    if (JSON.stringify(current) === JSON.stringify(next)) return
    if (next) shown.set(panelId, next)
    else shown.delete(panelId)
    const change: AgentPanelStatesChange = { [panelId]: next }
    for (const listener of listeners) {
      try { listener(change) } catch { /* a subscriber must not break the others */ }
    }
  }

  const hold = (panelId: string): void => {
    held.set(panelId, setTimeout(() => {
      // Its turn, or the send's failure, is still to come.
      if (sending(panelId)) { hold(panelId); return }
      held.delete(panelId)
      show(panelId, panels.state(panelId))
    }, settleMs))
  }

  const take = (panelId: string, next: PanelAgentState | null): void => {
    if (waits(next) && !waits(shown.get(panelId))) {
      // Held: the latest state shows when the wait has lasted.
      if (!held.has(panelId)) hold(panelId)
      return
    }
    clearTimeout(held.get(panelId))
    held.delete(panelId)
    show(panelId, next)
  }

  const off = panels.subscribe((change) => {
    for (const [panelId, state] of Object.entries(change)) take(panelId, state)
  })
  for (const [panelId, state] of Object.entries(panels.all())) take(panelId, state)

  return {
    all: () => Object.fromEntries(shown),
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    dispose() {
      off()
      for (const timer of held.values()) clearTimeout(timer)
      held.clear()
      listeners.clear()
    },
  }
}
