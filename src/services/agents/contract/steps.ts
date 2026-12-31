// Where an agent chat shows its steps, the tool calls its hooks reported (pure,
// for every client): each under the turn it ran in, a turn being a prompt and everything up to
// the next one. Steps are matched to turns by time, the same for every CLI.
// A step shows before the turn's first reply dated after it, so steps sit
// between the replies they came between; one no reply follows shows at the
// turn's end. A turn from before the runtime kept steps (`stepsSince`) that the
// agent answered shows a ghost: something ran there, not what. Some CLIs
// date messages to the minute, so only a turn over a minute older is one, and
// a finished turn's last reply dated so comes after its steps.

import type { AgentConversation, AgentStep, AgentStepGroup } from './conversation'

/** How coarsely a CLI's store may date a message. */
const STORE_PRECISION_MS = 60_000

const timeOf = (iso: string | undefined): number | null => {
  if (!iso) return null
  const time = Date.parse(iso)
  return Number.isNaN(time) ? null : time
}

export function agentStepGroups(conversation: Pick<AgentConversation, 'status' | 'start' | 'messages' | 'steps' | 'stepsSince'>): AgentStepGroup[] {
  const { messages, start = 0 } = conversation
  // Each turn's start: its prompt's time, or the turn before's when the
  // store did not record one.
  const turns: Array<{ index: number; time: number; ghost?: number }> = []
  let last = -Infinity
  // The messages begin inside a turn, or after one whose last steps show here:
  // its prompt was left out, and its first reply here says how old it is.
  if (start > 0 && messages.length > 0) {
    turns.push({ index: -1, time: last, ghost: timeOf(messages[0].createdAt) ?? Infinity })
  }
  messages.forEach((message, index) => {
    if (message.role !== 'user') return
    last = Math.max(last, timeOf(message.createdAt) ?? last)
    turns.push({ index, time: last })
  })
  // The store has no prompt yet, but the agent already works on one.
  if (turns.length === 0) turns.push({ index: -1, time: -Infinity, ghost: Infinity })

  const stepsOf: AgentStep[][] = turns.map(() => [])
  for (const step of conversation.steps) {
    const time = timeOf(step.at)
    if (time === null) continue
    let turn = -1
    for (let i = turns.length - 1; i >= 0; i--) {
      if (turns[i].time <= time) { turn = i; break }
    }
    if (turn >= 0) stepsOf[turn].push(step)
  }

  const since = timeOf(conversation.stepsSince) ?? -Infinity
  const groups: AgentStepGroup[] = []
  turns.forEach((turn, i) => {
    const end = i + 1 < turns.length ? turns[i + 1].index : messages.length
    const running = i === turns.length - 1 && conversation.status === 'running'
    let reply = -1
    for (let index = end - 1; index > turn.index; index--) {
      if (messages[index].role === 'assistant') { reply = index; break }
    }
    const replies: Array<{ index: number; time: number }> = []
    for (let index = turn.index + 1; index < end; index++) {
      const time = timeOf(messages[index].createdAt)
      if (messages[index].role === 'assistant' && time !== null) replies.push({ index, time })
    }
    // A last reply without an exact time says nothing against coming last.
    const replied = reply < 0 ? null : timeOf(messages[reply].createdAt)
    const exact = replied !== null && replied % STORE_PRECISION_MS !== 0
    const fallback = running || reply < 0 || exact ? end : reply
    // A call may be reported after one that started later.
    const steps = stepsOf[i].sort((a, b) => Date.parse(a.at) - Date.parse(b.at))
    for (const step of steps) {
      const time = timeOf(step.at) ?? Infinity
      // A finished turn's last reply comes after a step of the same instant.
      const last = !running && replied === time ? reply : fallback
      const before = start + (replies.find((reply) => reply.time > time)?.index ?? last)
      const group = groups[groups.length - 1]
      if (group && group.before === before && !group.ghost) group.steps.push(step)
      else groups.push({ before, steps: [step], ghost: false })
    }
    if (steps.length > 0) return
    if (!running && reply >= 0 && (turn.ghost ?? turn.time) < since - STORE_PRECISION_MS) groups.push({ before: start + reply, steps: [], ghost: true })
  })
  return groups
}
