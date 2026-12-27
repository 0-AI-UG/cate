// The part of a conversation one client shows. A chat opens on its latest
// messages, so a client asks for those (`latest`) and for earlier ones as the
// reader scrolls up (`from`); it gets the messages from there on, with the
// steps and subagents that lie between them, and then only what changes. A
// reply that grows goes out as the text added to it. A client that asks for
// no part gets the whole conversation.

import { diffAgentConversation, type AgentConversation, type AgentConversationChange, type AgentConversationPart } from '../contract'

const startOf = ({ messages }: AgentConversation, { latest, from }: AgentConversationPart): number =>
  latest === undefined ? 0 : Math.max(0, Math.min(from ?? Infinity, messages.length - latest))

/** `conversation` from message `start` on. */
export function conversationFrom(conversation: AgentConversation, start: number): AgentConversation {
  if (start === 0) return conversation
  // What ran before the last message left out shows before the window.
  const before = conversation.messages.slice(0, start).findLast((message) => message.createdAt)?.createdAt
  const since = before ? Date.parse(before) : -Infinity
  const { subagents, ...rest } = conversation
  const shown = subagents?.filter(({ startedAt }) => Date.parse(startedAt) >= since)
  return {
    ...rest,
    start,
    messages: conversation.messages.slice(start),
    steps: conversation.steps.filter(({ at }) => Date.parse(at) >= since),
    ...(shown?.length ? { subagents: shown } : {}),
  }
}

/** Turns every state of a conversation into what the client is sent for it. */
export function createConversationWindow(
  part: AgentConversationPart,
  send: { snapshot(conversation: AgentConversation): void; change(change: AgentConversationChange): void },
): (conversation: AgentConversation) => void {
  let shown: AgentConversation | null = null
  let start = 0
  return (conversation) => {
    // Another conversation, one that got shorter than the part, or a history
    // that only now came in: the part is chosen again.
    const anew = !shown || shown.generation !== conversation.generation
      || start > conversation.messages.length || shown.messages.length === 0
    const before = start
    if (anew) start = startOf(conversation, shown ? { latest: part.latest } : part)
    const next = conversationFrom(conversation, start)
    if (!shown || start !== before) {
      shown = next
      send.snapshot(next)
      return
    }
    const change = diffAgentConversation(shown, next, { append: part.latest !== undefined })
    shown = next
    if (change) send.change(change)
  }
}
