// Agent hook declarations: the per-CLI specs that turn each agent CLI's
// hook, extension or plugin surface into one normalized event stream. Each
// entry says how Cate's code reaches the CLI (through the terminal's
// environment), how a raw payload normalizes into an AgentHookEvent, which
// tool call it reports starting and completing (the spans change capture
// attributes writes to), and how a user interrupt
// ends a turn. Raw payloads are read here and nowhere else.
//
// The injection and payload contracts are pinned live against the installed
// CLIs by the agent hook contract suite; the shapes here follow it. Pure.

import type { AgentId } from './registry'
import { covers, permissionAsk, planAsk, promptAsk, questionsAsk, type AgentAskContent } from './ask'
import { toolName, toolRequest } from './tools'
import { launcherFiles } from './launcher'
import { CODEX_LAUNCHER_FILES, CODEX_LAUNCHER_FOLDER } from './codexBridge'
import { CLAUDE_MODULE_ENV, CLAUDE_MODULE_FILES, CLAUDE_MODULE_FOLDER } from './claudeModule'

// ---------------------------------------------------------------------------
// Env contract — planted on every PTY by the daemon; echoed back by hooks
// (hook handlers inherit the PTY env, which is the terminal↔event correlation).
// ---------------------------------------------------------------------------

export const CATE_HOOK_ENDPOINT_ENV = 'CATE_HOOK_ENDPOINT'
export const CATE_HOOK_TOKEN_ENV = 'CATE_HOOK_TOKEN'
/** The node that runs what a launcher starts: none is sure to be on PATH. */
export const CATE_HOOK_NODE_ENV = 'CATE_HOOK_NODE'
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
  /** The CLI asks the person, and will say when that is answered. */
  | 'permission-wait'
  /** An idempotent "the turn is running" re-assertion: a request was
   *  answered, or a tool call started or ended. */
  | 'turn-resume'
  /** What the agent is doing changed (`tool`, `compacting`, `error`), with no edge of the turn itself. */
  | 'activity'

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
  /** What the agent asks, in a few words, when the CLI says. With `turn-end`,
   *  what it offers to go on with: it is at its prompt all the same. With
   *  `activity`, what it asks while it works on. */
  permission?: string
  /** The same for a client that lets the person answer there; absent when only
   *  the terminal can. */
  ask?: AgentAskContent
  /** The CLI's id of what is asked, and with `turn-resume` of what was
   *  answered; without one, an answer is to all it asks. */
  askId?: string
  /** The tool call that asks, when it started already. */
  askCall?: string
  /** turn-end only: a user interrupt. Completion is silent. */
  interrupted?: true
  /** turn-end only: neither a completion nor an interrupt (a dialog of the
   *  CLI's own closed). Silent. */
  silent?: true
  /** turn-start only: the CLI started the turn itself (background work
   *  ended), so no prompt anyone sent was taken. */
  automatic?: true
  /** The agent it is about, one this one started: its asking and its end say
   *  nothing about the turn. `runsOn`: beside the turn that started it, and
   *  after it. */
  subagent?: { id: string; started?: true; runsOn?: true; done?: true }
  /** A tool call that started, or with `done` ended. */
  tool?: AgentHookTool
  /** turn-end only: all that still runs in the background, when the CLI says. */
  background?: AgentHookBackground[]
  /** Background work that ended, by its ids. */
  backgroundEnded?: string[]
  /** The CLI's own word on what it does now, whatever was reported before. */
  state?: 'working' | 'blocked' | 'idle'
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
  /** When it started (epoch ms), from a CLI that does not wait for Cate. */
  startedAt?: number
}

export type NormalizedHookFields = Pick<AgentHookEvent, 'kind' | 'sessionId'> &
  Partial<Pick<AgentHookEvent, 'cwd' | 'transcriptPath' | 'leafId' | 'permission' | 'ask' | 'askId' | 'askCall' | 'interrupted' | 'silent' | 'conversationReset'
    | 'tool' | 'compacting' | 'compactionError' | 'error' | 'state' | 'turnId' | 'automatic' | 'subagent' | 'background' | 'backgroundEnded'>>

// ---------------------------------------------------------------------------
// Injection declarations
// ---------------------------------------------------------------------------

/** Leave a file (null), delete Cate's own, or rewrite a shared one without
 *  Cate's entries. */
export type AgentHookStrip = null | { delete: true } | { content: string }

/** A variable that brings Cate's code to a CLI beside what the person has in
 *  it themselves. `folder`: where the code is; what is there from another Cate
 *  goes. */
export interface AgentCodeVariable {
  name: string
  /** Its value with Cate's code; null when what is there cannot be kept. */
  with(value: string | undefined, folder: string, delimiter: string): string | null
  /** Its value without; undefined when that leaves nothing. */
  without(value: string, delimiter: string): string | undefined
}

/** The folders a `PATH`-like variable lists, without Cate's of that name. */
export const foldersWithout = (value: string | undefined, name: string, delimiter: string): string[] =>
  (value ?? '').split(delimiter).filter((one) => one && one.split(/[\\/]/).filter(Boolean).at(-1) !== name)

export interface AgentHookSpec {
  /** The commands of a turn that ends run on. */
  commandsRunOn?: true
  /** The CLI's hooks report it at its prompt as it opens. One that sends none
   *  until its first prompt counts as at its prompt once booted (the status
   *  machine's AGENT_BOOT_MS). */
  reportsAtLaunch: boolean
  /** Cate's code for the CLI, in Cate's own data folder: its files, by path
   *  under `folder`, and what of a terminal's environment brings them to it,
   *  wherever it runs: a variable the CLI reads, or a launcher, a command of
   *  Cate's under the CLI's own name, first on the PATH. */
  code: { folder: string; files: Readonly<Record<string, string>>; via: 'launcher' | AgentCodeVariable }
  /** What Cate once wrote into checkouts, and takes out of them: `strip` gives
   *  the file without it, or null when there is nothing of Cate's. */
  leftover: { relPath: string; strip(existing: string): AgentHookStrip }
  /** What Cate's code inside the CLI takes from Cate, besides the answers to
   *  what it asks (`runtime/hooks/links.ts`); everything else is typed.
   *  `prompts` go to a session, so the first one, which opens it, is typed.
   *  `interrupts: 'afterKey'`: only when the person's key did nothing. */
  takes: { prompts?: true; interrupts: true | 'afterKey' }
  /** The key that closes the menu of an offer (`turn-end` with `ask`) its
   *  terminal leaves open when a client goes on from there; nothing where it
   *  was closed already. */
  leftoverMenu?: string
  /** Normalize one raw payload posted by this agent's bridge. Null = drop
   *  (an event Cate doesn't track). */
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
  /** Several calls of one reply ask at once, each reported right away and
   *  shown in order. The others ask one after another. */
  asksAtOnce?: true
  /** The CLI re-announces turn-start while a turn is already running (so a
   *  repeated turn-start without a turn id is the same turn, not a new one). */
  repeatsTurnStart?: boolean
}

/** In everything Cate generates for a CLI, and so in what it once wrote into
 *  a checkout. */
export const CATE_HOOK_MARKER = 'cate-hook'

const str = (v: unknown): string | null => (typeof v === 'string' ? v : null)
const obj = (v: unknown): Record<string, unknown> =>
  v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}

/** The `permission` field for a permission-wait, from the CLI's own wording. */
function permission(detail: unknown): Pick<AgentHookEvent, 'permission'> {
  return typeof detail === 'string' && detail.trim() ? { permission: detail.trim() } : {}
}

/** The same with what a client can answer; `always`: what else it can allow. */
function requested(name: string | null, input: unknown, always?: string): Pick<AgentHookEvent, 'permission' | 'ask'> {
  const ask = permissionAsk(name, input, always)
  return { ...permission(toolRequest(name, input)), ...(ask ? { ask } : {}) }
}

/** What a question tool asks. */
function questioned(input: unknown): Pick<AgentHookEvent, 'permission' | 'ask'> {
  const ask = questionsAsk(input)
  return { permission: question(input), ...(ask ? { ask } : {}) }
}

/** A plan that waits for the person's word. */
function planned(plan: unknown, always?: string): Pick<AgentHookEvent, 'permission' | 'ask'> {
  const ask = planAsk(plan, always)
  return { permission: 'The plan is ready for your approval.', ...(ask ? { ask } : {}) }
}

/** The turn id a payload carries, in any CLI's spelling. */
function payloadTurnId(p: Record<string, unknown>): string | undefined {
  return str(p.turn_id) ?? str(p.turnId) ?? undefined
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

/** What a payload of Cate's code in the CLI asks (claude, codex): the call's
 *  id, and what a client can answer. */
const asked = (p: Record<string, unknown>, always?: string): Pick<AgentHookEvent, 'permission' | 'ask' | 'askId' | 'askCall'> => ({
  ...(toolName(str(p.tool_name) ?? '') === 'Question' ? questioned(p.tool_input)
    : p.tool_name === 'ExitPlanMode' ? planned(obj(p.tool_input).plan, always)
    : requested(str(p.tool_name), p.tool_input, always)),
  ...(p.answerable === false ? { ask: undefined } : {}),
  askId: str(p.ask_id) ?? undefined, askCall: str(p.tool_use_id) ?? undefined,
})

/** What an agent the panel's agent started says about itself (claude, codex):
 *  what it asks, that it goes on, that it ended. Its turn ids and transcript
 *  are its own. */
function childAgentEvent(p: Record<string, unknown>, id: string): NormalizedHookFields | null {
  const base = { sessionId: str(p.session_id), turnId: undefined }
  switch (p.hook_event_name) {
    case 'Ask': return { kind: 'permission-wait', ...base, subagent: { id }, ...asked(p), ask: undefined }
    case 'AskEnd': return { kind: 'activity', ...base, subagent: { id }, askId: str(p.ask_id) ?? undefined }
    case 'SubagentStop': return { kind: 'activity', ...base, subagent: { id, done: true } }
    case 'SubagentStart': return { kind: 'activity', ...base, subagent: { id, started: true } }
    case 'PreToolUse': return { kind: 'activity', ...base, subagent: { id }, ...hookTool(p) }
    case 'PostToolUse': case 'PostToolUseFailure': case 'PermissionDenied':
      return { kind: 'activity', ...base, subagent: { id }, ...hookTool(p, true) }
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
// What Cate once put into the person's hook files: codex's hooks.json, and
// claude's settings.local.json, which has the same shape.
// ---------------------------------------------------------------------------

/** One matcher-group of an event. */
interface HookGroup {
  matcher?: unknown
  hooks?: Array<{ type?: unknown; command?: unknown }>
  [k: string]: unknown
}

/** A file that was all Cate's. */
const ownFile = (existing: string): AgentHookStrip => existing.includes(CATE_HOOK_MARKER) ? { delete: true } : null

interface SharedHooksJson {
  hooks?: Record<string, HookGroup[]>
  [k: string]: unknown
}

/**
 * Drop OUR bridge entries from every tracked event, preserving every user
 * entry and field, and prune events left empty by the removal. Returns { content } when anything of ours was removed, or null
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
// claude: a module of Cate's inside the CLI (claudeModule.ts) says what Claude
// itself knows of its turns and questions and passes on its tool hooks, with
// session_id/transcript_path/cwd on every payload.
// ---------------------------------------------------------------------------

/** Where Cate used to put hooks of its own. */
const CLAUDE_SETTINGS_EVENTS = [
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
  // Its own abort leaves a running command behind.
  takes: { interrupts: 'afterKey' },
  asksAtOnce: true,
  code: { folder: CLAUDE_MODULE_FOLDER, files: CLAUDE_MODULE_FILES, via: {
    name: CLAUDE_MODULE_ENV,
    with: (value, folder, delimiter) => [...foldersWithout(value, CLAUDE_MODULE_FOLDER, delimiter), folder].join(delimiter),
    without: (value, delimiter) => foldersWithout(value, CLAUDE_MODULE_FOLDER, delimiter).join(delimiter) || undefined,
  } },
  leftover: { relPath: '.claude/settings.local.json', strip: (existing) => stripSharedHooksFile(existing, CLAUDE_SETTINGS_EVENTS) },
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
      // A turn nobody's prompt started: background work ended, or it goes on.
      case 'TurnStart': return { kind: 'turn-start', ...base, ...(!str(p.prompt)?.trim() || endedTasks(p.prompt).length ? { automatic: true as const } : {}) }
      case 'TurnEnd': return {
        kind: 'turn-end', ...base, ...claudeBackground(p),
        ...(p.interrupted === true ? { interrupted: true as const } : p.error !== undefined ? { error: words(p.error) ?? 'The request failed.' } : {}),
      }
      case 'State': return p.state === 'working' || p.state === 'blocked' || p.state === 'idle' ? { kind: 'activity', ...base, state: p.state } : null
      case 'Ask': return { kind: 'permission-wait', ...base, ...asked(p, claudeAlways(p)) }
      case 'AskEnd': return { kind: 'turn-resume', ...base, askId: str(p.ask_id) ?? undefined }
      case 'UserPromptSubmit': {
        const ended = endedTasks(p.prompt)
        return ended.length ? { kind: 'activity', ...base, backgroundEnded: ended.map(({ id }) => id) } : null
      }
      case 'PreToolUse': return { kind: 'turn-resume', ...base, ...hookTool(p) }
      case 'PostToolUse':
      case 'PostToolUseFailure':
      case 'PermissionDenied': {
        const { tool } = hookTool(p, true)
        const background = claudeTask(p)
        return { kind: 'turn-resume', ...base, ...(tool ? { tool: { ...tool, input: p.tool_input, ...(background ? { background } : {}) } } : {}) }
      }
      // Claude also summarizes on its own, mostly ahead of time beside the
      // turn or while it idles, uses that at a later prompt or never, and says
      // no end: it takes prompts all along. Only what the person asked for
      // keeps it busy.
      case 'PreCompact': return p.trigger === 'auto' ? null : { kind: 'activity', ...base, compacting: true }
      case 'PostCompact': return { kind: 'activity', ...base, compacting: false }
      case 'SessionEnd': return { kind: 'session-end', ...base, ...(p.reason === 'clear' ? { conversationReset: true as const } : {}) }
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

const CLAUDE_SCOPES: Readonly<Record<string, string>> = {
  session: 'until this session ends', localSettings: 'in this project', projectSettings: 'in this project', userSettings: 'in every project',
}

/** What Claude's own "don't ask again" changes (`suggestions`); nothing when
 *  Cate cannot tell all of it. */
function claudeAlways(p: Record<string, unknown>): string | undefined {
  if (p.tool_name === 'ExitPlanMode') return 'Edits to files, until this session ends'
  const updates = (Array.isArray(p.suggestions) ? p.suggestions : []).map(obj).map((update): string | null => {
    const scope = CLAUDE_SCOPES[str(update.destination) ?? '']
    if (!scope) return null
    if (update.type === 'setMode' && update.mode === 'acceptEdits') return `Edits to files, ${scope}`
    if (update.type === 'addDirectories' && Array.isArray(update.directories)) return `Work in ${update.directories.join(', ')}, ${scope}`
    if (update.type !== 'addRules' || update.behavior !== 'allow' || !Array.isArray(update.rules)) return null
    return `${update.rules.map(obj).map(({ toolName: tool, ruleContent }) => covers(str(tool) ?? 'Tool', str(ruleContent) ?? undefined)).join('; ')}, ${scope}`
  })
  return updates.length && updates.every((update) => update !== null) ? updates.join('. ') : undefined
}

// ---------------------------------------------------------------------------
// codex: each terminal's Codex has a server of its own, and Cate's client of
// it (codexBridge.ts) says what the server knows of its turns, calls and
// questions, with session_id/transcript_path/cwd on every payload.
// ---------------------------------------------------------------------------

/** Where Cate used to put hooks of its own. */
const CODEX_HOOK_EVENTS = [
  'SessionStart', 'UserPromptSubmit', 'PermissionRequest', 'PreToolUse', 'PostToolUse', 'PreCompact', 'PostCompact', 'Stop', 'Interrupt',
]

/** Why a turn failed, in the provider's own words when they come as its JSON. */
function failure(error: unknown): string {
  let said: unknown
  try { said = obj(obj(JSON.parse(str(error) ?? '')).error).message } catch { /* words as they are */ }
  return words(said) ?? words(error) ?? 'The request failed.'
}

/** What `acceptForSession`, or the rule Codex proposes, allows from now on. */
function codexAlways(p: Record<string, unknown>): string | undefined {
  if (Array.isArray(p.rule)) return `Commands that start with ${p.rule.join(' ')}, in every project`
  return p.for_session !== true ? undefined
    : p.tool_name === 'apply_patch' ? 'Edits to these files, until this session ends' : 'This command, until this session ends'
}

const codexSpec: AgentHookSpec = {
  leftoverMenu: '\x1b',
  reportsAtLaunch: true,
  takes: { prompts: true, interrupts: true },
  asksAtOnce: true,
  commandsRunOn: true,
  code: { folder: CODEX_LAUNCHER_FOLDER, files: CODEX_LAUNCHER_FILES, via: 'launcher' },
  leftover: { relPath: '.codex/hooks.json', strip: (existing) => stripSharedHooksFile(existing, CODEX_HOOK_EVENTS) },
  normalize: (p) => {
    const child = childAgent(p)
    if (child) {
      const event = childAgentEvent(p, child)
      return event?.subagent?.started ? { ...event, subagent: { ...event.subagent, runsOn: true } } : event
    }
    const base = {
      sessionId: str(p.session_id),
      cwd: str(p.cwd) ?? undefined,
      transcriptPath: str(p.transcript_path) ?? undefined,
    }
    switch (p.hook_event_name) {
      case 'SessionStart': return { kind: 'session-start', ...base }
      case 'TurnStart': return { kind: 'turn-start', ...base }
      case 'TurnEnd': return {
        kind: 'turn-end', ...base,
        ...(p.interrupted === true ? { interrupted: true as const } : p.error !== undefined ? { error: failure(p.error) } : {}),
        // Its plan mode ends with the turn, and a menu of the terminal's.
        ...(str(p.plan) ? { ...planned(p.plan), askId: str(p.ask_id) ?? undefined } : {}),
      }
      case 'Ask': {
        const what = asked(p, codexAlways(p))
        if (p.standing !== true) return { kind: 'permission-wait', ...base, ...what }
        return what.ask?.kind === 'questions' ? { kind: 'activity', ...base, ...what, ask: { ...what.ask, standing: true } } : null
      }
      case 'AskEnd': return { kind: 'turn-resume', ...base, askId: str(p.ask_id) ?? undefined }
      case 'PreToolUse': return { kind: 'turn-resume', ...base, ...hookTool(p) }
      // One that ends after its turn says nothing about the turn that runs.
      case 'PostToolUse': return { kind: p.turn_id === undefined ? 'activity' : 'turn-resume', ...base, ...hookTool(p, true) }
      case 'PreCompact': return { kind: 'activity', ...base, compacting: true }
      case 'PostCompact': return { kind: 'activity', ...base, compacting: false }
      default: return null
    }
  },
  toolCall: (p) => p.hook_event_name === 'PostToolUse' ? snakeCaseToolCall(p, str(p.session_id)) : null,
  toolStart: (p) => p.hook_event_name === 'PreToolUse'
    ? { ...snakeCaseToolCall(p, str(p.session_id)), ...(typeof p.started_at_ms === 'number' ? { startedAt: p.started_at_ms } : {}) } : null,
  toolUses: (p) => p.hook_event_name === 'PreToolUse' ? snakeCaseToolUse(p, 'start')
    : p.hook_event_name === 'PostToolUse' ? snakeCaseToolUse(p, 'end', obj(p.tool_response).status === 'failed' ? { failed: true } : {}) : [],
}

// ---------------------------------------------------------------------------
// opencode — an in-process plugin, which OPENCODE_CONFIG_CONTENT brings.
// EVERY exported factory is invoked, not just the default, hence the single
// named export.
//
// The plugin forwards only the four bus events Cate tracks; the bus is
// otherwise chatty (message parts, plugin.added, catalog.updated…).
// ---------------------------------------------------------------------------

/** What its "always" allows: the patterns it names, while its server runs. */
function opencodeAlways(p: Record<string, unknown>): string | undefined {
  const patterns = Array.isArray(p.always) ? p.always.filter((pattern) => typeof pattern === 'string') : []
  return patterns.length ? `${patterns.map((pattern) => covers(str(p.permission) ?? 'Tool', pattern)).join('; ')}, until OpenCode closes` : undefined
}

const OPENCODE_PLUGIN_FOLDER = 'cate-hook-opencode', OPENCODE_PLUGIN_FILE = 'cate-hook.js'
/** OpenCode's configuration from the environment, which it reads beside the
 *  person's files, the plugins of all together. */
const OPENCODE_CONFIG: AgentCodeVariable = {
  name: 'OPENCODE_CONFIG_CONTENT',
  with(value, folder) {
    const config = opencodeConfig(value || '{}')
    if (!config) return null
    const file = `${folder}/${OPENCODE_PLUGIN_FILE}`.replaceAll('\\', '/')
    return JSON.stringify({ ...config, plugin: [...config.plugin, `file://${file.startsWith('/') ? '' : '/'}${encodeURI(file)}`] })
  },
  without(value) {
    const config = opencodeConfig(value)
    if (!config) return value
    const { plugin, ...rest } = config
    return plugin.length || Object.keys(rest).length ? JSON.stringify({ ...rest, ...(plugin.length ? { plugin } : {}) }) : undefined
  },
}
/** What the variable says, without Cate's plugin; null when it does not parse. */
function opencodeConfig(value: string): { plugin: unknown[]; [key: string]: unknown } | null {
  try {
    const config: unknown = JSON.parse(value)
    if (!config || typeof config !== 'object' || Array.isArray(config)) return null
    const { plugin } = config as { plugin?: unknown }
    return { ...config, plugin: (Array.isArray(plugin) ? plugin : []).filter((one) => !String(one).endsWith(`/${OPENCODE_PLUGIN_FOLDER}/${OPENCODE_PLUGIN_FILE}`)) }
  } catch { return null }
}

const OPENCODE_PLUGIN_SOURCE = `// cate-hook — generated by Cate (agent integration); do not edit.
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
/** What Cate wants next, of \`askId\` when given; null when nothing for now, and
 *  undefined when there will be nothing more. */
async function command(askId, hello) {
  for (;;) {
    try {
      const response = await fetch(ENDPOINT + "/commands", {
        method: "POST",
        headers: { "content-type": "application/json", authorization: "Bearer " + TOKEN },
        body: JSON.stringify({ agentId: "opencode", terminalId: process.env.${CATE_TERMINAL_ID_ENV} ?? null, pid: process.pid, askId, hello }),
      })
      return response.status === 204 ? null : response.status === 200 ? await response.json() : undefined
    } catch (error) {
      if (/refused/i.test(String(error?.cause?.code ?? error?.code ?? ""))) return undefined
      await new Promise((resolve) => setTimeout(resolve, 1000))
    }
  }
}
/** As the person's prompt: with what they last chose in that session. */
async function submit(client, text, id) {
  const { data } = await client.session.messages({ path: { id }, query: { limit: 50 } })
  const last = data?.findLast(({ info }) => info.role === "user")?.info
  await client.session.promptAsync({ path: { id }, body: {
    ...(last?.agent ? { agent: last.agent } : {}), ...(last?.model ? { model: last.model } : {}), ...(last?.variant ? { variant: last.variant } : {}),
    parts: [{ type: "text", text }],
  } })
}
/** The session that last worked. */
let active
async function obey(client) {
  if (await command(undefined, true) !== null) return
  for (;;) {
    const next = await command()
    if (next === undefined) return
    if (next?.kind === "prompt") void submit(client, next.text, next.sessionId).catch(() => {})
    const id = next?.sessionId ?? active
    if (next?.kind === "interrupt" && id) void client.session.abort({ path: { id } }).catch(() => {})
  }
}
const asked = new Set()
/** Cate's answer, unless it is given in the terminal before. */
async function answered(id) {
  asked.add(id)
  while (asked.has(id)) {
    const next = await command(id)
    if (next === undefined) return undefined
    if (next?.kind === "answer") return next.answer
  }
}
async function permit(client, sessionID, permissionID) {
  const answer = await answered(permissionID)
  if (answer) await client.postSessionIdPermissionsPermissionId({ path: { id: sessionID, permissionID },
    body: { response: answer.kind !== "allow" ? "reject" : answer.always ? "always" : "once" } })
}
/** The client plugins get has no call of its own for this one. */
async function reply(client, requestID) {
  const answer = await answered(requestID)
  if (answer) await client._client.post({ url: "/question/{requestID}/reply", path: { requestID }, body: { answers: answer.answers }, headers: { "content-type": "application/json" } })
}
export const CateHookBridge = async ({ client }) => {
  if (!ENDPOINT || !TOKEN) return {}
  void obey(client).catch(() => {})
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
      if (event.type === "permission.asked") void permit(client, props.sessionID, props.id).catch(() => {})
      if (event.type === "question.asked") void reply(client, props.id).catch(() => {})
      if (/^(permission|question)\\.re/.test(event.type)) asked.delete(props.requestID)
      if (event.type === "session.status" && props.status?.type === "busy" && !SUBAGENT_SESSIONS.has(props.sessionID)) active = props.sessionID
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
      let fromSubagent = false
      if (toolStarted) running.add(part.callID)
      if (toolEnded) running.delete(part.callID)
      if (part && !toolStarted && !toolEnded && part.type !== "compaction") return
      if (parentID && !toolStarted && !toolEnded) {
        // What it asks the person is the terminal's to answer.
        if (!/^(permission|question)\\./.test(event.type)) return
        fromSubagent = true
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
          always: props.always ?? null,
          questions: props.questions ?? null,
          requestID: props.requestID ?? (/\\.asked$/.test(event.type) ? props.id : null) ?? null,
          callID: props.tool?.callID ?? null,
          reply: props.reply ?? null,
          ...(fromSubagent ? { fromSubagent } : {}),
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
  takes: { prompts: true, interrupts: true },
  asksAtOnce: true,
  reportsAtLaunch: false,
  code: { folder: OPENCODE_PLUGIN_FOLDER, files: { [OPENCODE_PLUGIN_FILE]: OPENCODE_PLUGIN_SOURCE }, via: OPENCODE_CONFIG },
  leftover: { relPath: '.opencode/plugin/cate-hook.js', strip: ownFile },
  normalize: (p) => {
    // An agent it started: its calls are its own.
    if (str(p.parentID)) return null
    const base = { sessionId: str(p.sessionID), cwd: str(p.directory) ?? undefined }
    const id = str(p.requestID) ? { askId: str(p.requestID)! } : {}
    const asked = { ...id, ...(str(p.callID) ? { askCall: str(p.callID)! } : {}) }
    /** What an agent it started asks is answered in the terminal. */
    const own = ({ ask, ...said }: Pick<AgentHookEvent, 'permission' | 'ask'>) => ({ ...said, ...(ask && p.fromSubagent !== true ? { ask } : {}) })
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
        const callId = str(part.callID), name = str(part.tool), state = obj(part.state)
        if (part.type !== 'tool' || !callId || !name) return null
        return { kind: 'activity', ...base, tool: { id: callId, name, ...(state.status === 'running' ? { input: state.input } : { done: true as const }) } }
      }
      case 'question.asked': return { kind: 'permission-wait', ...base, ...own(questioned(p)), ...asked }
      case 'question.replied':
      case 'question.rejected': return { kind: 'turn-resume', ...base, ...id }
      case 'permission.asked': return { kind: 'permission-wait', ...base, ...own(requested(str(p.permission), p.metadata, opencodeAlways(p))), ...asked }
      // A "reject" ends the turn as an interrupt of the person's does: the
      // session goes idle right after, with no word of why.
      case 'permission.replied': return { kind: 'turn-resume', ...base, ...id, ...(p.reply === 'reject' ? { interrupted: true as const } : {}) }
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

/** Its commands beside the agent itself, which take no extension. */
const PI_COMMANDS = ['install', 'remove', 'uninstall', 'update', 'list', 'config', 'auth', 'mcp']
const PI_EXTENSION_FILE = 'cate-hook.ts'
const PI_LAUNCHER_SH = `case $1 in ${PI_COMMANDS.join('|')}) exec "$real" "$@" ;; esac
exec "$real" --extension "\${0%/*}/${PI_EXTENSION_FILE}" "$@"
`
const PI_LAUNCHER_JS = `run(${JSON.stringify(PI_COMMANDS)}.includes(args[0]) ? args : ["--extension", path.join(here, "${PI_EXTENSION_FILE}"), ...args])
`

// Pi's extension runs inside the CLI; no subprocess or global config.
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
    calls.set(event.toolCallId, { id: event.toolCallId, name: event.toolName, input: event.args })
    return post(event, ctx, { toolName: event.toolName, toolCallId: event.toolCallId, input: event.args })
  })
  pi.on("tool_execution_end", (event, ctx) => {
    const input = calls.get(event.toolCallId)?.input
    calls.delete(event.toolCallId)
    clearTimeout(progress.get(event.toolCallId)?.timer)
    progress.delete(event.toolCallId)
    return post(event, ctx, { toolName: event.toolName, toolCallId: event.toolCallId, input,
      result: event.result, isError: event.isError, executed: typeof event.durationMs === "number" })
  })
  if (started) return
  /** What Cate wants next, of \`askId\` when given; null when nothing for now,
   *  and undefined when there will be nothing more. */
  let link
  const command = async (askId, hello) => {
    const { signal } = link
    while (!signal.aborted) {
      try {
        const response = await fetch(endpoint + "/commands", { method: "POST", headers, signal,
          body: JSON.stringify({ agentId: "pi", terminalId, pid: process.pid, askId, hello }) })
        return response.status === 204 ? null : response.status === 200 ? await response.json() : undefined
      } catch (error) {
        if (/refused/i.test(String(error?.cause?.code ?? error?.code ?? ""))) return undefined
        await new Promise((resolve) => setTimeout(resolve, 1000))
      }
    }
  }
  const obey = async (ctx) => {
    if (await command(undefined, true) !== null) return
    for (;;) {
      const next = await command()
      if (next === undefined) return
      if (next?.kind === "prompt") pi.sendUserMessage(next.text)
      if (next?.kind === "interrupt") stop(ctx)
    }
  }
  /** Nothing is asked any more, and the turn is over. */
  const stop = (ctx) => {
    for (const { close } of [...open]) close(undefined)
    ctx.abort()
  }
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
  // Pi says of a prompt only its title: what it asks is noted as an extension
  // asks, and Cate's answer closes it as the person's would. One object holds
  // every extension's prompts.
  const open = new Set()
  const prompts = new WeakSet()
  const noted = (ctx) => {
    if (!ctx.hasUI || prompts.has(ctx.ui)) return
    prompts.add(ctx.ui)
    for (const kind of ["select", "confirm", "input"]) {
      const ask = ctx.ui[kind]
      ctx.ui[kind] = (title, asked, options) => {
        const dismissed = new AbortController()
        const signal = options?.signal ? AbortSignal.any([options.signal, dismissed.signal]) : dismissed.signal
        const prompt = { id: crypto.randomUUID(), kind, title, ...(kind === "select" ? { options: asked } : { message: asked }) }
        return new Promise((resolve, reject) => {
          const entry = { prompt, close: (answer) => {
            open.delete(entry)
            const [yes, no] = kind === "select" ? asked : [true, false]
            entry.said = { value: answer?.kind === "answers" ? answer.answers[0][0] : answer?.kind === "allow" ? yes : answer || kind === "confirm" ? no : undefined }
            dismissed.abort()
          } }
          open.add(entry)
          // Only once it is off the screen: Pi takes a prompt that opens before
          // for a part of this one, and reports neither.
          ask(title, asked, { ...options, signal }).then((said) => { open.delete(entry); resolve(entry.said ? entry.said.value : said) }, (error) => { open.delete(entry); reject(error) })
          void (async () => {
            while (open.has(entry)) {
              const next = await command(prompt.id)
              if (next === undefined) return
              if (next?.kind !== "answer" || !open.has(entry)) continue
              entry.close(next.answer)
              // A denial also stops the turn.
              if (next.answer.kind === "deny") stop(ctx)
            }
          })()
        })
      }
    }
  }
  /** The prompt on the screen, as Pi says it comes and goes. */
  let shown
  pi.on("session_start", (event, ctx) => {
    link?.abort()
    link = new AbortController()
    noted(ctx)
    if (ctx.hasUI) void obey(ctx)
    return post(event, ctx)
  })
  pi.on("session_shutdown", (event, ctx) => { link?.abort(); return post(event, ctx) })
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
  pi.on("ui_prompt_start", (event, ctx) => {
    shown = [...open].find(({ prompt }) => prompt.title === event.title)?.prompt ?? { id: crypto.randomUUID(), kind: event.kind }
    return post(event, ctx, { title: event.title, prompt: shown, calls: [...calls.values()] })
  })
  pi.on("ui_prompt_end", (event, ctx) => {
    const prompt = shown
    shown = undefined
    return post(event, ctx, { prompt, idle: ctx.isIdle() })
  })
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

const promptId = (p: Record<string, unknown>): Pick<AgentHookEvent, 'askId'> => str(obj(p.prompt).id) ? { askId: str(obj(p.prompt).id)! } : {}

/** What a Pi prompt asks, about the call that started last. */
function piAsk(p: Record<string, unknown>): Pick<AgentHookEvent, 'permission' | 'ask' | 'askId' | 'askCall'> {
  const call = Array.isArray(p.calls) && p.calls.length ? obj(p.calls.at(-1)) : null
  const ask = promptAsk(p.prompt, call)
  return { ...promptId(p), permission: (ask?.kind === 'permission' ? ask.request : ask?.kind === 'questions' ? ask.questions[0].question : str(p.title)) ?? 'The agent asks you a question.', ...(ask ? { ask } : {}), ...(str(call?.id) ? { askCall: str(call?.id)! } : {}) }
}

const piSpec: AgentHookSpec = {
  takes: { prompts: true, interrupts: true },
  reportsAtLaunch: true,
  agentsEndWithTurn: true,
  code: { folder: 'cate-hook-pi', files: { ...launcherFiles('pi', PI_LAUNCHER_SH, PI_LAUNCHER_JS), [PI_EXTENSION_FILE]: PI_EXTENSION_SOURCE }, via: 'launcher' },
  leftover: { relPath: '.pi/extensions/cate-hook.ts', strip: ownFile },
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
      case 'ui_prompt_start': return { ...base, kind: 'permission-wait', ...piAsk(p) }
      case 'ui_prompt_end': return p.idle === true ? { ...base, kind: 'turn-end', silent: true } : { ...base, kind: 'turn-resume', ...promptId(p) }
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
