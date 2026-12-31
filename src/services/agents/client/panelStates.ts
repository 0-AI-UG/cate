// The agent state of every panel of a workspace, mirrored from the `agents`
// capability's `panels` stream. One subscription per workspace, shared by
// every consumer and closed when the last one releases it.

import { mirrorChannel, subscribeProxies, tryWorkspaceFor, type ChannelMirror } from '@kernel/rpc/client'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { AGENTS, applyAgentPanelStatesChange, type AgentId, type AgentPanelStates, type PanelAgentState } from '../contract'

const EMPTY: AgentPanelStates = Object.freeze({}) as AgentPanelStates

interface Entry {
  refs: number
  states: AgentPanelStates
  runtime: WorkspaceProxy | null
  mirror: ChannelMirror<AgentPanelStates> | null
  listeners: Set<() => void>
  stopRuntimes: () => void
}

const entries = new Map<string, Entry>()

export interface AgentPanelsHandle {
  getSnapshot(): AgentPanelStates
  subscribe(listener: () => void): () => void
  /** Drops this consumer; the last release closes the stream. */
  release(): void
}

function notify(entry: Entry): void {
  for (const listener of [...entry.listeners]) {
    try { listener() } catch { /* isolate listeners */ }
  }
}

function connect(workspaceId: string, entry: Entry): void {
  const runtime = tryWorkspaceFor(workspaceId)
  // Refused while the connection came back: it would show nothing new again.
  if (runtime === entry.runtime && (entry.mirror || !runtime)) { entry.mirror?.reopen(); return }
  entry.mirror?.dispose()
  entry.mirror = null
  entry.runtime = runtime
  const hadStates = entry.states !== EMPTY
  entry.states = EMPTY
  if (runtime) {
    const mirror = mirrorChannel(
      () => runtime.agents.panels(undefined, { resume: true }),
      applyAgentPanelStatesChange,
    )
    mirror.subscribe((state) => {
      entry.states = state?.snapshot ?? EMPTY
      notify(entry)
    })
    entry.mirror = mirror
  }
  if (hadStates) notify(entry)
}

/** Takes a reference on the workspace's agent panel states. */
export function acquireAgentPanels(workspaceId: string): AgentPanelsHandle {
  let entry = entries.get(workspaceId)
  if (!entry) {
    const created: Entry = {
      refs: 0,
      states: EMPTY,
      runtime: null,
      mirror: null,
      listeners: new Set(),
      stopRuntimes: () => {},
    }
    entries.set(workspaceId, created)
    created.stopRuntimes = subscribeProxies(() => connect(workspaceId, created))
    connect(workspaceId, created)
    entry = created
  }
  entry.refs++
  const own = entry
  let released = false
  return {
    getSnapshot: () => own.states,
    subscribe(listener) {
      own.listeners.add(listener)
      return () => { own.listeners.delete(listener) }
    },
    release() {
      if (released) return
      released = true
      if (--own.refs > 0) return
      own.stopRuntimes()
      own.mirror?.dispose()
      own.listeners.clear()
      if (entries.get(workspaceId) === own) entries.delete(workspaceId)
    },
  }
}

/** The current states without taking a reference (empty when nobody holds one). */
export function peekAgentPanels(workspaceId: string): AgentPanelStates {
  return entries.get(workspaceId)?.states ?? EMPTY
}

/** The agent open in a panel right now: present, with a known agent. */
export function openAgentOf(state: PanelAgentState | undefined): AgentId | null {
  return state?.present ? state.agentId : null
}

/** Cate's generic labels (a numbered "Terminal", an agent's name). A panel
 *  titled this way shows the open agent's name instead; a real title wins. */
export function isAgentFallbackTitle(title: string): boolean {
  return /^Terminal(?: \d+)?$/.test(title) || AGENTS.some((agent) => agent.displayName === title)
}

/** The open agent's display name, or null while none is open. */
export function openAgentName(state: PanelAgentState | undefined): string | null {
  return openAgentOf(state) ? state?.agentName ?? null : null
}

/** A record title with the open agent's name in place of a fallback title. */
export function agentTitle(title: string, agentName: string | null | undefined): string {
  return agentName && isAgentFallbackTitle(title) ? agentName : title
}

/** The title to show for a panel: the agent's name while an agent is open
 *  and the record carries only a fallback title. */
export function agentPanelTitle(title: string, state: PanelAgentState | undefined): string {
  return agentTitle(title, openAgentName(state))
}

