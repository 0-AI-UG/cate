// Prompt context from relations: what a panel's agent is told about the panels
// connected to it, compiled at the last moment so relation edits made right
// before a submit are honored.

import { connectedPanelIds, panelReference, relationContextMode, type RelationContextMode, type RelationRoleOf } from '@workspace/relations/contract'
import type { PanelRecord, PanelRelation } from '@workspace/document/contract'

/** The document as the agents service reads and writes it. */
export interface AgentsDocument {
  panel(panelId: string): PanelRecord | undefined
  panels(): Iterable<PanelRecord>
  relations(): Iterable<PanelRelation>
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
  /** Flushes editors connected to the panel so the agent reads what is on
   *  screen (connected editors, workspace/relations runtime). */
  flushConnected?(panelId: string): Promise<void>
}

export interface PromptContext {
  /** The armed context for the panel's next prompt, or null. */
  peek(panelId: string): string | null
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

export function createPromptContext(deps: PromptContextDeps): PromptContext {
  const delivered = new Map<string, string>()
  const peek = (panelId: string): string | null => {
    if (!deps.relationsEnabled()) return null
    const record = deps.document.panel(panelId)
    if (!record || relationContextMode(record.fields) === 'off') return null
    if (!deps.relationRole(record.type)?.execution) return null
    const ids = connectedPanelIds(panelId, deps.document.relations()).sort()
    const references = ids.flatMap((id) => {
      const connected = deps.document.panel(id)
      return connected ? [`- ${panelReference(connected, deps.relationRole)}`] : []
    })
    if (!references.length && !delivered.has(panelId)) return null
    const text = [
      '<cate-connected-panels>',
      ...(references.length ? references : ['No panels are connected.']),
      '</cate-connected-panels>',
    ].join('\n')
    return relationContextMode(record.fields) === 'auto' && delivered.get(panelId) === text ? null : text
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
