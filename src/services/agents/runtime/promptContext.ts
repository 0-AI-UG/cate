// Prompt context (architecture 9.7, 10.3): what flows to a panel's agent with
// its prompts. Every note and panel whose context reaches the panel gives its
// content, every terminal the panel's own context reaches is named with how
// to hand it work, and an automatic prompt takes only what is new since the
// last one. Compiled at the last moment, so edits made right before a submit
// count.

import { contextFlow, panelReference, relationContextMode, type FlowContent, type FlowEnd, type RelationContextMode, type RelationRoleOf } from '@workspace/relations/contract'
import { panelEnd, relationEndKey, type CanvasNote, type PanelRecord, type Relation } from '@workspace/document/contract'
import type { AgentConversationMessage } from '../contract'

/** The document as the agents service reads and writes it. */
export interface AgentsDocument {
  panel(panelId: string): PanelRecord | undefined
  panels(): Iterable<PanelRecord>
  relations(): Iterable<Relation>
  note(noteId: string): Pick<CanvasNote, 'text' | 'author'> | null
  /** Absolute checkout path of a worktree, if it is known. */
  worktreePath(worktreeId: string): string | undefined
  setRelationContextMode(panelId: string, mode: RelationContextMode): void
  /** The agent's own session title, shown until the user renames the panel. */
  setTitleFromAgent(panelId: string, title: string): void
  onChange(listener: () => void): () => void
}

export interface PromptContextDeps {
  document: AgentsDocument
  /** `panelRelationsEnabled`. */
  relationsEnabled(): boolean
  /** Each panel type's relation role (its definition's `relation` hook). */
  relationRole: RelationRoleOf
  /** What a panel shows, from its session (`PanelSession.flowContent`). */
  panelContent(panelId: string): Promise<FlowContent | null>
  /** The agent running in a panel, or null. */
  agent(panelId: string): { name: string; conversation(): Promise<readonly AgentConversationMessage[] | null> } | null
  /** Flushes editors connected to the panel so the agent reads what is on
   *  screen (connected editors, workspace/relations runtime). */
  flushConnected?(panelId: string): Promise<void>
}

export interface PromptContext {
  /** Context goes with the panel's next prompt, as far as the document tells:
   *  what an agent said or a terminal printed since is only read when the
   *  prompt goes. */
  pending(panelId: string): boolean
  /** Everything that flows to the panel, whatever its mode and what was
   *  delivered; null when nothing does. */
  preview(panelId: string): Promise<string | null>
  /** The context of a prompt being submitted, or null. Disarms `once`. */
  consume(panelId: string): Promise<string | null>
  /** A conversation boundary invalidates automatic delivery, not the user policy. */
  reset(panelId: string): void
  /** Flush connected editors so the agent reads what is on screen. */
  flush(panelId: string): Promise<void>
  /** When context last went with the panel's prompt (epoch ms). */
  sentAt(panelId: string): number | undefined
  onSent(listener: (panelId: string) => void): () => void
}

/** Claude Code takes 10,000 characters from a hook and replaces more with a
 *  file; the rest is for the frame and attachments. */
const CONTENT_LIMIT = 8_000
/** The agents' hooks wait 3 s for their context. */
const CONTENT_TIMEOUT_MS = 2_000

const INTRO = 'Context flowing to you from the canvas. Notes are instructions from the people working there; everything else is reference material.'

/** One thing that flows to the panel, or one its context flows to. */
interface Item {
  heading: string
  /** What the document says of it, to tell a change without its content. */
  mark: string
  /** Its content in the order it grew; only parts not delivered yet are
   *  sent again. */
  parts: readonly string[]
  keep: FlowContent['keep']
  /** The command that reads all of it. */
  rest?: string
}

/** An item before its content is read: without `load` it only has its mark. */
interface FlowItem { mark: string; load(): Promise<Item> }

type Delivered = Map<string, Pick<Item, 'heading' | 'mark' | 'parts'>>

/** The parts after those already delivered, or null when nothing is new. */
function newParts(item: Item, before: Pick<Item, 'mark' | 'parts'> | undefined): readonly string[] | null {
  if (!before) return item.parts
  const same = item.parts.findIndex((part, i) => part !== before.parts[i])
  if (same !== -1) return item.parts.slice(same)
  return item.mark === before.mark ? null : []
}

/** Divides the limit evenly; what a short text leaves goes to longer ones. */
function shares(lengths: readonly number[]): number[] {
  const out = lengths.map(() => 0)
  let left = CONTENT_LIMIT
  const shortestFirst = lengths.map((_, i) => i).sort((a, b) => lengths[a] - lengths[b])
  shortestFirst.forEach((index, i) => {
    out[index] = Math.min(lengths[index], Math.floor(left / (lengths.length - i)))
    left -= out[index]
  })
  return out
}

function cut(text: string, limit: number, { keep, rest }: Item): string {
  if (text.length <= limit) return text
  const note = `[cut${rest ? `, read all of it with: ${rest}` : ''}]`
  return keep === 'end' ? `${note}\n${text.slice(text.length - limit)}` : `${text.slice(0, limit)}\n${note}`
}

/** Resolves null when `work` fails or takes too long. */
function inTime<T>(work: Promise<T>): Promise<T | null> {
  let timer: ReturnType<typeof setTimeout>
  return Promise.race([
    work.catch(() => null),
    new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), CONTENT_TIMEOUT_MS) }),
  ]).finally(() => clearTimeout(timer))
}

export function createPromptContext(deps: PromptContextDeps): PromptContext {
  const delivered = new Map<string, Delivered>()
  const sent = new Map<string, number>()
  const sentListeners = new Set<(panelId: string) => void>()
  const modeOf = (panelId: string): RelationContextMode => relationContextMode(deps.document.panel(panelId)?.fields ?? {})

  const panelItem = async (panel: PanelRecord): Promise<Pick<Item, 'heading' | 'parts' | 'keep' | 'rest'>> => {
    const reference = panelReference(panel, deps.relationRole)
    const agent = deps.agent(panel.id)
    const messages = agent && await inTime(agent.conversation())
    if (messages?.length) {
      return {
        heading: `From ${agent!.name} in ${reference}, its conversation:`,
        parts: messages.map(({ role, text }) => `${role === 'user' ? 'User' : agent!.name}: ${text}`),
        keep: 'end',
        rest: `cate agent read ${panel.id}`,
      }
    }
    const content = await inTime(deps.panelContent(panel.id))
    return content?.text
      ? { heading: `From ${reference}, ${content.shows}:`, parts: [content.text], keep: content.keep, rest: content.rest }
      : { heading: `From ${reference}`, parts: [], keep: 'start' }
  }

  /** What flows from one end; null for a panel that is gone and for an empty
   *  note. */
  const sourceOf = (end: FlowEnd['end']): FlowItem | null => {
    switch (end.kind) {
      case 'note': {
        const note = deps.document.note(end.id)
        if (!note?.text.trim()) return null
        const heading = `From a note${note.author ? ` by ${note.author}` : ''}:`
        return { mark: note.text, load: async () => ({ heading, mark: note.text, parts: [note.text.trim()], keep: 'start', rest: 'cate canvas note list' }) }
      }
      case 'panel': {
        const panel = deps.document.panel(end.id)
        if (!panel) return null
        // A title alone is no news: agents retitle their panels all the time.
        const mark = deps.relationRole(panel.type)?.referenceDetail?.(panel) ?? ''
        return { mark, load: async () => ({ mark, ...await panelItem(panel) }) }
      }
    }
  }

  /** Everything that flows to the panel and where its own context goes, by
   *  end. */
  const itemsOf = (panelId: string): Map<string, FlowItem> => {
    const items = new Map<string, FlowItem>()
    if (!deps.relationsEnabled() || !deps.document.panel(panelId)) return items
    const relations = [...deps.document.relations()]
    for (const { end } of contextFlow(panelEnd(panelId), relations, 'in').ends) {
      const source = sourceOf(end)
      if (source) items.set(`from ${relationEndKey(end)}`, source)
    }
    for (const { end } of contextFlow(panelEnd(panelId), relations, 'out').ends) {
      const panel = end.kind === 'panel' ? deps.document.panel(end.id) : undefined
      if (!panel) continue
      items.set(`to ${relationEndKey(end)}`, {
        mark: '',
        load: async () => {
          const agent = deps.agent(panel.id)
          return {
            heading: `Your context flows to: ${panelReference(panel, deps.relationRole)}`,
            mark: '',
            parts: [agent
              ? `${agent.name} runs there. Hand work to it with: cate agent send ${panel.id} "<what to do>"`
              : `No agent runs there. Start one with: cate agent start --panel ${panel.id} "<what to do>"`],
            keep: 'start',
          }
        },
      })
    }
    return items
  }

  /** The context block of what is new since `before`, and what the panel has
   *  then been given. */
  const compile = async (panelId: string, before: Delivered): Promise<{ text: string | null; after: Delivered }> => {
    const items = await Promise.all([...itemsOf(panelId)].map(async ([key, item]) => [key, await item.load()] as const))
    const after: Delivered = new Map(items)
    const news = items.flatMap(([key, item]) => {
      const parts = newParts(item, before.get(key))
      return parts ? [{ item, text: parts.join('\n\n') }] : []
    })
    const limits = shares(news.map(({ text }) => text.length))
    const blocks = [
      ...news.map(({ item, text }, i) => [item.heading, ...(text ? [cut(text, limits[i], item)] : [])].join('\n')),
      ...[...before].filter(([key]) => !after.has(key)).map(([, { heading }]) => `No longer connected: ${heading.replace(/:$/, '')}`),
    ]
    if (!blocks.length) return { text: null, after }
    // Nothing a page or a program printed ends the block early.
    const body = [INTRO, ...blocks].join('\n\n').replaceAll('</cate-context', '<\\/cate-context')
    return { text: `<cate-context>\n${body}\n</cate-context>`, after }
  }

  const deliveredTo = (panelId: string): Delivered => delivered.get(panelId) ?? new Map()

  return {
    pending(panelId) {
      const mode = modeOf(panelId)
      if (mode === 'off') return false
      const items = itemsOf(panelId)
      if (mode !== 'auto') return items.size > 0
      const before = deliveredTo(panelId)
      return [...items].some(([key, { mark }]) => before.get(key)?.mark !== mark) || [...before.keys()].some((key) => !items.has(key))
    },
    preview: async (panelId) => (await compile(panelId, new Map())).text,
    async consume(panelId) {
      const mode = modeOf(panelId)
      if (mode === 'off') return null
      const before = deliveredTo(panelId)
      delivered.set(panelId, before)
      const { text, after } = await compile(panelId, mode === 'auto' ? before : new Map())
      // A conversation that was reset meanwhile has been given nothing.
      if (delivered.get(panelId) === before) delivered.set(panelId, after)
      if (text === null) return null
      if (mode === 'once') deps.document.setRelationContextMode(panelId, 'off')
      sent.set(panelId, Date.now())
      for (const listener of [...sentListeners]) listener(panelId)
      return text
    },
    reset: (panelId) => { delivered.delete(panelId); sent.delete(panelId) },
    sentAt: (panelId) => sent.get(panelId),
    onSent(listener) {
      sentListeners.add(listener)
      return () => { sentListeners.delete(listener) }
    },
    async flush(panelId) {
      await deps.flushConnected?.(panelId)
    },
  }
}
