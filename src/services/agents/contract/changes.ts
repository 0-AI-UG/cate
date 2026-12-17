import type { AgentId } from './registry'
import type { GitDiffHunk, GitCommitSummary } from '@workspace/repository/contract'

/** Agent identity owns a change. A panel is only a place that displayed it:
 *  `panelIds` are the panels that showed the agent session, resolved by the
 *  agents service (consumers never see terminals or threads). */
export interface AgentChangeRecord {
  id: string
  agentId: AgentId
  sessionId: string
  turnId: string
  /** The tool the edit was made in; absent when the agent's whole turn was
   *  the span. */
  tool?: string
  panelIds: string[]
  /** Source titles captured with the edit, so closed panels stay identifiable. */
  panelTitles?: Record<string, string>
  /** PR checkout associated with this edit at capture, not current commit membership. */
  prNumber?: number
  cwd: string
  createdAt: string
  files: AgentChangedFile[]
}

export interface AgentChangedFile {
  commit?: GitCommitSummary
  /** True only when the reported edit is represented in the working tree. */
  uncommitted?: boolean
  path: string
  oldPath?: string
  patch?: string
  hunks: GitDiffHunk[]
  additions: number
  deletions: number
  /** Fragments do not claim absolute file line numbers or a complete patch. */
  coverage: 'patch' | 'fragment' | 'unavailable'
  /** Written while another agent's span was open too, so it is recorded for
   *  each of them. */
  ambiguous?: true
}

/** Lines added and removed, summed over files. */
export interface ChangedLines {
  additions: number
  deletions: number
}

/** The lines each panel's agent changed: the sum over the recorded edits that
 *  panel showed, the same records the agent changes review opens for it.
 *  Panels without lines are left out. */
export function changedLinesByPanel(records: readonly AgentChangeRecord[]): Record<string, ChangedLines> {
  const out: Record<string, ChangedLines> = {}
  for (const record of records) {
    let additions = 0
    let deletions = 0
    for (const file of record.files) { additions += file.additions; deletions += file.deletions }
    if (additions === 0 && deletions === 0) continue
    for (const panelId of record.panelIds) {
      const total = out[panelId] ??= { additions: 0, deletions: 0 }
      total.additions += additions
      total.deletions += deletions
    }
  }
  return out
}

export interface AgentChangesFilter {
  agentId?: AgentId
  panelId?: string
  sessionId?: string
  turnId?: string
}

/** An unchanged revision omits records so idle polling stays small. */
export interface AgentChangesSnapshot {
  revision: string
  records?: AgentChangeRecord[]
}

export function filterAgentChanges(records: readonly AgentChangeRecord[], filter: AgentChangesFilter): AgentChangeRecord[] {
  return records.filter((r) =>
    (!filter.agentId || r.agentId === filter.agentId)
    && (!filter.panelId || r.panelIds.includes(filter.panelId))
    && (!filter.sessionId || r.sessionId === filter.sessionId)
    && (!filter.turnId || r.turnId === filter.turnId),
  )
}
