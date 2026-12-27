// Live agent conversations (the `agents.conversation` channel). One watch per
// panel, shared by every subscriber: it reads the conversation with the
// agent's state, so a turn that ended goes out with its reply. It looks again
// when the panel's agent state changes (and twice shortly after, for a CLI
// that writes its store just after its hook), every half second while the
// agent works and every few seconds while it is there; a look reads the
// session store only when its stamp moved. A turn's end waits for its reply:
// the hooks often say a turn ended before the CLI wrote its last reply to
// the store, so until the store shows one (or a moment passed) the
// conversation still reads as running, and the reply and the end go out
// together. The steps (tool calls the hooks
// report) are kept for every panel that hosts an agent, watched or not, in
// memory only, and go out as they come, and so do the prompts on their way
// to the agent (prompts.ts). The agents it started are looked at with it, at
// most once a second; the chat of one of them is a watch of its own, read from
// its session until it finished.

import path from 'node:path'
import { diffAgentConversation, type AgentConversation, type AgentConversationChange, type AgentFilePreview, type AgentStep, type AgentSubagent } from '../contract'
import type { AgentTerminals } from './core'
import { createSentFiles, readPreview, withReplyFiles, type SentFiles } from './files'
import type { AgentPanels } from './panels'
import type { AgentPrompts } from './prompts'
import { createConversationLog, type ConversationLog } from './sessions/conversationLog'

export interface AgentConversationsDeps {
  panels: Pick<AgentPanels, 'state' | 'subscribe'>
  terminals: Pick<AgentTerminals, 'conversation' | 'conversationStamp' | 'subagents' | 'image' | 'onStep' | 'onConversationReset'>
  prompts: Pick<AgentPrompts, 'of' | 'onChange'>
  /** Tests: the look cadence while working and otherwise, the looks after a
   *  state change, and how long a turn's end waits for its reply. */
  workingMs?: number
  presentMs?: number
  settleMs?: readonly number[]
  endMs?: number
}

export type AgentConversationListener = (conversation: AgentConversation, change: AgentConversationChange | null) => void

export interface AgentConversations {
  /** Follows a panel's conversation: the listener gets it once read (change
   *  null), then each change. */
  watch(panelId: string, listener: AgentConversationListener, subagentId?: string): () => void
  /** A file a watched conversation shows; null for any other. */
  preview(panelId: string, id: string, subagentId?: string): Promise<AgentFilePreview | null>
  dispose(): void
}

interface Watch {
  listeners: Set<AgentConversationListener>
  current: AgentConversation
  log: ConversationLog
  ready: boolean
  stamp: string | null | undefined
  generation: number
  resetting: boolean
  reading: boolean
  /** Another look was asked for during a read; `forced` reads the store. */
  again: boolean
  forced: boolean
  tick: ReturnType<typeof setTimeout> | null
  settles: Array<ReturnType<typeof setTimeout>>
  /** When the agent's turn ended while its reply was not read yet. */
  ending: number | null
  /** When the agents it started were last looked at. */
  subagentsAt: number
}

interface SubagentWatch {
  listeners: Set<AgentConversationListener>
  /** Null until it was read. */
  current: AgentConversation | null
  tick: ReturnType<typeof setTimeout> | null
}

const WORKING_MS = 250
const PRESENT_MS = 3_000
const SETTLE_MS = [400, 1_500] as const
/** How often the agents an agent started, and a chat of one, are looked at. */
const SUBAGENTS_MS = 1_000
/** How long a turn's end waits for its reply to show in the store. */
const END_MS = 1_500
/** The steps kept per panel, the latest; past it the oldest go
 *  `TRIM_STEPS` at a time, so the watchers get them all again only then. */
const MAX_STEPS = 500
const TRIM_STEPS = 100

/** The conversation ends in a reply: an assistant message, and no step the
 *  agent took after it (one would mean a later reply is still on its way). */
function replied({ messages, steps }: AgentConversation): boolean {
  const last = messages[messages.length - 1]
  if (last?.role !== 'assistant') return false
  const at = last.createdAt ? Date.parse(last.createdAt) : NaN
  const step = steps[steps.length - 1]
  return Number.isNaN(at) || !step || !(Date.parse(step.at) > at)
}

/** A turn that failed or was interrupted, and a compaction, end with no reply
 *  to wait for. */
const mayReply = (before: AgentConversation, after: AgentConversation): boolean =>
  before.activity?.kind !== 'compacting' && after.activity?.kind !== 'failed' && after.activity?.kind !== 'interrupted'

export function createAgentConversations(deps: AgentConversationsDeps): AgentConversations {
  const { panels, terminals, prompts } = deps
  const workingMs = deps.workingMs ?? WORKING_MS
  const presentMs = deps.presentMs ?? PRESENT_MS
  const settleMs = deps.settleMs ?? SETTLE_MS
  const endMs = deps.endMs ?? END_MS
  const watches = new Map<string, Watch>()
  const steps = new Map<string, AgentStep[]>()
  const generations = new Map<string, number>()
  const sentFiles = new Map<string, SentFiles>()
  const subagentWatches = new Map<string, SubagentWatch>()
  const stepsSince = new Date().toISOString()
  const stepsOf = (panelId: string): AgentStep[] => steps.get(panelId) ?? []

  const publish = (watch: Watch, next: AgentConversation): void => {
    const change = diffAgentConversation(watch.current, next)
    watch.current = next
    if (!watch.ready) {
      watch.ready = true
      for (const listener of [...watch.listeners]) listener(next, null)
      return
    }
    if (!change) return
    for (const listener of [...watch.listeners]) {
      try { listener(next, change) } catch { /* a subscriber must not break the others */ }
    }
  }

  const schedule = (panelId: string, watch: Watch): void => {
    if (watch.tick) clearTimeout(watch.tick)
    watch.tick = null
    const state = panels.state(panelId)
    const delay = state?.status === 'running' || watch.ending !== null ? workingMs
      : !state?.present ? null
      // They may work on while the agent waits for them.
      : watch.current.subagents?.some((subagent) => !subagent.finished) ? Math.min(SUBAGENTS_MS, presentMs) : presentMs
    if (delay === null || watches.get(panelId) !== watch) return
    watch.tick = setTimeout(() => { void look(panelId, watch, false) }, delay)
    watch.tick.unref?.()
  }

  const read = async (panelId: string, watch: Watch, forced: boolean): Promise<AgentConversation> => {
    const state = panels.state(panelId)
    const { generation, log } = watch
    let messages = watch.current.messages
    if (state?.session) {
      const stamp = await terminals.conversationStamp(panelId).catch(() => null)
      if (forced || stamp === null || stamp !== watch.stamp) {
        const conversation = await terminals.conversation(panelId, log).catch(() => null)
        if (conversation && generation === watch.generation) {
          messages = withReplyFiles(sentFiles.get(panelId)?.attach(conversation.messages) ?? conversation.messages, state.session.cwd)
          watch.stamp = stamp
        }
      }
    }
    let { subagents } = watch.current
    if (state?.session && (forced || Date.now() - watch.subagentsAt >= SUBAGENTS_MS)) {
      watch.subagentsAt = Date.now()
      const found = await terminals.subagents(panelId).catch((): AgentSubagent[] => [])
      if (generation === watch.generation) subagents = found.length ? found : undefined
    }
    const next: AgentConversation = {
      generation: watch.generation,
      status: state?.status ?? null,
      ...(state?.activity ? { activity: state.activity } : {}),
      canReceivePrompt: state?.canReceivePrompt ?? false,
      messages,
      steps: stepsOf(panelId),
      stepsSince,
      prompts: prompts.of(panelId),
      ...(subagents ? { subagents } : {}),
    }
    // The turn ended and its reply is not read yet: it still runs.
    if (!watch.resetting && watch.current.status === 'running' && next.status !== 'running' && mayReply(watch.current, next) && !replied(next)) {
      watch.ending ??= Date.now()
      if (Date.now() - watch.ending < endMs) return { ...next, status: 'running', canReceivePrompt: false }
    }
    watch.ending = null
    return next
  }

  const look = async (panelId: string, watch: Watch, forced: boolean): Promise<void> => {
    if (watch.reading) {
      watch.again = true
      watch.forced ||= forced
      return
    }
    watch.reading = true
    try {
      let force = forced
      do {
        watch.again = false
        watch.forced = false
        const generation = watch.generation
        const next = await read(panelId, watch, force)
        if (watches.get(panelId) !== watch) return
        if (generation !== watch.generation) {
          watch.again = true
          force = true
          continue
        }
        watch.resetting = false
        publish(watch, next)
        force = watch.forced
      } while (watch.again)
    } finally {
      watch.reading = false
    }
    schedule(panelId, watch)
  }

  const offPanels = panels.subscribe((change) => {
    for (const panelId of Object.keys(change)) {
      // Closed, or no agent any more: its steps go.
      if (!panels.state(panelId)) {
        steps.delete(panelId)
        sentFiles.delete(panelId)
      }
      const watch = watches.get(panelId)
      if (!watch) continue
      void look(panelId, watch, true)
      for (const timer of watch.settles) clearTimeout(timer)
      watch.settles = settleMs.map((ms) => {
        const timer = setTimeout(() => { void look(panelId, watch, false) }, ms)
        timer.unref?.()
        return timer
      })
    }
  })

  const offResets = terminals.onConversationReset((panelId) => {
    steps.delete(panelId)
    generations.set(panelId, (generations.get(panelId) ?? 0) + 1)
    const watch = watches.get(panelId)
    if (!watch) return
    watch.generation++
    watch.log = createConversationLog()
    watch.resetting = true
    watch.stamp = undefined
    watch.ending = null
    const cleared: AgentConversation = { ...watch.current, generation: watch.generation, messages: [], steps: [], subagents: undefined }
    watch.subagentsAt = 0
    if (watch.ready) publish(watch, cleared)
    else watch.current = cleared
    // Hook handling finishes updating the session locator before the read.
    queueMicrotask(() => { if (watches.get(panelId) === watch) void look(panelId, watch, true) })
  })

  const offSteps = terminals.onStep((panelId, step) => {
    const kept = [...stepsOf(panelId), step]
    steps.set(panelId, kept.length > MAX_STEPS ? kept.slice(TRIM_STEPS) : kept)
    const watch = watches.get(panelId)
    if (watch?.ready) publish(watch, { ...watch.current, steps: stepsOf(panelId) })
  })

  const offPrompts = prompts.onChange((panelId) => {
    let sent = sentFiles.get(panelId)
    if (!sent) sentFiles.set(panelId, sent = createSentFiles())
    sent.note(prompts.of(panelId))
    const watch = watches.get(panelId)
    if (watch?.ready) publish(watch, { ...watch.current, prompts: prompts.of(panelId) })
  })

  const stop = (panelId: string, watch: Watch): void => {
    if (watch.tick) clearTimeout(watch.tick)
    for (const timer of watch.settles) clearTimeout(timer)
    if (watches.get(panelId) === watch) watches.delete(panelId)
  }

  const subagentKey = (panelId: string, subagentId: string): string => `${panelId}\0${subagentId}`

  /** The chat of an agent the panel's agent started: its messages alone, and
   *  whether it still works. */
  const watchSubagent = (panelId: string, subagentId: string, listener: AgentConversationListener): (() => void) => {
    const key = subagentKey(panelId, subagentId)
    let watch = subagentWatches.get(key)
    if (watch) {
      if (watch.current) listener(watch.current, null)
    } else {
      const own: SubagentWatch = watch = { listeners: new Set(), current: null, tick: null }
      const log = createConversationLog()
      let stamp: string | null | undefined
      const lookAt = async (): Promise<void> => {
        const present = panels.state(panelId)?.present === true
        const finished = (await terminals.subagents(panelId).catch(() => [])).find(({ id }) => id === subagentId)?.finished ?? true
        const now = await terminals.conversationStamp(panelId, subagentId).catch(() => null)
        let messages = own.current?.messages ?? []
        if (now === null || now !== stamp) {
          const read = await terminals.conversation(panelId, log, subagentId).catch(() => null)
          if (read) {
            messages = withReplyFiles(read.messages, read.session.cwd)
            stamp = now
          }
        }
        if (subagentWatches.get(key) !== own) return
        const working = present && !finished
        const before = own.current
        // Its steps are the panel's; `stepsSince` 0: none of its own are missing.
        const next = own.current = {
          generation: 0, status: working ? 'running' : 'finished', canReceivePrompt: false,
          messages, steps: [], stepsSince: new Date(0).toISOString(), prompts: [],
        }
        const change = before && diffAgentConversation(before, next)
        if (!before || change) {
          for (const each of [...own.listeners]) {
            try { each(next, change) } catch { /* a subscriber must not break the others */ }
          }
        }
        own.tick = setTimeout(() => { void lookAt() }, working ? SUBAGENTS_MS : presentMs)
        own.tick.unref?.()
      }
      subagentWatches.set(key, own)
      void lookAt()
    }
    const own = watch
    own.listeners.add(listener)
    return () => {
      own.listeners.delete(listener)
      if (own.listeners.size > 0 || subagentWatches.get(key) !== own) return
      if (own.tick) clearTimeout(own.tick)
      subagentWatches.delete(key)
    }
  }

  return {
    async preview(panelId, id, subagentId) {
      const shown = subagentId === undefined ? watches.get(panelId)?.current : subagentWatches.get(subagentKey(panelId, subagentId))?.current
      if (!shown?.messages.some((message) => message.files?.includes(id)) && !shown?.steps.some((step) => step.file === id)) return null
      return path.isAbsolute(id) ? readPreview(id) : terminals.image(panelId, id, subagentId)
    },
    watch(panelId, listener, subagentId) {
      if (subagentId !== undefined) return watchSubagent(panelId, subagentId, listener)
      let watch = watches.get(panelId)
      if (!watch) {
        watch = {
          listeners: new Set(),
          current: { generation: generations.get(panelId) ?? 0, status: null, canReceivePrompt: false, messages: [], steps: [], stepsSince, prompts: [] },
          log: createConversationLog(),
          ready: false,
          stamp: undefined,
          generation: generations.get(panelId) ?? 0,
          resetting: false,
          reading: false,
          again: false,
          forced: false,
          tick: null,
          settles: [],
          ending: null,
          subagentsAt: 0,
        }
        watches.set(panelId, watch)
        void look(panelId, watch, true)
      } else if (watch.ready) {
        listener(watch.current, null)
      }
      const own = watch
      own.listeners.add(listener)
      return () => {
        own.listeners.delete(listener)
        if (own.listeners.size === 0) stop(panelId, own)
      }
    },
    dispose() {
      offResets()
      offPanels()
      offSteps()
      offPrompts()
      for (const [panelId, watch] of [...watches]) stop(panelId, watch)
      for (const { tick } of subagentWatches.values()) if (tick) clearTimeout(tick)
      subagentWatches.clear()
    },
  }
}
