// Agent hook declarations: the per-CLI specs that turn each agent CLI's
// hook, extension or plugin surface into one normalized event stream. Each
// entry says how hooks are injected (workspace files plus PTY env), how a raw payload normalizes into an AgentHookEvent, which
// tool call it reports starting and completing (the spans change capture
// attributes writes to), and how a user interrupt
// ends a turn. Raw payloads are read here and nowhere else.
//
// The injection and payload contracts are pinned live against the installed
// CLIs by the agent hook contract suite; the shapes here follow it. Pure.

import type { AgentId } from './registry'
import type { AgentApprovalDetection, AgentApprovalMode } from './approvalModes'
import { toolRequest } from './tools'

// ---------------------------------------------------------------------------
// Env contract — planted on every PTY by the daemon; echoed back by hooks
// (hook handlers inherit the PTY env, which is the terminal↔event correlation).
// ---------------------------------------------------------------------------

export const CATE_HOOK_ENDPOINT_ENV = 'CATE_HOOK_ENDPOINT'
export const CATE_HOOK_TOKEN_ENV = 'CATE_HOOK_TOKEN'
export const CATE_TERMINAL_ID_ENV = 'CATE_TERMINAL_ID'

// ---------------------------------------------------------------------------
// The one normalized event
// ---------------------------------------------------------------------------

export type AgentHookEventKind =
  | 'session-start'
  | 'session-end'
  /** Cate resolved the CLI's own persisted chat title for this session. This
   *  is transported on the hook stream because it has the same terminal +
   *  session identity, but it is metadata rather than a hook lifecycle edge. */
  | 'session-title'
  | 'turn-start'
  | 'turn-end'
  /** A permission decision is in progress; it may be resolved automatically.
   *  This is NOT evidence that a human needs to respond. */
  | 'permission-check'
  /** The CLI confirmed that a human permission prompt is waiting. */
  | 'permission-wait'
  /** An idempotent "the turn is running" re-assertion. OpenCode emits it when
   *  a permission reply arrives; other CLIs emit it after a tool completes.
   *  Claude/Codex do not hook the actual approval reply, so
   *  runtime PTY input supplies that earlier resume edge. */
  | 'turn-resume'
  /** What the agent is doing changed (`tool`, `compacting`, `error`), with no edge of the turn itself. */
  | 'activity'
  /** Runtime-observed Esc or Ctrl-C: cancels what no hook reports the end of
   *  (Claude's compaction). */
  | 'input-cancel'
  /** Runtime-observed PTY Enter, ordered with hooks rather than guessed in
   *  the status machine. Carries no typed text. */
  | 'input-submit'

export interface AgentHookEvent {
  /** The pty id whose env the hook echoed back (CATE_TERMINAL_ID). */
  terminalId: string
  agentId: AgentId
  kind: AgentHookEventKind
  /** The CLI's own session/conversation id, or null when the event doesn't
   *  carry one (e.g. a malformed payload field). */
  sessionId: string | null
  /** The CLI's turn id when available. End events are correlated against this
   *  so a late end from an interrupted turn cannot idle its replacement. */
  turnId?: string
  /** The cwd the CLI reports for the session (its store join key), when the
   *  payload carries one. */
  cwd?: string
  /** The transcript / rollout / session file backing the session, when the
   *  payload carries one. */
  transcriptPath?: string
  /** Active session-tree entry, when the CLI exposes branching. */
  leafId?: string | null
  /** The CLI explicitly cleared/replaced the visible conversation, including
   *  same-session tree navigation. Normalized only by its adapter. */
  conversationReset?: true
  /** Present only for session-title events. */
  title?: string
  /** permission-check only: the CLI's resolved approval config, read on the
   *  runtime's machine (the fallback for an ambiguous check). */
  approvalMode?: AgentApprovalMode
  /** permission-check / permission-wait only: what the agent asks to do, when the CLI says. */
  permission?: string
  /** turn-end only: a user interrupt. Completion is silent. */
  interrupted?: true
  /** turn-end only: neither a completion nor an interrupt (a dialog of the
   *  CLI's own closed). Silent. */
  silent?: true
  /** turn-start only: the CLI started the turn itself (background work
   *  ended), so no prompt anyone sent was taken. */
  automatic?: true
  /** The agent it is about, one this one started: its asking and its end say
   *  nothing about the turn. */
  subagent?: { id: string; started?: true; done?: true }
  /** A tool call that started, or with `done` ended. */
  tool?: AgentHookTool
  /** turn-end only: all that still runs in the background, when the CLI says. */
  background?: AgentHookBackground[]
  /** Background work that ended, by its ids. */
  backgroundEnded?: string[]
  /** turn-end only: commands the CLI did not report the end of run on in the
   *  background (their end is read by `endedCalls`). */
  commandsRunOn?: true
  /** Compaction of the context started, or ended. */
  compacting?: boolean
  /** A compaction failed, with the CLI's words; nothing for an agent that is
   *  not compacting. */
  compactionError?: string
  /** The turn failed, in the CLI's words. */
  error?: string
  /** The raw payload as posted by the bridge, for consumers that need
   *  per-CLI detail (e.g. codex's turn_id / tool_input on permission-wait). */
  raw: Record<string, unknown>
}

export interface AgentHookTool {
  /** The CLI's id for the call. */
  id: string
  name: string
  input?: unknown
  done?: true
  /** With `done`: the call returned, its work runs on under this id. */
  background?: { id: string; agent?: true }
}

/** Work an agent left running: a command, or an agent it started. */
export interface AgentHookBackground {
  id: string
  agent?: true
  /** What a command runs, as a tool's input. */
  input?: unknown
}

/** A tool call as a chat follows it, from any CLI: it starts, may go on in the
 *  background, and ends. */
export interface AgentToolUse {
  phase: 'start' | 'background' | 'end'
  /** The CLI's id for the call; absent when only `task` says which. */
  callId?: string
  /** The background work it became. */
  task?: string
  name?: string
  input?: unknown
  /** The raw result, and what it reads as. */
  result?: unknown
  output?: string
  failed?: true
  cwd?: string
  /** The agent that made the call, when one the panel's agent started did. */
  subagentId?: string
  /** When it started, when the CLI says (ISO). */
  at?: string
}

/** One tool call, as a hook payload reports it starting or having run: the
 *  span change capture attributes writes to, and the step an agent chat
 *  shows. Each agent's spec maps its own payload spelling onto this,
 *  so nothing downstream reads raw CLI payloads. */
export interface AgentToolCall {
  sessionId: string | null
  turnId?: string
  name: string
  input: unknown
  output: unknown
  /** The CLI's id for this call; a retried post of the same call dedupes on it. */
  callId?: string
  /** Where the tool ran, when the payload says and no lifecycle event does. */
  cwd?: string
  /** The CLI said it failed (not every CLI can tell a failed command). */
  failed?: true
}

export type NormalizedHookFields = Pick<AgentHookEvent, 'kind' | 'sessionId'> &
  Partial<Pick<AgentHookEvent, 'cwd' | 'transcriptPath' | 'leafId' | 'permission' | 'interrupted' | 'silent' | 'conversationReset'
    | 'tool' | 'compacting' | 'compactionError' | 'error' | 'turnId' | 'automatic' | 'subagent' | 'background' | 'backgroundEnded' | 'commandsRunOn'>>

// ---------------------------------------------------------------------------
// Injection declarations
// ---------------------------------------------------------------------------

/** Paths the daemon materialized for one agent's injection; every builder is a
 *  pure function of this. */
export interface HookInjectionContext {
  /** Absolute path of this agent's bridge executable — a dependency-free
   *  command that forwards one stdin-JSON hook payload to the daemon. The
   *  path is STABLE across daemon restarts (it lands in repo-scoped hook
   *  files, and codex additionally keys its persisted hook trust on it). */
  bridgeCommand: string
}

/** Result of a projectFile's `strip`: leave it (null), delete an owned file,
 *  or rewrite a shared file without our entries. */
export type AgentHookStrip = null | { delete: true } | { content: string }

/** Live per-agent injection state for one workspace, for the Settings UI.
 *  Produced by the workspace's runtime; clients import only the type. */
export type AgentHookTrust = 'trusted' | 'approval-required' | 'unknown'

export interface AgentHookAgentState {
  agentId: AgentId
  displayName: string
  /** The agent's own config folder (.claude, .codex, …) exists in the repo. */
  folderPresent: boolean
  /** A repo hook file carrying Cate's marker is present (we've injected here). */
  injected: boolean
  /** CLI-owned hook trust, separate from installation and tool approvals. */
  hookTrust?: AgentHookTrust
  /** How this CLI's permission requests are told apart. */
  approvalDetection?: AgentApprovalDetection
}

export interface AgentHookSpec {
  /** The end of a turn, read from what the CLI appended to its transcript
   *  since the turn (or compaction) `turnId` started at `since` (epoch ms):
   *  some ends have no hook, and a hook's post can be lost. A hook that does
   *  report it comes first or changes nothing. Empty: it just finished. */
  unreportedEnd?(appended: string, turnId: string | undefined, since: number): { error?: string; interrupted?: true } | null
  /** Commands that ended, read from what the CLI appended to its transcript:
   *  for a CLI whose hooks do not say how a command ended, or that one left in
   *  the background did. */
  endedCalls?(appended: string): AgentToolUse[]
  /** The CLI's hooks report it at its prompt as it opens. One that sends none
   *  until its first prompt counts as at its prompt once booted (the status
   *  machine's AGENT_BOOT_MS). */
  reportsAtLaunch: boolean
  /**
   * Workspace-scoped hook files (claude's .claude/settings.local.json,
   * codex's .codex/hooks.json, and opencode's .opencode/plugin/cate-hook.js)
   * are the ONLY injection channel:
   * every agent is reached this way, so every agent gets the same tri-state.
   * `build`
   * returns the file's new content given the existing one, or null to leave
   * the file untouched. Update policy is per-file: a SHARED file (claude's
   * settings, which also carries user config; codex's hooks.json, where users
   * may keep their own hooks) is merged — our entries (marked by the
   * CATE_HOOK_MARKER) are replaced/refreshed, every user entry is preserved,
   * an unparseable file is left alone; a file Cate owns outright is rewritten whenever its
   * content differs.
   */
  projectFiles?: Array<{
    relPath: string
    build(existing: string | null, ctx: HookInjectionContext): string | null
    /**
     * Inverse of `build` for the 'off' mode: remove Cate's entries from the
     * existing file. Returns null to leave it untouched (nothing of ours is
     * present), `{ delete: true }` to remove a file Cate owns outright,
     * or `{ content }` to rewrite a SHARED file with only our
     * entries stripped (every user entry preserved). Absent → 'off' cannot
     * reclaim this file, so it is merely not refreshed.
     */
    strip?(existing: string): AgentHookStrip
  }>
  /** In a linked worktree the CLI runs the main checkout's `projectFiles`,
   *  and only while the worktree has them too (verified live). */
  readsMainCheckout?: true
  /** Extra env this CLI needs on every Cate PTY, given whether its hooks are
   *  enabled there. Never overrides a variable the user already set. */
  ptyEnv?(hooksEnabled: boolean): Record<string, string>
  /** Normalize one raw payload posted by this agent's bridge. Null = drop
   *  (an event Cate doesn't track, e.g. claude's idle_prompt notification). */
  normalize(payload: Record<string, unknown>): NormalizedHookFields | null
  /** The tool call that ran which this payload reports (`failed` when the
   *  CLI said so), or null. */
  toolCall(payload: Record<string, unknown>): AgentToolCall | null
  /** The tool call this payload says is about to run, or null. Change
   *  capture gives a CLI that announces none its whole turn as one span. */
  toolStart?(payload: Record<string, unknown>): AgentToolCall | null
  /** What the payload says about tool calls, for the chat's steps. */
  toolUses(payload: Record<string, unknown>): AgentToolUse[]
  /** What a tool call still running has done so far, for a CLI that keeps
   *  the agents it starts inside a tool call; its store reads it
   *  (`AgentSessionContext.toolProgress`). Null for any other payload. */
  toolProgress?(payload: Record<string, unknown>): { sessionId: string; callId: string; details: unknown } | null
  /** The agents it starts run inside its tool calls: none outlives a turn. */
  agentsEndWithTurn?: true
  /** The CLI re-announces turn-start while a turn is already running (so a
   *  repeated turn-start without a turn id is the same turn, not a new one). */
  repeatsTurnStart?: boolean
}

/** Marker every generated bridge/wrapper path contains — how the project-file
 *  merge recognizes (and refreshes) Cate's own entries when the bridge path
 *  changes (the hooks dir is stable across boots, but an app relocation or a
 *  file written by an older per-boot-dir version leaves stale paths behind). */
export const CATE_HOOK_MARKER = 'cate-hook'

const str = (v: unknown): string | null => (typeof v === 'string' ? v : null)
const obj = (v: unknown): Record<string, unknown> =>
  v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}

/** The `permission` field for a permission-wait, from the CLI's own wording. */
function permission(detail: unknown): Pick<AgentHookEvent, 'permission'> {
  return typeof detail === 'string' && detail.trim() ? { permission: detail.trim() } : {}
}

/** The turn id a payload carries, in any CLI's spelling. */
function payloadTurnId(p: Record<string, unknown>): string | undefined {
  return str(p.turn_id) ?? str(p.turnId) ?? str(p.prompt_id) ?? str(p.promptId) ?? undefined
}

/** `text` on one line a chat can show. */
const words = (value: unknown): string | undefined => {
  const text = str(value)?.trim()
  return text ? text.slice(0, 300) : undefined
}

/** The question a question tool asks first, in any CLI's spelling. */
function question(input: unknown): string {
  const first = Array.isArray(obj(input).questions) ? obj((obj(input).questions as unknown[])[0]) : {}
  return str(first.question) ?? 'The agent asks you a question.'
}

/** The tool of a snake_case payload (claude, codex). */
const hookTool = (p: Record<string, unknown>, done?: true): Pick<AgentHookEvent, 'tool'> => {
  const name = str(p.tool_name)
  const id = str(p.tool_use_id) ?? name
  return name && id ? { tool: { id, name, ...(done ? { done } : { input: p.tool_input }) } } : {}
}

/** What a tool's result reads as, in any CLI's shape. */
function outputText(result: unknown): string | undefined {
  if (typeof result === 'string') return result.trim() ? result : undefined
  if (Array.isArray(result)) {
    return result.map((block) => typeof block === 'string' ? block : str(obj(block).text)).filter(Boolean).join('\n') || undefined
  }
  const said = obj(result)
  const streams = [said.stdout, said.stderr].filter((text): text is string => typeof text === 'string' && !!text.trim()).join('\n')
  if (streams) return streams
  for (const field of ['output', 'content', 'result', 'text', 'message', 'error']) {
    const text = said[field] === undefined ? undefined : outputText(said[field])
    if (text) return text
  }
  return undefined
}

/** A snake_case payload's agent, when one the panel's agent started posts it. */
const childAgent = (p: Record<string, unknown>): string | undefined => str(p.agent_id) || undefined

/** The tool use a snake_case payload (claude, codex) reports. */
function snakeCaseToolUse(p: Record<string, unknown>, phase: AgentToolUse['phase'], extra: Partial<AgentToolUse> = {}): AgentToolUse[] {
  const name = str(p.tool_name)
  const callId = str(p.tool_use_id) ?? name
  if (!name || !callId) return []
  const subagentId = childAgent(p)
  const cwd = str(p.cwd)
  const output = phase === 'start' ? undefined : extra.output ?? outputText(p.tool_response)
  return [{ phase, callId, name, input: p.tool_input, ...(phase === 'start' ? {} : { result: p.tool_response }),
    ...(cwd ? { cwd } : {}), ...(subagentId ? { subagentId } : {}), ...extra, ...(output ? { output } : {}) }]
}

/** What an agent the panel's agent started says about itself (claude, codex):
 *  what it asks, that it goes on, that it ended. Its turn ids and transcript
 *  are its own. */
function childAgentEvent(p: Record<string, unknown>, id: string): NormalizedHookFields | null {
  const base = { sessionId: str(p.session_id), turnId: undefined }
  switch (p.hook_event_name) {
    case 'PermissionRequest': return { kind: 'permission-check', ...base, subagent: { id }, ...permission(toolRequest(str(p.tool_name), p.tool_input)) }
    case 'SubagentStop': return { kind: 'activity', ...base, subagent: { id, done: true } }
    case 'SubagentStart': return { kind: 'activity', ...base, subagent: { id, started: true } }
    case 'PreToolUse': case 'PostToolUse': case 'PostToolUseFailure': case 'PermissionDenied':
      return { kind: 'activity', ...base, subagent: { id } }
    default: return null
  }
}

/** A reported tool call, `failed` when the CLI marked it so. The CLIs all
 *  flag failure one of these ways, on the tool output or the payload itself. */
function reportedToolCall(p: Record<string, unknown>, call: Omit<AgentToolCall, 'turnId'>, failed = false): AgentToolCall {
  const output = obj(call.output)
  const marked = failed || output.is_error === true || output.success === false || p.success === false || !!p.error_type
    || ['error', 'failed', 'declined'].includes(String(output.status ?? p.status))
  return { ...call, turnId: payloadTurnId(p), ...(marked ? { failed: true as const } : {}) }
}

/** The shape shared by the CLIs with snake_case PostToolUse-style payloads. */
function snakeCaseToolCall(p: Record<string, unknown>, sessionId: string | null, failed = false): AgentToolCall {
  return reportedToolCall(p, {
    sessionId,
    name: str(p.tool_name) ?? '',
    input: p.tool_input,
    output: p.tool_response,
    callId: str(p.tool_use_id) ?? undefined,
    cwd: str(p.cwd) ?? undefined,
  }, failed)
}

// ---------------------------------------------------------------------------
// Shared {hooks: {<Event>: [groups]}} file merge — claude's
// settings.local.json and codex's hooks.json use the same shape.
// ---------------------------------------------------------------------------

/** One matcher-group per event, holding only our bridge command. */
interface HookGroup {
  matcher?: unknown
  hooks?: Array<{ type?: unknown; command?: unknown }>
  [k: string]: unknown
}

interface SharedHooksJson {
  hooks?: Record<string, HookGroup[]>
  [k: string]: unknown
}

/**
 * Merge OUR one-command group into every tracked event of a SHARED hooks file.
 * Merge, never clobber: the file also carries user content (claude's "always
 * allow" grants, a user's own codex hooks), so every user field and every user
 * hook group is preserved. Only groups consisting solely of STALE Cate bridge
 * entries (recognized by the marker) are dropped, then the fresh group is
 * appended per tracked event. Returns the new content, or null to leave the
 * file untouched (unparseable, or already correct).
 */
function mergeSharedHooksFile(
  existing: string | null,
  events: readonly string[],
  oursGroup: (event: string) => HookGroup,
): string | null {
  if (existing === null) {
    return JSON.stringify({ hooks: Object.fromEntries(events.map((e) => [e, [oursGroup(e)]])) }, null, 2) + '\n'
  }
  let parsed: SharedHooksJson
  try {
    parsed = JSON.parse(existing) as SharedHooksJson
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null
  } catch {
    return null
  }
  // The !Array.isArray guard is load-bearing: a `"hooks": []` value passes
  // the typeof-object check, and named keys assigned onto an array are
  // silently dropped by JSON.stringify — the file would look merged but
  // carry no hooks.
  const hooks: Record<string, HookGroup[]> =
    typeof parsed.hooks === 'object' && parsed.hooks !== null && !Array.isArray(parsed.hooks)
      ? parsed.hooks
      : {}
  for (const event of events) {
    const kept: HookGroup[] = []
    for (const group of Array.isArray(hooks[event]) ? hooks[event] : []) {
      if (typeof group !== 'object' || group === null) {
        kept.push(group)
        continue
      }
      const entries = Array.isArray(group.hooks) ? group.hooks : []
      const filtered = entries.filter(
        (h) => !(typeof h?.command === 'string' && h.command.includes(CATE_HOOK_MARKER)),
      )
      if (entries.length > 0 && filtered.length === 0) continue // group was ours
      kept.push(filtered.length === entries.length ? group : { ...group, hooks: filtered })
    }
    hooks[event] = [...kept, oursGroup(event)]
  }
  const out = JSON.stringify({ ...parsed, hooks }, null, 2) + '\n'
  return out === existing ? null : out
}

/**
 * Inverse of mergeSharedHooksFile: drop OUR bridge entries from every tracked
 * event, preserving every user entry and field, and prune events left empty by
 * the removal. Returns { content } when anything of ours was removed, or null
 * when the file has nothing of ours / is unparseable (leave it alone). Never
 * deletes the file — it is shared with the user's own hooks.
 */
function stripSharedHooksFile(existing: string, events: readonly string[]): AgentHookStrip {
  let parsed: SharedHooksJson
  try {
    parsed = JSON.parse(existing) as SharedHooksJson
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null
  } catch {
    return null
  }
  if (typeof parsed.hooks !== 'object' || parsed.hooks === null || Array.isArray(parsed.hooks)) return null
  const hooks = parsed.hooks as Record<string, HookGroup[]>
  let changed = false
  for (const event of events) {
    if (!Array.isArray(hooks[event])) continue
    const kept: HookGroup[] = []
    for (const group of hooks[event]) {
      if (typeof group !== 'object' || group === null) {
        kept.push(group)
        continue
      }
      const entries = Array.isArray(group.hooks) ? group.hooks : []
      const filtered = entries.filter(
        (h) => !(typeof h?.command === 'string' && h.command.includes(CATE_HOOK_MARKER)),
      )
      if (entries.length > 0 && filtered.length === 0) {
        changed = true // group was purely ours — drop it
        continue
      }
      if (filtered.length !== entries.length) {
        changed = true
        kept.push({ ...group, hooks: filtered })
      } else {
        kept.push(group)
      }
    }
    if (kept.length === 0) delete hooks[event]
    else hooks[event] = kept
  }
  if (!changed) return null
  return { content: JSON.stringify({ ...parsed, hooks }, null, 2) + '\n' }
}

// ---------------------------------------------------------------------------
// claude — hooks ride in <workspace>/.claude/settings.local.json (project
// scope, merged by claude over user settings; same file whether claude is in
// TUI or -p mode). File injection on purpose: the original per-invocation
// `--settings` argv channel was launch-method dependent — every rc-file
// `export PATH="~/.local/bin:$PATH"` prepend (uv/bun/brew boilerplate — and
// claude installs into ~/.local/bin), alias, and absolute-path launch
// silently sidestepped it. JSON payload on hook stdin;
// session_id/transcript_path/cwd on every event.
// ---------------------------------------------------------------------------

const CLAUDE_EVENTS = [
  'SessionStart', 'UserPromptSubmit', 'PermissionRequest', 'Notification',
  'PreToolUse', 'PostToolUse', 'PostToolUseFailure', 'PermissionDenied', 'Stop', 'StopFailure', 'Interrupt',
  'PreCompact', 'PostCompact', 'SessionEnd', 'SubagentStart', 'SubagentStop',
]

/** What Claude submits itself when background work ends. */
const TASK_NOTIFICATION = /<task-notification>[\s\S]*?<\/task-notification>/g
const endedTasks = (prompt: unknown): Array<{ id: string; failed: boolean; summary?: string }> =>
  [...(str(prompt) ?? '').matchAll(TASK_NOTIFICATION)].flatMap(([text]) => {
    const said = (tag: string) => new RegExp(`<${tag}>([\\s\\S]*?)</${tag}>`).exec(text)?.[1].trim()
    const id = said('task-id')
    return id ? [{ id, failed: said('status') === 'failed', summary: said('summary') }] : []
  })

/** The background work a Claude tool's result says it became. */
const claudeTask = (p: Record<string, unknown>): { id: string; agent?: true } | undefined => {
  const response = obj(p.tool_response)
  const command = str(response.backgroundTaskId)
  if (command) return { id: command }
  const agent = response.isAsync === true ? str(response.agentId) : null
  return agent ? { id: agent, agent: true } : undefined
}

/** All that still runs when a Claude turn ends. */
const claudeBackground = (p: Record<string, unknown>): Pick<AgentHookEvent, 'background'> => Array.isArray(p.background_tasks) ? {
  background: p.background_tasks.map(obj).flatMap((task) => {
    const id = str(task.id)
    if (!id || (task.status !== undefined && task.status !== 'running')) return []
    return [task.type === 'subagent' ? { id, agent: true as const } : { id, input: { command: task.command, description: task.description } }]
  }),
} : {}

const claudeSpec: AgentHookSpec = {
  reportsAtLaunch: true,
  // Claude Code before 2.1.335 has no Interrupt hook: an aborted turn is only
  // a message of the user's in the transcript ("... for tool use" too). A turn
  // that finished leaves its duration; the last one's may be written late.
  unreportedEnd: (appended, _turnId, since) => {
    for (const line of appended.split('\n')) {
      const finished = line.includes('"turn_duration"')
      if (!finished && !line.includes('[Request interrupted by user')) continue
      let entry: Record<string, unknown>
      try { entry = obj(JSON.parse(line)) } catch { continue }
      if (finished && entry.type === 'system' && entry.subtype === 'turn_duration' && entry.isSidechain !== true
        && Date.parse(str(entry.timestamp) ?? '') > since) return {}
      if (entry.type !== 'user' || entry.isSidechain === true) continue
      const { content } = obj(entry.message)
      const said = Array.isArray(content) ? content.map((block) => obj(block).type === 'text' ? str(obj(block).text) : undefined) : [str(content)]
      if (said.some((text) => text?.startsWith('[Request interrupted by user'))) return { interrupted: true }
    }
    return null
  },
  projectFiles: [
    {
      relPath: '.claude/settings.local.json',
      // Shared with claude's own writes (its "always allow" permission grants
      // land in this file) — merged, never clobbered.
      build: (existing, ctx) =>
        mergeSharedHooksFile(existing, CLAUDE_EVENTS, () => ({
          hooks: [{ type: 'command', command: ctx.bridgeCommand }],
        })),
      strip: (existing) => stripSharedHooksFile(existing, CLAUDE_EVENTS),
    },
  ],
  normalize: (p) => {
    const base = {
      sessionId: str(p.session_id),
      cwd: str(p.cwd) ?? undefined,
      transcriptPath: str(p.transcript_path) ?? undefined,
    }
    // Claude compacts in an agent of its own, whose failure is the only word
    // of a compaction that failed.
    const child = childAgent(p)
    if (child) {
      return p.hook_event_name === 'StopFailure'
        ? { kind: 'activity', ...base, compactionError: words(p.last_assistant_message) ?? words(p.error) ?? 'Compaction failed.' }
        : childAgentEvent(p, child)
    }
    switch (p.hook_event_name) {
      case 'SessionStart': return { kind: 'session-start', ...base }
      case 'UserPromptSubmit': {
        const ended = endedTasks(p.prompt)
        return { kind: 'turn-start', ...base, ...(ended.length ? { automatic: true as const, backgroundEnded: ended.map(({ id }) => id) } : {}) }
      }
      // PreToolUse is activity, not evidence that approval was granted. The
      // two tools that are a question to the person wait from here: their
      // Notification comes seconds later.
      case 'PreToolUse':
        if (p.tool_name === 'AskUserQuestion') return { kind: 'permission-wait', ...base, ...hookTool(p), permission: question(p.tool_input) }
        if (p.tool_name === 'ExitPlanMode') return { kind: 'permission-wait', ...base, ...hookTool(p), permission: 'The plan is ready for your approval.' }
        return { kind: 'turn-resume', ...base, ...hookTool(p) }
      // Fires after EVERY executed tool call. This confirms the turn is still
      // active and remains a fallback resume edge for older Claude versions.
      case 'PostToolUse':
      case 'PostToolUseFailure':
      case 'PermissionDenied': {
        const { tool } = hookTool(p, true)
        const background = claudeTask(p)
        return { kind: 'turn-resume', ...base, ...(tool ? { tool: { ...tool, input: p.tool_input, ...(background ? { background } : {}) } } : {}) }
      }
      case 'Stop': return { kind: 'turn-end', ...base, ...claudeBackground(p) }
      case 'StopFailure': return { kind: 'turn-end', ...base, ...claudeBackground(p), error: words(p.last_assistant_message) ?? words(p.error) ?? 'The request failed.' }
      case 'Interrupt': return { kind: 'turn-end', ...base, interrupted: true }
      case 'PreCompact': return { kind: 'activity', ...base, compacting: true }
      case 'PostCompact': return { kind: 'activity', ...base, compacting: false }
      case 'SessionEnd': return { kind: 'session-end', ...base, ...(p.reason === 'clear' ? { conversationReset: true as const } : {}) }
      // Other hooks may resolve a PermissionRequest automatically.
      case 'PermissionRequest': return { kind: 'permission-check', ...base, ...permission(toolRequest(str(p.tool_name), p.tool_input)) }
      // This notification confirms a human prompt; the request before it said
      // what for. Claude applies its own delay (about six seconds).
      case 'Notification':
        return p.notification_type === 'permission_prompt'
          ? { kind: 'permission-wait', ...base, ...permission(p.message) }
          : null
      default: return null
    }
  },
  // A call that failed has its own event.
  toolCall: (p) => p.hook_event_name === 'PostToolUse' || p.hook_event_name === 'PostToolUseFailure'
    ? snakeCaseToolCall(p, str(p.session_id), p.hook_event_name === 'PostToolUseFailure')
    : null,
  toolStart: (p) => p.hook_event_name === 'PreToolUse' ? snakeCaseToolCall(p, str(p.session_id)) : null,
  toolUses: (p) => {
    switch (p.hook_event_name) {
      case 'PreToolUse': return snakeCaseToolUse(p, 'start')
      case 'PostToolUse': {
        const task = claudeTask(p)
        return task ? snakeCaseToolUse(p, 'background', { task: task.id, output: undefined }) : snakeCaseToolUse(p, 'end')
      }
      case 'PostToolUseFailure': return snakeCaseToolUse(p, 'end', { failed: true, output: outputText(p.error) })
      case 'PermissionDenied': return snakeCaseToolUse(p, 'end', { failed: true, output: outputText(p.reason) ?? 'Not allowed.' })
      case 'UserPromptSubmit': return endedTasks(p.prompt).map(({ id, failed, summary }) =>
        ({ phase: 'end', task: id, ...(failed ? { failed: true as const } : {}), ...(summary ? { output: summary } : {}) }))
      case 'SubagentStop': return childAgent(p) ? [{ phase: 'end', task: childAgent(p) }] : []
      default: return []
    }
  },
}

// ---------------------------------------------------------------------------
// codex — hooks ride in <project>/.codex/hooks.json (repo scope, discovered
// by codex itself). File injection on purpose: the earlier six per-invocation
// `-c` overrides were argv injection, which any alias, rc-file PATH prepend,
// or absolute-path launch silently bypasses. Codex loads project hooks ONLY
// from a folder the user trusts, and unknown hooks get a ONE-TIME interactive
// review prompt (non-interactive runs silently skip them); on "trust", codex
// persists the grant in ITS OWN user state, keyed by the hook source path and
// a hash of the handler identity. That trust key is why the bridge command
// path must stay stable across app restarts (see the stable hooks dir in
// runtime/hooks/agentHooks.ts) — a churning path would re-prompt
// "modified since last trusted" on every boot. Schema and trust behavior were
// verified live against codex.
// ---------------------------------------------------------------------------

/** hooks.json event keys (CamelCase). Codex's own trust-state keys use
 *  snake_case labels of these same events — a codex quirk the live suite's
 *  trust harness mirrors. */
const CODEX_EVENTS = [
  'SessionStart', 'UserPromptSubmit', 'PermissionRequest', 'PreToolUse', 'PostToolUse', 'PreCompact', 'PostCompact', 'Stop', 'Interrupt',
]

const CODEX_HOOK_TIMEOUT = 60

const codexSpec: AgentHookSpec = {
  readsMainCheckout: true,
  // A request that failed ends the turn with no hook (verified live): only the
  // rollout's `task_complete` says so, with the error.
  unreportedEnd: (appended, turnId) => {
    for (const line of appended.split('\n')) {
      if (!line.includes('"task_complete"')) continue
      let payload: Record<string, unknown>
      try { payload = obj(obj(JSON.parse(line)).payload) } catch { continue }
      if (payload.type !== 'task_complete' || (turnId && payload.turn_id !== turnId)) continue
      const error = str(obj(payload.error).message)
      if (!error) return {}
      // The provider's own JSON, as far as it reads as one.
      let said: unknown
      try { said = obj(obj(JSON.parse(error)).error).message } catch { /* words as they are */ }
      return { error: words(said) ?? words(error) ?? 'The request failed.' }
    }
    return null
  },
  // The rollout records every command's end with its exit code, also of one
  // left in the background, whose end no hook reports.
  endedCalls: (appended) => appended.split('\n').flatMap((line): AgentToolUse[] => {
    if (!line.includes('"CommandExecution"')) return []
    let payload: Record<string, unknown>
    try { payload = obj(obj(JSON.parse(line)).payload) } catch { return [] }
    const item = obj(payload.item)
    const callId = str(item.id)
    if (payload.type !== 'item_completed' || item.type !== 'CommandExecution' || !callId) return []
    const output = outputText(item.aggregated_output) ?? (item.status === 'declined' ? 'Not allowed.' : undefined)
    const failed = item.status === 'declined' || item.status === 'failed' || (typeof item.exit_code === 'number' && item.exit_code !== 0)
    return [{ phase: 'end', callId, ...(output ? { output } : {}), ...(failed ? { failed: true as const } : {}) }]
  }),
  reportsAtLaunch: false,
  projectFiles: [
    {
      relPath: '.codex/hooks.json',
      // Shared with the user's own codex hooks — merged, never clobbered.
      build: (existing, ctx) =>
        mergeSharedHooksFile(existing, CODEX_EVENTS, (event) => ({
          hooks: [{
            type: 'command',
            command: ctx.bridgeCommand,
            timeout: event === 'Interrupt' ? 3 : CODEX_HOOK_TIMEOUT,
          }],
        })),
      strip: (existing) => stripSharedHooksFile(existing, CODEX_EVENTS),
    },
  ],
  // Codex's shared app-server daemon launches hooks with the daemon's
  // environment, so a hook cannot identify the terminal that submitted a
  // prompt. An explicitly present (but empty) executor URL makes Codex use its
  // local executor and embedded app-server, preserving this PTY's hook
  // identity for a plain `codex` invocation. A user-selected executor URL wins.
  ptyEnv: (enabled): Record<string, string> => enabled ? { CODEX_EXEC_SERVER_URL: '' } : {},
  normalize: (p) => {
    const child = childAgent(p)
    if (child) return childAgentEvent(p, child)
    const base = {
      sessionId: str(p.session_id),
      cwd: str(p.cwd) ?? undefined,
      transcriptPath: str(p.transcript_path) ?? undefined,
    }
    switch (p.hook_event_name) {
      case 'SessionStart': return { kind: 'session-start', ...base }
      case 'UserPromptSubmit': return { kind: 'turn-start', ...base }
      // A command it yielded from runs on, also after an interrupt.
      case 'Stop': return { kind: 'turn-end', ...base, commandsRunOn: true }
      case 'Interrupt': return { kind: 'turn-end', ...base, interrupted: true, commandsRunOn: true }
      case 'PreCompact': return { kind: 'activity', ...base, compacting: true }
      case 'PostCompact': return { kind: 'activity', ...base, compacting: false }
      // Runs BEFORE Codex chooses hooks, automatic review, or the user. The
      // hook's permission_mode describes policy, not the selected reviewer,
      // and Codex exposes no hook for the later human-prompt boundary: the
      // runtime reads its resolved approval config instead.
      case 'PermissionRequest':
        return { kind: 'permission-check', ...base, ...permission(toolRequest(str(p.tool_name), p.tool_input)) }
      // Fires after an approval is resolved and immediately before the tool
      // starts. This clears permission-wait while a long-running command is
      // executing instead of leaving the UI blocked until PostToolUse.
      case 'PreToolUse':
        return p.tool_name === 'request_user_input'
          ? { kind: 'permission-wait', ...base, ...hookTool(p), permission: question(p.tool_input) }
          : { kind: 'turn-resume', ...base, ...hookTool(p) }
      // Fires after EVERY executed tool call. This confirms the turn is still
      // active and remains a fallback resume edge for older Codex versions.
      case 'PostToolUse': return { kind: 'turn-resume', ...base, ...hookTool(p, true) }
      // SessionEnd never fires (pinned live) — no mapping on purpose.
      default: return null
    }
  },
  toolCall: (p) => p.hook_event_name === 'PostToolUse' ? snakeCaseToolCall(p, str(p.session_id)) : null,
  toolStart: (p) => p.hook_event_name === 'PreToolUse' ? snakeCaseToolCall(p, str(p.session_id)) : null,
  toolUses: (p) => p.hook_event_name === 'PreToolUse' ? snakeCaseToolUse(p, 'start')
    : p.hook_event_name === 'PostToolUse' ? snakeCaseToolUse(p, 'end') : [],
}

// ---------------------------------------------------------------------------
// opencode — an in-process plugin at <project>/.opencode/plugin/cate-hook.js.
// opencode scans `{plugin,plugins}/*.{ts,js}` under every config directory it
// resolves and imports each match at startup (verified against the 1.18.3
// binary: a probe file in .opencode/plugin/ was loaded and received
// session.created / session.status). Two contract details that
// suite pins: the extension must be .js (.mjs is outside the glob), and EVERY
// exported factory is invoked — not just the default — hence a single named
// export here.
//
// This replaced an earlier OPENCODE_CONFIG_CONTENT ambient-env injection. The
// repo file is the documented channel, it survives a user who sets that var
// themselves, and it puts opencode on the same Auto/On/Off tri-state (and the
// same ownership/strip rules) as every other agent.
//
// The plugin forwards only the four bus events Cate tracks; the bus is
// otherwise chatty (message parts, plugin.added, catalog.updated…).
// ---------------------------------------------------------------------------

const OPENCODE_PLUGIN_SOURCE = `// cate-hook — generated by Cate (agent hook injection); do not edit.
// Inert outside Cate terminals: it no-ops unless the CATE_HOOK_* env vars are set.
const ENDPOINT = process.env.${CATE_HOOK_ENDPOINT_ENV}
const TOKEN = process.env.${CATE_HOOK_TOKEN_ENV}
const TRACKED = new Set(["session.created", "session.status", "session.error", "session.compacted", "permission.asked", "permission.replied", "question.asked", "question.replied", "question.rejected", "message.part.updated", "message.updated"])
/** Posts one after another, and again when Cate was too busy to answer: a lost
 *  post would leave the agent's state wrong. */
async function deliver(url, headers, body) {
  for (let attempt = 0; attempt < 3; attempt++) {
    try { await fetch(url, { method: "POST", headers, signal: AbortSignal.timeout(3000), body }); return }
    catch (error) { if (/refused/i.test(String(error?.cause?.code ?? error?.code ?? ""))) return }
  }
}
/** An agent's sessions started for it, by the one they work for. */
const SUBAGENT_SESSIONS = new Map()
async function promptContext(sessionId) {
  try {
    const response = await fetch(ENDPOINT + "/prompt-context", {
      method: "POST",
      headers: { "content-type": "application/json", authorization: "Bearer " + TOKEN },
      body: JSON.stringify({ agentId: "opencode", terminalId: process.env.${CATE_TERMINAL_ID_ENV} ?? null, sessionId }),
    })
    return response.ok ? await response.text() : ""
  } catch { return "" }
}
export const CateHookBridge = async () => {
  if (!ENDPOINT || !TOKEN) return {}
  // One after another: a tool's end must not arrive before its start.
  let delivery = Promise.resolve()
  const running = new Set()
  return {
    "experimental.chat.system.transform": async (input, output) => {
      if (SUBAGENT_SESSIONS.has(input.sessionID)) return
      const context = await promptContext(input.sessionID)
      if (context) output.system.push(context)
    },
    event: async ({ event }) => {
      if (!event || !TRACKED.has(event.type)) return
      const props = event.properties ?? {}
      // Of a message's updates only an abort says something.
      const aborted = event.type === "message.updated" ? props.info?.error : null
      if (event.type === "message.updated" && aborted?.name !== "MessageAbortedError") return
      let sessionID = props.sessionID ?? props.part?.sessionID ?? (aborted ? props.info.sessionID : props.info?.id) ?? null
      if (sessionID && event.type === "session.created" && props.info?.parentID) {
        SUBAGENT_SESSIONS.set(sessionID, props.info.parentID)
      }
      // A tool call that runs (once) or ran, and a compaction that starts. An
      // errored part is also a refused one.
      const part = event.type === "message.part.updated" ? props.part : null
      const status = part?.type === "tool" ? part.state?.status : null
      const toolDone = status === "completed"
      const toolEnded = toolDone || status === "error"
      const toolStarted = status === "running" && !running.has(part.callID)
      // What an agent it started does is posted as that agent's.
      const parentID = SUBAGENT_SESSIONS.get(sessionID) ?? null
      if (toolStarted) running.add(part.callID)
      if (toolEnded) running.delete(part.callID)
      if (part && !toolStarted && !toolEnded && part.type !== "compaction") return
      if (parentID && !toolStarted && !toolEnded) {
        // What it asks the person is the terminal's to answer.
        if (!/^(permission|question)\\./.test(event.type)) return
        while (SUBAGENT_SESSIONS.has(sessionID)) sessionID = SUBAGENT_SESSIONS.get(sessionID)
      }
      const body = JSON.stringify({
        agentId: "opencode",
        terminalId: process.env.${CATE_TERMINAL_ID_ENV} ?? null,
        pid: process.pid, // in-process: this IS the agent, for presence tracking
        payload: {
          type: event.type,
          sessionID,
          ...(part && parentID ? { parentID } : {}),
          status: props.status ?? null,
          directory: props.info?.directory ?? null,
          permission: props.permission ?? null,
          metadata: props.metadata ?? null,
          questions: props.questions ?? null,
          error: aborted ?? props.error ?? null,
          ...(part ? { part } : {}),
        },
      })
      delivery = delivery.then(() => deliver(ENDPOINT + "/hook", { "content-type": "application/json", authorization: "Bearer " + TOKEN }, body))
    },
  }
}
`

const opencodeSpec: AgentHookSpec = {
  reportsAtLaunch: false,
  projectFiles: [
    {
      // `.js`, not `.mjs`: opencode's scan glob is `*.{ts,js}` only.
      relPath: '.opencode/plugin/cate-hook.js',
      // Cate owns this whole file (the header marker says so): rewrite on any
      // drift and leave every other file in .opencode/plugin/ alone. The
      // content is boot-independent (the endpoint rides in env), so an
      // up-to-date file is never rewritten.
      build: (existing) => (existing === OPENCODE_PLUGIN_SOURCE ? null : OPENCODE_PLUGIN_SOURCE),
      strip: (existing) => (existing.includes(CATE_HOOK_MARKER) ? { delete: true } : null),
    },
  ],
  normalize: (p) => {
    // An agent it started: its calls are its own.
    if (str(p.parentID)) return null
    const base = { sessionId: str(p.sessionID), cwd: str(p.directory) ?? undefined }
    switch (p.type) {
      case 'session.created': return { kind: 'session-start', ...base }
      case 'session.status':
        // session.status is OpenCode's canonical busy/idle lifecycle event.
        if (obj(p.status).type === 'busy') return { kind: 'turn-start', ...base }
        // Its retries (`retry`) are part of the turn: the other CLIs report none.
        return obj(p.status).type === 'idle' ? { kind: 'turn-end', ...base } : null
      // Said before the session goes idle. An abort is the person's interrupt.
      // Not every abort brings one: its message always says it.
      case 'message.updated':
        return obj(p.error).name === 'MessageAbortedError' ? { kind: 'activity', ...base, interrupted: true } : null
      case 'session.error': {
        const error = obj(p.error)
        return error.name === 'MessageAbortedError'
          ? { kind: 'activity', ...base, interrupted: true }
          : { kind: 'activity', ...base, error: words(obj(error.data).message) ?? words(error.name) ?? 'The request failed.' }
      }
      case 'session.compacted': return { kind: 'activity', ...base, compacting: false }
      case 'message.part.updated': {
        const part = obj(p.part)
        // The session goes busy only after this part: the turn starts with it.
        if (part.type === 'compaction') return { kind: 'turn-start', ...base, compacting: true }
        const id = str(part.callID), name = str(part.tool), state = obj(part.state)
        if (part.type !== 'tool' || !id || !name) return null
        return { kind: 'activity', ...base, tool: { id, name, ...(state.status === 'running' ? { input: state.input } : { done: true as const }) } }
      }
      case 'question.asked': return { kind: 'permission-wait', ...base, permission: question(p) }
      case 'question.replied':
      case 'question.rejected': return { kind: 'turn-resume', ...base }
      case 'permission.asked': return { kind: 'permission-wait', ...base, ...permission(toolRequest(str(p.permission), p.metadata)) }
      // The user answered the permission prompt. Even a "reject" reply keeps
      // the turn in flight (the model receives the denial, produces text, and
      // idles), so every reply maps to turn-resume — the later turn-end
      // settles the state either way.
      case 'permission.replied': return { kind: 'turn-resume', ...base }
      default: return null
    }
  },
  // session.status busy repeats while one turn runs.
  repeatsTurnStart: true,
  toolCall: (p) => {
    const part = obj(p.part)
    const state = obj(part.state)
    if (p.type !== 'message.part.updated' || part.type !== 'tool' || state.status !== 'completed') return null
    return reportedToolCall(p, {
      sessionId: str(p.sessionID),
      name: str(part.tool) ?? '',
      input: state.input,
      output: state.metadata,
      callId: str(part.callID) ?? undefined,
      cwd: str(p.directory) ?? undefined,
    })
  },
  toolUses: (p) => {
    const part = obj(p.part), state = obj(part.state), metadata = obj(state.metadata)
    const callId = str(part.callID), name = str(part.tool)
    if (p.type !== 'message.part.updated' || part.type !== 'tool' || !callId || !name) return []
    const started = Number(obj(state.time).start)
    const use: AgentToolUse = {
      phase: state.status === 'running' ? 'start' : 'end', callId, name, input: state.input,
      ...(started > 0 ? { at: new Date(started).toISOString() } : {}),
      ...(str(p.directory) ? { cwd: str(p.directory)! } : {}), ...(str(p.parentID) ? { subagentId: str(p.sessionID)! } : {}),
    }
    if (use.phase === 'start') return [use]
    const output = outputText(state.error) ?? outputText(state.output)
    const failed = state.status === 'error' || (typeof metadata.exit === 'number' && metadata.exit !== 0)
    return [{ ...use, result: state.metadata, ...(output ? { output } : {}), ...(failed ? { failed: true as const } : {}) }]
  },
}

// ---------------------------------------------------------------------------
// Registry + normalization entry point
// ---------------------------------------------------------------------------

// Pi's project extension runs inside the CLI; no subprocess or global config.
// Target Pi >= 1.4: agent_settled includes retries, compaction and queued work.
const PI_EXTENSION_SOURCE = `// cate-hook — generated by Cate; do not edit.
/** Posts one after another, and again when Cate was too busy to answer: a lost
 *  post would leave the agent's state wrong. */
async function deliver(url, headers, body) {
  for (let attempt = 0; attempt < 3; attempt++) {
    try { await fetch(url, { method: "POST", headers, signal: AbortSignal.timeout(3000), body }); return }
    catch (error) { if (/refused/i.test(String(error?.cause?.code ?? error?.code ?? ""))) return }
  }
}
export default function (pi) {
  const endpoint = process.env.CATE_HOOK_ENDPOINT
  const token = process.env.CATE_HOOK_TOKEN
  const terminalId = process.env.CATE_TERMINAL_ID
  if (!endpoint || !token || !terminalId) return
  // An agent this one started runs as a Pi of its own under it: it reports
  // the tools it ran, and never takes the terminal's session.
  const root = process.env.CATE_PI_ROOT
  const started = root !== undefined && root !== String(process.pid)
  if (!started) process.env.CATE_PI_ROOT = String(process.pid)
  const headers = { "content-type": "application/json", authorization: "Bearer " + token }
  let delivery = Promise.resolve()
  let turnId
  let running = false
  const calls = new Map()
  const progress = new Map()
  let failure
  function post(event, ctx, extra = {}) {
    const payload = { type: event.type, sessionId: ctx.sessionManager.getSessionId(), cwd: ctx.cwd,
      transcriptPath: ctx.sessionManager.getSessionFile(), leafId: running ? undefined : ctx.sessionManager.getLeafId(), turnId, reason: event.reason, ...extra }
    const body = JSON.stringify({ agentId: "pi", terminalId, pid: process.pid, payload })
    delivery = delivery.then(() => deliver(endpoint + "/hook", headers, body))
    return delivery
  }
  pi.on("tool_execution_start", (event, ctx) => {
    calls.set(event.toolCallId, event.args)
    return post(event, ctx, { toolName: event.toolName, toolCallId: event.toolCallId, input: event.args })
  })
  pi.on("tool_execution_end", (event, ctx) => {
    const input = calls.get(event.toolCallId)
    calls.delete(event.toolCallId)
    clearTimeout(progress.get(event.toolCallId)?.timer)
    progress.delete(event.toolCallId)
    return post(event, ctx, { toolName: event.toolName, toolCallId: event.toolCallId, input,
      result: event.result, isError: event.isError, executed: typeof event.durationMs === "number" })
  })
  if (started) return
  // The agents a subagent call runs, at most once a second, their words and
  // their tool calls: Pi writes them to the session only when the call ends.
  pi.on("tool_execution_update", (event, ctx) => {
    if (event.toolName !== "subagent") return
    const results = event.partialResult?.details?.results
    if (!Array.isArray(results)) return
    const own = progress.get(event.toolCallId) ?? {}
    progress.set(event.toolCallId, own)
    own.results = results
    own.timer ??= setTimeout(() => {
      own.timer = undefined
      const clip = (value) => typeof value === "string" ? value.slice(0, 2000) : value
      const words = (content) => (Array.isArray(content) ? content : []).flatMap((block) =>
        block?.type === "text" ? [{ ...block, text: String(block.text) }]
        : block?.type === "toolCall" ? [{ type: "toolCall", id: block.id, name: block.name,
          arguments: Object.fromEntries(Object.entries(block.arguments ?? {}).map(([key, value]) => [key, clip(value)])) }] : [])
      const result_ = (message) => ({ role: message.role, timestamp: message.timestamp, toolCallId: message.toolCallId, isError: message.isError,
        content: words(message.content).filter((block) => block.type === "text").map((block) => ({ type: "text", text: block.text.slice(-2000) })) })
      post({ type: "tool_execution_update" }, ctx, { toolCallId: event.toolCallId, details: { results: own.results.map((result) => ({
        agent: result.agent, task: result.task, exitCode: result.exitCode, stopReason: result.stopReason,
        messages: (result.messages ?? []).flatMap((message) => message.role === "toolResult" ? [result_(message)]
          : message.role === "assistant" ? [{ role: message.role, timestamp: message.timestamp, content: words(message.content) }] : [])
          .filter((message) => message.role === "toolResult" || message.content.length > 0),
      })) } })
    }, 1000)
  })
  pi.on("session_start", (event, ctx) => post(event, ctx))
  pi.on("session_shutdown", (event, ctx) => post(event, ctx))
  pi.on("session_tree", (event, ctx) => post(event, ctx))
  pi.on("session_info_changed", (event, ctx) => post(event, ctx))
  pi.on("before_agent_start", async (_event, ctx) => {
    running = true
    turnId = crypto.randomUUID()
    await post({ type: "before_agent_start" }, ctx)
    try {
      const response = await fetch(endpoint + "/prompt-context", { method: "POST", headers,
        signal: AbortSignal.timeout(3000), body: JSON.stringify({ agentId: "pi", terminalId, sessionId: ctx.sessionManager.getSessionId() }) })
      const context = response.ok ? await response.text() : ""
      if (context) return { message: { customType: "cate-context", content: context, display: false } }
    } catch {}
  })
  pi.on("agent_end", (event) => {
    const last = event.messages.findLast((message) => message.role === "assistant")
    failure = last?.stopReason === "error" ? last.errorMessage || "The request failed." : undefined
  })
  pi.on("agent_settled", async (event, ctx) => {
    running = false
    await post(event, ctx, { aborted: event.aborted, error: failure })
    failure = undefined
    turnId = undefined
  })
  pi.on("session_before_compact", async (event, ctx) => {
    if (!running) { running = true; turnId = crypto.randomUUID() }
    await post(event, ctx)
  })
  const compactFinished = async (event, ctx) => {
    if (event.reason === "manual") running = false
    await post(event, ctx, { aborted: event.aborted, error: event.aborted ? undefined : event.errorMessage })
    if (event.reason === "manual") turnId = undefined
  }
  pi.on("session_compact", compactFinished)
  pi.on("session_compact_failed", compactFinished)
  pi.on("ui_prompt_start", (event, ctx) => post(event, ctx, { title: event.title }))
  pi.on("ui_prompt_end", (event, ctx) => post(event, ctx, { idle: ctx.isIdle() }))
}
`

/** The calls of the agents a Pi `subagent` call runs, as it reports them; an
 *  agent goes by its call and place (`sessions/pi.ts`). */
function piSubagentUses(callId: string, details: unknown, ended: boolean): AgentToolUse[] {
  const { results } = obj(details)
  return (Array.isArray(results) ? results : []).flatMap((result, index) => {
    const messages = (Array.isArray(obj(result).messages) ? obj(result).messages as unknown[] : []).map(obj)
    const done = new Map(messages.filter((message) => message.role === 'toolResult').map((message) => [message.toolCallId, message]))
    return messages.filter((message) => message.role === 'assistant').flatMap((message) =>
      (Array.isArray(message.content) ? message.content : []).map(obj).flatMap((block): AgentToolUse[] => {
        const id = str(block.id), name = str(block.name)
        if (block.type !== 'toolCall' || !id || !name) return []
        const at = typeof message.timestamp === 'number' ? { at: new Date(message.timestamp).toISOString() } : {}
        const use = { callId: id, name, input: block.arguments, subagentId: `${callId}:${index}`, ...at }
        const answer = done.get(id)
        if (!answer) return ended ? [] : [{ phase: 'start', ...use }]
        const output = outputText(answer.content)
        return [{ phase: 'end', ...use, ...(output ? { output } : {}), ...(answer.isError === true ? { failed: true as const } : {}) }]
      }))
  })
}

const piSpec: AgentHookSpec = {
  reportsAtLaunch: true,
  agentsEndWithTurn: true,
  projectFiles: [{
    relPath: '.pi/extensions/cate-hook.ts',
    build: (existing) => existing === PI_EXTENSION_SOURCE ? null : PI_EXTENSION_SOURCE,
    strip: (existing) => existing.includes(CATE_HOOK_MARKER) ? { delete: true } : null,
  }],
  normalize: (p) => {
    const base = { sessionId: str(p.sessionId), cwd: str(p.cwd) ?? undefined,
      transcriptPath: str(p.transcriptPath) ?? undefined,
      leafId: p.leafId === null ? null : str(p.leafId) ?? undefined }
    switch (p.type) {
      case 'session_tree': return { ...base, kind: 'session-start', conversationReset: true }
      case 'session_start': case 'session_info_changed': return { ...base, kind: 'session-start' }
      // Reload replaces the extension runtime, not the persisted conversation.
      case 'session_shutdown': return p.reason === 'reload' ? null : { ...base, kind: 'session-end' }
      case 'before_agent_start': return { ...base, kind: 'turn-start' }
      case 'session_before_compact': return { ...base, kind: 'turn-start', compacting: true }
      case 'agent_settled': return { ...base, kind: 'turn-end', ...(p.aborted === true ? { interrupted: true as const } : words(p.error) ? { error: words(p.error) } : {}) }
      case 'session_compact': case 'session_compact_failed': return p.reason === 'manual'
        ? { ...base, kind: 'turn-end', compacting: false, ...(p.aborted === true ? { interrupted: true as const } : words(p.error) ? { error: words(p.error) } : {}) }
        : { ...base, kind: 'turn-resume', compacting: false }
      case 'ui_prompt_start': return { ...base, kind: 'permission-wait', permission: str(p.title) ?? 'The agent asks you a question.' }
      case 'ui_prompt_end': return p.idle === true ? { ...base, kind: 'turn-end', silent: true } : { ...base, kind: 'turn-resume' }
      case 'tool_execution_start': return str(p.toolCallId) && str(p.toolName)
        ? { ...base, kind: 'activity', tool: { id: str(p.toolCallId)!, name: str(p.toolName)!, input: p.input } } : null
      case 'tool_execution_end': return { ...base, kind: 'turn-resume', ...(str(p.toolCallId) && str(p.toolName)
        ? { tool: { id: str(p.toolCallId)!, name: str(p.toolName)!, done: true as const } } : {}) }
      default: return null
    }
  },
  toolCall: (p) => p.type === 'tool_execution_end' && p.executed !== false && str(p.toolName) ? {
    sessionId: str(p.sessionId), turnId: payloadTurnId(p), name: str(p.toolName)!, input: p.input, output: p.result,
    callId: str(p.toolCallId) ?? undefined, cwd: str(p.cwd) ?? undefined,
    ...(p.isError === true ? { failed: true as const } : {}),
  } : null,
  toolUses: (p) => {
    const callId = str(p.toolCallId), name = str(p.toolName)
    if (!callId) return []
    if (p.type === 'tool_execution_update') return piSubagentUses(callId, p.details, false)
    if (!name || (p.type !== 'tool_execution_start' && p.type !== 'tool_execution_end')) return []
    const use = { callId, name, input: p.input, ...(str(p.cwd) ? { cwd: str(p.cwd)! } : {}) }
    if (p.type === 'tool_execution_start') return [{ phase: 'start', ...use }]
    const output = outputText(p.result)
    return [
      ...(name === 'subagent' ? piSubagentUses(callId, obj(p.result).details, true) : []),
      { phase: 'end', ...use, result: p.result, ...(output ? { output } : {}), ...(p.isError === true ? { failed: true as const } : {}) },
    ]
  },
  toolProgress: (p) => {
    const sessionId = str(p.sessionId), callId = str(p.toolCallId)
    return p.type === 'tool_execution_update' && sessionId && callId ? { sessionId, callId, details: p.details } : null
  },
}

export const AGENT_HOOK_SPECS: Record<AgentId, AgentHookSpec> = {
  'claude-code': claudeSpec,
  codex: codexSpec,
  opencode: opencodeSpec,
  pi: piSpec,
}

/** Normalize one raw bridge-posted payload into the shared event, or null when
 *  the agent is unknown or the payload isn't a tracked event. */
export function normalizeAgentHookPayload(
  agentId: string,
  terminalId: string,
  payload: Record<string, unknown>,
): AgentHookEvent | null {
  const spec = AGENT_HOOK_SPECS[agentId as AgentId]
  if (!spec) return null
  const fields = spec.normalize(payload)
  if (!fields) return null
  const turnId = payloadTurnId(payload)
  return { terminalId, agentId: agentId as AgentId, raw: payload, turnId, ...fields }
}
