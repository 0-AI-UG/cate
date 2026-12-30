// An agent's chat as a client shows it: the panel's `agents.conversation`
// channel, mirrored across reconnects. The conversation carries the agent's
// state read with its messages, so a turn that ended arrives with its reply,
// and the prompts on their way to the agent as the runtime keeps them
// (queued, sending, failed); the last one read stays while the workspace
// reconnects. Prompts are sent, queued and withdrawn through the agents
// capability; this only shows what the runtime says.

import { mirrorChannel, subscribeProxies, tryWorkspaceFor, type ChannelMirror } from '@kernel/rpc/client'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import {
  applyAgentConversationChange,
  type AgentConversation,
  type AgentConversationPart,
} from '../contract'

export interface AgentChatHandle {
  /** Null until it was first read. */
  get(): AgentConversation | null
  subscribe(listener: () => void): () => void
  /** Also reads the messages from index `from` on; what was read stays until
   *  they came. */
  earlier(from: number): void
  release(): void
}

/** `subagentId`: the chat of an agent the panel's agent started. `latest`:
 *  only that many messages, and earlier ones as asked for. */
export function watchAgentChat(workspaceId: string, panelId: string, { subagentId, latest }: { subagentId?: string; latest?: number } = {}): AgentChatHandle {
  const listeners = new Set<() => void>()
  let conversation: AgentConversation | null = null
  let runtime: WorkspaceProxy | null = null
  let mirror: ChannelMirror<AgentConversation> | null = null
  let part: AgentConversationPart = latest === undefined ? {} : { latest }

  const take = (next: AgentConversation) => {
    conversation = next
    for (const listener of [...listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }

  const connect = () => {
    const next = tryWorkspaceFor(workspaceId)
    // Refused while the connection came back: it would show nothing new again.
    if (next === runtime && (mirror || !next)) { mirror?.reopen(); return }
    mirror?.dispose()
    mirror = null
    runtime = next
    if (next) open(next)
  }
  const open = (runtime: WorkspaceProxy) => {
    mirror?.dispose()
    mirror = mirrorChannel(
      () => runtime.agents.conversation({ panelId, ...(subagentId !== undefined ? { subagentId } : {}), ...part }, { resume: true }),
      applyAgentConversationChange,
    )
    mirror.subscribe((state) => { if (state) take(state.snapshot) })
  }
  const stopRuntimes = subscribeProxies(connect)
  connect()

  return {
    get: () => conversation,
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    earlier(from) {
      if (latest === undefined) return
      part = { latest, from }
      if (runtime) open(runtime)
    },
    release() {
      stopRuntimes()
      mirror?.dispose()
      mirror = null
      listeners.clear()
    },
  }
}
