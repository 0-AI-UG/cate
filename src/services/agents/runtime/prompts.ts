// The prompts on their way to each panel's agent. Every
// prompt, from `cate agent send`, a client or another module, comes here: the
// runtime keeps it from the moment it is sent until the agent takes it or
// does not, so every caller sees the same state and none has to guess from
// the transcript. Prompts wait in order and go out one at a time once the
// agent can take one, whether or not the caller is still there. A taken
// prompt goes (the conversation then shows it); one typed that started no
// turn stays `failed`, and since its text may still be in the CLI's input,
// nothing more is typed until a turn starts (the person pressed Enter) or
// someone withdraws it. One the terminal refused untyped waits again and is
// tried again, also when nothing about the agent changes. One sent `now` does
// not wait for the turn: it goes before what is queued, and the turn is
// interrupted as the person would. Memory only: the agents live in this process, so
// their prompts cannot outlive it.

import { randomUUID } from 'node:crypto'
import type { AgentPrompt } from '../contract'
import type { AgentTerminals } from './core'
import type { AgentPanels } from './panels'

export interface AgentPromptsDeps {
  panels: Pick<AgentPanels, 'state' | 'subscribe'>
  terminals: Pick<AgentTerminals, 'send' | 'interrupt' | 'interruptible'>
  /** Tests: prompt ids, and how soon a refused prompt is tried again. */
  newId?: () => string
  retryMs?: number
  /** Tests: how long a turn may go on after its question was dismissed. */
  dismissedMs?: number
  /** Tests: how old a turn must be to be interrupted. */
  beganMs?: number
}

export interface AgentPrompts {
  /** The panel's prompts, oldest first. */
  of(panelId: string): AgentPrompt[]
  /** Takes a prompt: it goes out once the agent can take one, after the
   *  prompts before it. `now`: a turn is interrupted for it. */
  send(panelId: string, text: string, attachments?: readonly string[], now?: boolean): AgentPrompt
  /** Takes back a queued or failed prompt; null when there is none. */
  withdraw(panelId: string, promptId: string): { prompt: string; attachments: string[] } | null
  /** A prompt is being typed, or a turn is being stopped for one: its turn
   *  follows. */
  onItsWay(panelId: string): boolean
  /** A panel's prompts changed. */
  onChange(listener: (panelId: string) => void): () => void
  dispose(): void
}

const RETRY_MS = 1_000
/** An interrupt at a question can end the question alone (Pi's extensions). */
const DISMISSED_MS = 1_500
/** A CLI says that a turn starts before it runs it: Claude takes an interrupt
 *  in between without ever saying that the turn ended. */
const BEGAN_MS = 1_000

export function createAgentPrompts(deps: AgentPromptsDeps): AgentPrompts {
  const { panels, terminals } = deps
  const newId = deps.newId ?? randomUUID
  const prompts = new Map<string, AgentPrompt[]>()
  const listeners = new Set<(panelId: string) => void>()
  const retries = new Set<ReturnType<typeof setTimeout>>()
  /** The prompt each panel's agent was last interrupted for: once for each, as
   *  a second Ctrl-C or Esc at the CLI's prompt quits it or opens a menu. */
  const interruptedFor = new Map<string, string>()
  /** When each panel's agent went to work. */
  const beganAt = new Map<string, number>()
  const later = (run: () => void, ms: number): void => {
    const timer = setTimeout(() => { retries.delete(timer); run() }, ms)
    timer.unref?.()
    retries.add(timer)
  }

  const of = (panelId: string): AgentPrompt[] => prompts.get(panelId) ?? []
  const set = (panelId: string, next: AgentPrompt[]): void => {
    if (next.length) prompts.set(panelId, next)
    else { prompts.delete(panelId); interruptedFor.delete(panelId) }
    for (const listener of [...listeners]) {
      try { listener(panelId) } catch { /* a subscriber must not break the others */ }
    }
  }
  /** Replaces the prompt with `next` where it is (null: removes it). */
  const replace = (panelId: string, id: string, next: AgentPrompt | null): void =>
    set(panelId, of(panelId).flatMap((prompt) => prompt.id !== id ? [prompt] : next ? [next] : []))

  /** Types the first queued prompt when the agent can take one, nothing is
   *  on its way and no failed prompt may still sit in the input. */
  const flush = (panelId: string): void => {
    const next = nextOf(panelId)
    if (!next) return
    if (panels.state(panelId)?.canReceivePrompt) void deliver(panelId, next)
    else if (next.now && interruptedFor.get(panelId) !== next.id) interruptFor(panelId, next.id)
  }
  const nextOf = (panelId: string): AgentPrompt | undefined => {
    const all = of(panelId)
    return all.every((prompt) => prompt.state === 'queued') ? all[0] : undefined
  }

  const interruptFor = (panelId: string, promptId: string): void => {
    const stops = terminals.interruptible(panelId)
    if (!stops) return
    const young = (beganAt.get(panelId) ?? 0) + (deps.beganMs ?? BEGAN_MS) - Date.now()
    if (young > 0) { later(() => flush(panelId), young); return }
    interruptedFor.set(panelId, promptId)
    // One that does not stop ends its turn by itself: the prompt goes then.
    void terminals.interrupt(panelId).catch(() => {})
    // The turn may go on without its question, or ask the next one.
    if (stops === 'question') {
      later(() => { if (nextOf(panelId)?.id === promptId) interruptFor(panelId, promptId) }, deps.dismissedMs ?? DISMISSED_MS)
    }
  }

  const deliver = async (panelId: string, prompt: AgentPrompt): Promise<void> => {
    const { id, text, attachments } = prompt
    replace(panelId, id, { ...prompt, state: 'sending' })
    // An interrupted CLI may have put a prompt back in its input (one a person
    // typed, or one it had not answered yet): this one goes on its own line
    // after it. A command must stay first.
    const after = interruptedFor.get(panelId) === id && text.trim() !== '' && !text.trimStart().startsWith('/')
    const result = await terminals.send(panelId, after ? `\n${text}` : text, attachments)
      .catch(() => ({ ok: false as const, error: 'agent-panel-unavailable', typed: undefined }))
    if (!of(panelId).some((other) => other.id === id)) return
    // Taken: gone. Typed with no turn: failed. Refused before it was typed
    // (the agent got busy again): it waits again, first in line.
    replace(panelId, id, result.ok ? null
      : result.typed ? { ...prompt, state: 'failed', error: result.error }
      : { ...prompt, state: 'queued' })
    if (result.ok) flush(panelId)
    else if (!result.typed) {
      // The agent may have been ready again before the prompt was: no change
      // would come to send it.
      later(() => flush(panelId), deps.retryMs ?? RETRY_MS)
    }
  }

  const off = panels.subscribe((change) => {
    for (const [panelId, state] of Object.entries(change)) {
      if (state?.status !== 'running') beganAt.delete(panelId)
      else if (!beganAt.has(panelId)) beganAt.set(panelId, Date.now())
      if (!prompts.has(panelId)) continue
      // No agent any more: nothing can take its prompts.
      if (!state) { set(panelId, []); continue }
      // A turn started: what sat in the input went with it.
      if (state.status === 'running' && of(panelId).some((prompt) => prompt.state === 'failed')) {
        set(panelId, of(panelId).filter((prompt) => prompt.state !== 'failed'))
      }
      flush(panelId)
    }
  })

  return {
    of,
    send(panelId, text, attachments = [], now = false) {
      const prompt: AgentPrompt = { id: newId(), text, attachments: [...attachments], state: 'queued', ...(now ? { now: true } : {}) }
      const all = of(panelId)
      // Without a turn to stop nothing overtakes: an agent that starts still
      // gets its first prompt first.
      const behind = now && terminals.interruptible(panelId) ? all.findIndex((other) => other.state === 'queued' && !other.now) : -1
      set(panelId, all.toSpliced(behind < 0 ? all.length : behind, 0, prompt))
      flush(panelId)
      return of(panelId).find((other) => other.id === prompt.id) ?? prompt
    },
    withdraw(panelId, promptId) {
      const prompt = of(panelId).find((other) => other.id === promptId && other.state !== 'sending')
      if (!prompt) return null
      replace(panelId, promptId, null)
      flush(panelId)
      return { prompt: prompt.text, attachments: prompt.attachments }
    },
    onItsWay(panelId) {
      return of(panelId).some((prompt) => prompt.state === 'sending') || (!!nextOf(panelId) && interruptedFor.get(panelId) === nextOf(panelId)?.id)
    },
    onChange(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    dispose() {
      off()
      for (const retry of retries) clearTimeout(retry)
      prompts.clear()
    },
  }
}
