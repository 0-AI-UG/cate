import type { AgentConversationMessage, AgentFilePreview, AgentSessionLocator, AgentSubagent, UsageAgentLimits, UsageTokenTotals } from '../../contract'
import type { AgentId } from '../../contract'
import type { ConversationLog } from './conversationLog'
import type { TranscriptPosition } from '../transcripts'

export type { AgentSessionLocator }

/** Everything a CLI-specific store may use. `homeDir` belongs to the runtime's
 *  machine, where the agent CLIs keep their stores. */
export interface AgentSessionContext {
  session: AgentSessionLocator
  homeDir: string
  /** One active conversation's incremental reader, when available. */
  conversationLog?: ConversationLog
  /** Where the last title lookup stopped reading each file, so the next one
   *  reads only what was appended since. Owned by the caller. */
  titlePositions?: Map<string, TranscriptPosition>
  /** What the session's tool calls have done so far, by call, for a CLI
   *  whose hooks report it (`AgentHookSpec.toolProgress`). */
  toolProgress?: ReadonlyMap<string, unknown>
}

/** One agent CLI's own session persistence, read-only but for `relocate`. Both
 *  reads are best-effort: a missing, partial, or changing store resolves null. */
export interface AgentSessionStore {
  /** The title that CLI shows in its own session picker. */
  title(context: AgentSessionContext): Promise<string | null>
  /** The visible user/assistant turns, in conversation order. */
  conversation(context: AgentSessionContext): Promise<AgentConversationMessage[] | null>
  /** The files the conversation is read from, so a watcher can tell when it
   *  changed; empty while the session has none yet. */
  files?(context: AgentSessionContext): Promise<string[]>
  /** The agents the session started, oldest first. */
  subagents(context: AgentSessionContext): Promise<AgentSubagent[]>
  /** Where a subagent's own conversation is, read as any other. */
  subagentSession(context: AgentSessionContext, id: string): Promise<AgentSessionLocator | null>
  /** An image a message carries inside the store, by the id `conversation`
   *  gave it. */
  image(context: AgentSessionContext, id: string): Promise<AgentFilePreview | null>
  /** Identify a session from files held open by this exact CLI process. Never
   *  choose a session by cwd, recency, or a directory scan. */
  processSession?(files: string[], homeDir: string): Promise<AgentSessionLocator | null>
  /** Makes a session no process runs work in `to` from now on, through the
   *  CLI's own commands; repeating it changes nothing. For a CLI whose
   *  sessions keep their directory however they are resumed. */
  relocate?(sessionId: string, to: string, env: NodeJS.ProcessEnv): Promise<void>
  /** Where the CLI records token usage and how to read it. */
  usage: AgentUsage
}

/** One response's tokens as the CLI recorded them. */
export interface AgentUsageRecord {
  timestampMs: number
  model: string
  sessionId: string
  /** The session's working directory, which attributes it to a workspace;
   *  null when the store does not say (the record is then never counted). */
  cwd: string | null
  totals: UsageTokenTotals
  /** A cost the CLI recorded; null to price the tokens. */
  reportedCostUsd: number | null
  /** Repeats of one response share the key (the first one counts); null for
   *  a record that cannot repeat. */
  dedupeKey: string | null
}

/** Reads one transcript a line at a time. Its state is JSON, kept with the
 *  scan cache, so a transcript that grew resumes where the last scan stopped. */
export interface AgentUsageLineParser {
  /** Every line, in order; most yield nothing. */
  line(text: string): AgentUsageRecord[]
  state(): unknown
}

/** Which sessions a workspace counts, and the window asked for. */
export interface AgentUsageScope {
  sinceMs: number
  untilMs: number
  /** Whether a working directory is the workspace root or under it. */
  contains(cwd: string): Promise<boolean>
}

export type AgentUsageSource =
  /** Append-only JSONL transcripts under `root`, parsed incrementally and
   *  cached per file. `parser` resumes from a saved state, or returns null
   *  when that state is not one it wrote (the file is then parsed afresh). */
  | { kind: 'transcripts'; root(homeDir: string): string; fileName?: string; parser(file: string, state?: unknown): AgentUsageLineParser | null }
  /** A store queried for the window on every scan (null: unreadable). */
  | { kind: 'store'; location(homeDir: string): string; records(homeDir: string, sinceMs: number): Promise<AgentUsageRecord[] | null> }
  /** The CLI keeps no token counts; `note` says what it keeps instead. */
  | { kind: 'none'; location(homeDir: string): string; note(homeDir: string, scope: AgentUsageScope): Promise<string> }

export interface AgentUsage {
  source: AgentUsageSource
  /** The signed-in account's subscription windows, asked of the CLI without
   *  a prompt. Rejects with `CliMissingError` when the CLI is not installed. */
  limits?(probe: { cwd: string; env: NodeJS.ProcessEnv; now: Date }): Promise<UsageAgentLimits>
}

/** Exhaustive by design: adding a supported CLI must say where its sessions
 *  live instead of silently having no title or conversation. */
export type AgentSessionStores = Record<AgentId, AgentSessionStore>
