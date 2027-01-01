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
//   has it. A new message may be one from before it, read late.
// - Steps show where their time puts them: a message read late moves those
//   that came after it below it.
// - The agents it started show in the turn they started in, where their time
//   puts them, together when nothing lies between.
// - Only what a person would want to see of its work is a step (`stepShown`).
// - A turn is open while a prompt is being sent and while the agent works.
// - `now` says what happens at this moment, from the runtime's state alone: in
//   a turn what the agent does; between turns what it asks, that something it
//   started still works, or how the last one ended. A prompt on its way hides
//   the last one's ending.
// A new agent's first prompt (passed at launch) shows as being sent until
// the conversation has a prompt of the person's, also while the runtime still
// queues it; not taken or taken back, it is no message any more.

import { ATTACHMENTS_ONLY_PROMPT, agentStepGroups, stepShown, type AgentAsk, type AgentConversation, type AgentConversationMessage, type AgentPrompt, type AgentStep, type AgentSubagent } from '@services/agents/contract'
import { PROMPT_NOT_TAKEN } from '@services/agents/contract'
import type { MobileChat, MobileChatItem, MobileChatNow } from '../contract'

export interface ChatTimeline {
  /** Render the requested window without losing the anchors of older steps. */
  update(conversation: AgentConversation | null, start?: number): MobileChat
}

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
    // It may wait for an agent it started, which is no step.
    const running = steps.filter((step) => step.state === 'running' && !step.background && (stepShown(step) || step.tool === 'Agent'))
    const step = running.findLast(({ tool, subject }) => tool === activity.tool && subject === activity.subject)
    // Of a tool the chat does not show, nothing; what runs beside it, though.
    const at = step || stepShown(activity) || activity.tool === 'Agent' ? activity : running.at(-1)
    if (!at) return { kind: 'thinking', text: 'Thinking' }
    const what = [at.tool, step?.description ?? at.subject].filter(Boolean).join(' · ')
    return { kind: 'tool', text: running.length > 1 ? `${what} (+${running.length - 1})` : what, ...(step ? { since: step.at } : {}) }
  }
  if (activity?.kind === 'asking') return { kind: 'asking', text: activity.message }
  if (activity?.kind === 'failed') return { kind: 'failed', text: activity.message }
  if (activity?.kind === 'interrupted') return { kind: 'interrupted', text: background.length ? `Interrupted. ${backgroundText(background)}` : 'Interrupted' }
  if (background.length) return { kind: 'background', text: backgroundText(background), since: background[0].startedAt }
  return null
}

/** One the agent does not wait for shows while it works, too. */
const isStanding = (ask: AgentAsk): boolean => ask.kind === 'questions' && ask.standing === true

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
  for (const subagent of [...subagents].sort((a, b) => Date.parse(a.startedAt) - Date.parse(b.startedAt))) {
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
  /** The runtime's id for `first`, once it has it. */
  let firstId: string | null = null
  /** The prompts being sent or taken that the conversation does not show yet,
   *  oldest first: a quick turn may be over before the store has its prompt. */
  let held: Array<{ id: string; text: string }> = []
  /** The last prompt the conversation showed: it may still count as being sent. */
  let recorded: string | null = null
  /** The message count they were last compared with. */
  let seen = 0
  let generation: number | null = null

  return {
    update(conversation, start = 0) {
      if (conversation) {
        if (generation !== null && generation !== conversation.generation) {
          held = []
          first = null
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
      if (first !== null) {
        const text = first.trim()
        firstId ??= prompts.find((prompt) => promptText(prompt).trim() === text)?.id ?? null
        const own = prompts.find(({ id }) => id === firstId)
        // Once it was sent, `held` has it until the conversation does.
        if (firstId !== null && (!own || own.state === 'failed')) first = null
      }
      // Shown in the conversation: in its own words with those before it, which
      // were never recorded; in other words, all of them. Or dropped from it.
      if (count < seen || offset > seen) held = []
      for (const message of messages.slice(Math.max(0, seen - offset))) {
        if (message.role !== 'user') continue
        const shown = held.findIndex(({ text }) => text.trim() === message.text.trim()) + 1 || held.length
        recorded = held[shown - 1]?.id ?? recorded
        held = held.slice(shown)
      }
      seen = count
      // Not taken (failed, or waiting again). A clear drops history; slash
      // commands can finish without a message.
      const sending = prompts.find((prompt) => prompt.state === 'sending')
      held = held.filter(({ id, text }) => id === sending?.id || !(text.trimStart().startsWith('/') || prompts.some((prompt) => prompt.id === id)))
      if (sending && sending.id !== recorded && !held.some(({ id }) => id === sending.id)) held.push({ id: sending.id, text: promptText(sending) })

      // Steps, by the message they show before.
      const groups = conversation ? agentStepGroups({ ...conversation, steps: conversation.steps.filter(stepShown) }) : []
      const byAnchor = new Map<number, AgentStep[]>()
      const ghosts = new Set<number>()
      for (const group of groups) {
        if (group.ghost) {
          if (group.before >= start) ghosts.add(group.before)
          continue
        }
        if (group.before >= start) byAnchor.set(group.before, group.steps)
      }

      const items: MobileChatItem[] = []
      const subagents = subagentsByPlace(messages, offset, conversation?.subagents ?? [])
      const stepsAt = (before: number) => {
        const steps = byAnchor.get(before)
        if (!steps && ghosts.has(before)) items.push({ kind: 'steps', id: `s${before}`, steps: [], ghost: true })
        // Together as far as nothing of the other kind lies between.
        const waiting = [...subagents.get(before) ?? []]
        const parts: MobileChatItem[] = []
        const idOf = (kind: 's' | 'a') => { const nth = parts.filter(({ id }) => id.startsWith(kind)).length; return `${kind}${before}${nth ? `.${nth}` : ''}` }
        const startedBefore = (time: number) => {
          const next = waiting.findIndex(({ startedAt }) => Date.parse(startedAt) >= time)
          const started = waiting.splice(0, next < 0 ? waiting.length : next)
          if (started.length) parts.push({ kind: 'subagents', id: idOf('a'), subagents: started })
        }
        for (const step of steps ?? []) {
          startedBefore(Date.parse(step.at))
          const last = parts.at(-1)
          if (last?.kind === 'steps') last.steps.push(step)
          else parts.push({ kind: 'steps', id: idOf('s'), steps: [step], ghost: false })
        }
        startedBefore(Infinity)
        items.push(...parts)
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
      const outgoing = held.length ? held.map(({ text }) => text) : first !== null ? [first] : []
      outgoing.forEach((text, index) => items.push({ kind: 'prompt', id: `m${count + index}`, text, sent: false }))

      const open = outgoing.length > 0 || sending !== undefined || running
      const state = running ? 'working' : status === null || status === 'notRunning' ? 'starting' : 'sending'
      return {
        generation: conversation?.generation ?? 0,
        loaded: conversation !== null,
        status,
        canReceivePrompt: conversation?.canReceivePrompt ?? false,
        queued: prompts.filter((prompt) => prompt.state === 'queued' && (first === null || prompt.id !== firstId)).map((prompt) => ({ id: prompt.id, text: promptText(prompt), ...(prompt.now ? { now: true as const } : {}) })),
        failed: prompts.filter((prompt) => prompt.state === 'failed')
          .map((prompt) => ({ id: prompt.id, text: promptText(prompt), message: PROMPT_NOT_TAKEN })),
        turn: open ? { state } : null,
        now: nowOf(conversation, open ? state : null),
        ask: conversation?.ask && (isStanding(conversation.ask) || (!open && conversation.activity?.kind === 'asking')) ? conversation.ask : null,
        items,
      }
    },
  }
}
