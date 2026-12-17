// Prompt context: what a panel's agent is told about the panels its relations
// lead to (the relation graph from it, up to and including the next execution
// panels) and the notes of the canvas areas it sits in, compiled at the last
// moment so edits made right before a submit are honored.

import { panelReference, relationContextMode, relationGraph, relationGraphPanels, type RelationContextMode, type RelationGraphNode, type RelationRoleOf } from '@workspace/relations/contract'
import type { PanelRecord, PanelRelation } from '@workspace/document/contract'

/** The document as the agents service reads and writes it. */
export interface AgentsDocument {
  panel(panelId: string): PanelRecord | undefined
  panels(): Iterable<PanelRecord>
  relations(): Iterable<PanelRelation>
  /** The notes of the areas the panel sits in, outermost area first. */
  areaNotes(panelId: string): AreaNotes[]
  /** Absolute checkout path of a worktree, if it is known. */
  worktreePath(worktreeId: string): string | undefined
  setRelationContextMode(panelId: string, mode: RelationContextMode): void
  /** The agent's own session title, shown until the user renames the panel. */
  setTitleFromAgent(panelId: string, title: string): void
  onChange(listener: () => void): () => void
}

export interface AreaNotes {
  title: string
  notes: { text: string; author?: string }[]
}

export interface PromptContextDeps {
  document: AgentsDocument
  /** `panelRelationsEnabled`. */
  relationsEnabled(): boolean
  /** Each panel type's relation role (its definition's `relation` hook). */
  relationRole: RelationRoleOf
  /** Flushes editors connected to the panel so the agent reads what is on
   *  screen (connected editors, workspace/relations runtime). */
  flushConnected?(panelId: string): Promise<void>
}

export interface PromptContext {
  /** The armed context for the panel's next prompt, or null. */
  peek(panelId: string): string | null
  /** The context the panel's relation graph and area notes make, armed or
   *  not (its mode and what was delivered aside); null when there is none. */
  preview(panelId: string): string | null
  /** The armed context, disarming a `once` context. Called at a real prompt
   *  submit boundary so short follow-ups do not pay for it again. */
  consume(panelId: string): string | null
  /** A conversation boundary invalidates automatic delivery, not the user policy. */
  reset(panelId: string): void
  /** Flush connected editors so the agent reads what is on screen. */
  flush(panelId: string): Promise<void>
  /** When context last went with the panel's prompt (epoch ms). */
  sentAt(panelId: string): number | undefined
  onSent(listener: (panelId: string) => void): () => void
}

const AREA_NOTE = 'Notes on the canvas areas your panel is in, outermost area first. They are instructions and context from the people and agents working there.'
const GRAPH_NOTE = 'Panels connected from your panel. A nested panel is connected from the panel above it.'
/** How to work with a connected panel that runs agents. */
const EXECUTION_NOTE = 'To work with a connected terminal: cate agent list shows the agents running; prompt one with cate agent send <panel>, start one in an idle terminal with cate agent start --panel <panel> <prompt>.'

/** The graph as a nested list, one panel reference per line. */
function graphLines(nodes: readonly RelationGraphNode[], roleOf: RelationRoleOf, depth = 0): string[] {
  return nodes.flatMap((node) => [
    `${'  '.repeat(depth)}- ${panelReference(node.panel, roleOf)}${node.repeat ? ' (listed above)' : ''}`,
    ...graphLines(node.next, roleOf, depth + 1),
  ])
}

/** Area notes as a list under each area's title; a note's later lines are
 *  indented under its bullet. */
function areaLines(areas: readonly AreaNotes[]): string[] {
  return areas.flatMap((area) => [
    `Area "${area.title || 'Untitled'}":`,
    ...area.notes.map((note) => {
      const [first, ...rest] = note.text.trim().split('\n')
      return [`- ${note.author ? `(${note.author}) ` : ''}${first}`, ...rest.map((line) => `  ${line}`)].join('\n')
    }),
  ])
}

export function createPromptContext(deps: PromptContextDeps): PromptContext {
  const delivered = new Map<string, string>()
  /** The context the panel's graph and areas make, whatever its mode and
   *  delivery. Once something was delivered, an empty context still says so,
   *  so the agent learns that connections and notes went away. */
  const compile = (panelId: string): string | null => {
    const graph = deps.relationsEnabled()
      ? relationGraph(panelId, deps.document.relations(), (id) => deps.document.panel(id), deps.relationRole)
      : []
    const references = graphLines(graph, deps.relationRole)
    const areas = deps.document.areaNotes(panelId)
    if (!references.length && !areas.length && !delivered.has(panelId)) return null
    const execution = relationGraphPanels(graph).some((panel) => deps.relationRole(panel.type)?.execution)
    const parts: string[] = []
    if (references.length || !areas.length) {
      parts.push(
        '<cate-connected-panels>',
        ...(references.length ? [GRAPH_NOTE, ...references] : ['No panels are connected.']),
        ...(execution ? [EXECUTION_NOTE] : []),
        '</cate-connected-panels>',
      )
    }
    if (areas.length) parts.push('<cate-area-notes>', AREA_NOTE, ...areaLines(areas), '</cate-area-notes>')
    return parts.join('\n')
  }
  const peek = (panelId: string): string | null => {
    const record = deps.document.panel(panelId)
    if (!record || relationContextMode(record.fields) === 'off') return null
    const text = compile(panelId)
    return text !== null && relationContextMode(record.fields) === 'auto' && delivered.get(panelId) === text ? null : text
  }
  const sent = new Map<string, number>()
  const sentListeners = new Set<(panelId: string) => void>()
  const consume = (panelId: string): string | null => {
    const context = peek(panelId)
    if (!context) return null
    delivered.set(panelId, context)
    const record = deps.document.panel(panelId)
    if (record && relationContextMode(record.fields) === 'once') {
      deps.document.setRelationContextMode(panelId, 'off')
    }
    sent.set(panelId, Date.now())
    for (const listener of [...sentListeners]) listener(panelId)
    return context
  }
  return {
    peek,
    preview: compile,
    consume,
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
