// An agent chat as the app shows it (`agents.watch`): one list of items with
// ids that stay while the conversation grows, whether a turn is open, and the
// prompts on their way as the runtime keeps them (queued, sending, failed).
// The conversation comes from two places at their own pace (the agent's
// state from its hooks, its messages from its session store), so this keeps
// what is on screen steady:
// - A message's id is its place (`m3`), and the prompt being sent waits
//   under the id it will have, so it stays where it is once it shows. The
//   runtime lets go of a prompt when its turn starts, which may be a moment
//   before the store shows it: it stays on screen until the conversation
//   has a new prompt. A new reply may be the one before it, read late.
// - A step stays in the group it first showed in; a message read late does
//   not move steps already on screen.
// - The agents it started show in the turn they started in, before the first
//   message dated after them, together when none lies between.
// - A turn is open while a prompt is being sent and while the agent works.
// - `now` says what happens at this moment, from the runtime's state alone: in
//   a turn what the agent does; between turns what it asks, that something it
//   started still works, or how the last one ended. A prompt on its way hides
//   the last one's ending.
// A new agent's first prompt (passed at launch) shows as being sent until
// the conversation has a prompt of the person's.

import { ATTACHMENTS_ONLY_PROMPT, agentStepGroups, type AgentConversation, type AgentConversationMessage, type AgentPrompt, type AgentStep, type AgentSubagent } from '@services/agents/contract'
import { PROMPT_NOT_TAKEN } from '@services/agents/contract'
import type { MobileChat, MobileChatItem, MobileChatNow } from '../contract'

export interface ChatTimeline {
  /** Render the requested window without losing the anchors of older steps. */
  update(conversation: AgentConversation | null, start?: number): MobileChat
}

const stepKey = (step: AgentStep): string => `${step.at}\0${step.id}`

const counted = (count: number, word: string): string => `${count} ${word}${count === 1 ? '' : 's'}`

/** What works beside the turn, in words. */
function backgroundText(work: NonNullable<AgentConversation['background']>): string {
  if (work.length === 1) return `${work[0].kind === 'agent' ? 'Agent working' : 'Running in background'} · ${work[0].title}`
  const agents = work.filter(({ kind }) => kind === 'agent').length
  const commands = work.length - agents
  return `${[agents && counted(agents, 'agent'), commands && counted(commands, 'command')].filter(Boolean).join(' and ')} running in background`
}

/** `turn`: the open one's state. */
function nowOf(conversation: AgentConversation | null, turn: 'starting' | 'sending' | 'working' | null): MobileChatNow | null {
  const { activity = null, background = [], steps = [] } = conversation ?? {}
  if (turn === 'starting') return { kind: 'starting', text: 'Starting' }
  if (turn === 'sending') return { kind: 'sending', text: 'Sending' }
  if (turn === 'working') {
    if (activity?.kind === 'compacting') return { kind: 'compacting', text: 'Compacting context' }
    if (activity?.kind !== 'tool') return { kind: 'thinking', text: 'Thinking' }
    const running = steps.filter((step) => step.state === 'running' && !step.background)
    const step = running.findLast(({ tool, subject }) => tool === activity.tool && subject === activity.subject)
    const what = [activity.tool, step?.description ?? activity.subject].filter(Boolean).join(' · ')
    return { kind: 'tool', text: running.length > 1 ? `${what} (+${running.length - 1})` : what, ...(step ? { since: step.at } : {}) }
  }
  if (activity?.kind === 'asking') return { kind: 'asking', text: activity.message }
  if (activity?.kind === 'failed') return { kind: 'failed', text: activity.message }
  if (activity?.kind === 'interrupted') return { kind: 'interrupted', text: background.length ? `Interrupted. ${backgroundText(background)}` : 'Interrupted' }
  if (background.length) return { kind: 'background', text: backgroundText(background), since: background[0].startedAt }
  return null
}

/** A prompt of only attachments reads as the runtime types it. */
const promptText = ({ text, attachments }: AgentPrompt): string =>
  text.trim() || attachments.length === 0 ? text : ATTACHMENTS_ONLY_PROMPT

const LOCAL_IMAGE = /!\[[^\]]*\]\(<?(?![a-z][a-z0-9+.-]+:)[^)>\s]+>?(?:\s+"[^"]*")?\)/gi

/** A reply's words: the images it shows are previewed under it. */
const replyText = ({ text, files }: AgentConversationMessage): string =>
  files?.length ? text.replace(LOCAL_IMAGE, '').trim() : text

/** Where each subagent shows: before the message at this index. */
function subagentsByPlace(messages: readonly AgentConversationMessage[], offset: number, subagents: readonly AgentSubagent[]): Map<number, AgentSubagent[]> {
  const places = new Map<number, AgentSubagent[]>()
  for (const subagent of subagents) {
    const started = Date.parse(subagent.startedAt)
    const next = messages.findIndex(({ createdAt }) => createdAt !== undefined && Date.parse(createdAt) > started)
    const place = offset + (next < 0 ? messages.length : next)
    const at = places.get(place)
    if (at) at.push(subagent)
    else places.set(place, [subagent])
  }
  return places
}

/** `first`: a new agent's first prompt, on its way with the agent. */
export function createChatTimeline(first: string | null = null): ChatTimeline {
  /** Where each step shows: before the message at this index. */
  let anchors = new Map<string, number>()
  /** The prompt being sent (or just taken): its text, the message count when
   *  it was seen first, and how many prompts taken before it were still to show
   *  in the conversation then. */
  let held: { id: string; text: string; from: number; before: number } | null = null
  let generation: number | null = null

  return {
    update(conversation, start = 0) {
      if (conversation) {
        if (generation !== null && generation !== conversation.generation) {
          held = null
          first = null
          anchors.clear()
        }
        generation = conversation.generation
      }
      const messages = conversation?.messages ?? []
      // Earlier messages the runtime left out: ids and places count them.
      const offset = conversation?.start ?? 0
      const count = offset + messages.length
      start = Math.max(start, offset)
      const prompts = conversation?.prompts ?? []
      const status = conversation?.status ?? null
      const running = status === 'running'

      if (first !== null && (offset > 0 || messages.some((message) => message.role === 'user'))) first = null
      type Held = NonNullable<typeof held>
      const shownSince = ({ from }: Held) => messages.slice(Math.max(0, from - offset)).filter(({ role }) => role === 'user')
      // Not taken (failed, or waiting again), or shown in the conversation (or
      // before what the runtime still gives of it). A prompt taken before it may
      // show only now: that one is not it, unless it says the same.
      // A clear drops history; slash commands can finish without a message.
      const isSettled = (prompt: Held): boolean => {
        if (prompts.some(({ id }) => id === prompt.id) || count < prompt.from || offset > prompt.from || prompt.text.trimStart().startsWith('/')) return true
        const shown = shownSince(prompt)
        return shown.length > prompt.before || shown.some(({ text }) => text.trim() === prompt.text.trim())
      }
      const sending = prompts.find((prompt) => prompt.state === 'sending')
      if (sending) {
        if (held?.id !== sending.id) {
          const late = held && !isSettled(held) ? Math.max(0, held.before + 1 - shownSince(held).length) : 0
          held = { id: sending.id, text: promptText(sending), from: count, before: late }
        }
      } else if (held && isSettled(held)) held = null

      // Steps, each where it first showed.
      const groups = conversation ? agentStepGroups(conversation) : []
      const next = new Map<string, number>()
      const byAnchor = new Map<number, AgentStep[]>()
      const ghosts = new Set<number>()
      for (const group of groups) {
        if (group.ghost) {
          if (group.before >= start) ghosts.add(group.before)
          continue
        }
        for (const step of group.steps) {
          const key = stepKey(step)
          // Not where it first showed when its own prompt was recorded since.
          const first = anchors.get(key) ?? group.before
          const late = first < group.before && messages.slice(Math.max(0, first - offset), group.before - offset).some(({ role }) => role === 'user')
          const before = Math.min(late ? group.before : first, count)
          next.set(key, before)
          if (before >= start) {
            const at = byAnchor.get(before)
            if (at) at.push(step)
            else byAnchor.set(before, [step])
          }
        }
      }
      anchors = next

      const items: MobileChatItem[] = []
      const subagents = subagentsByPlace(messages, offset, conversation?.subagents ?? [])
      const stepsAt = (before: number) => {
        const steps = byAnchor.get(before)
        if (steps) items.push({ kind: 'steps', id: `s${before}`, steps, ghost: false })
        else if (ghosts.has(before)) items.push({ kind: 'steps', id: `s${before}`, steps: [], ghost: true })
        const started = subagents.get(before)
        if (started) items.push({ kind: 'subagents', id: `a${before}`, subagents: started })
      }
      for (let index = start; index < count; index++) {
        const message = messages[index - offset]
        stepsAt(index)
        const files = message.files?.length ? { files: message.files } : {}
        items.push(message.role === 'user'
          ? { kind: 'prompt', id: `m${index}`, text: message.text, sent: true, ...files }
          : { kind: 'reply', id: `m${index}`, text: replyText(message), ...files, ...(message.createdAt ? { createdAt: message.createdAt } : {}) })
      }
      stepsAt(count)
      const outgoing = held?.text ?? first
      if (outgoing !== null) items.push({ kind: 'prompt', id: `m${count}`, text: outgoing, sent: false })

      const open = outgoing !== null || running
      const state = running ? 'working' : status === null || status === 'notRunning' ? 'starting' : 'sending'
      return {
        generation: conversation?.generation ?? 0,
        loaded: conversation !== null,
        status,
        canReceivePrompt: conversation?.canReceivePrompt ?? false,
        queued: prompts.filter((prompt) => prompt.state === 'queued').map((prompt) => ({ id: prompt.id, text: promptText(prompt) })),
        failed: prompts.filter((prompt) => prompt.state === 'failed')
          .map((prompt) => ({ id: prompt.id, text: promptText(prompt), message: PROMPT_NOT_TAKEN })),
        turn: open ? { state } : null,
        now: nowOf(conversation, open ? state : null),
        items,
      }
    },
  }
}
