import type { AgentAsk } from './ask'
import type { AgentId } from './registry'
import type { AgentActivity, AgentBackgroundWork, AgentStatus } from './session'

/** One visible turn of an agent conversation. Tool calls, reasoning, injected
 *  context and other machine records are deliberately not messages. */
export interface AgentConversationMessage {
  role: 'user' | 'assistant'
  text: string
  /** ISO timestamp, when the session store records one. */
  createdAt?: string
  /** The files that go with it and a chat previews (`previewTypeOf`), by the
   *  ids `agents.preview` takes: an absolute path on the runtime's machine, or
   *  the store's own id for an image pasted into the CLI. */
  files?: string[]
}

/** An agent the panel's agent started to work for it, as its CLI recorded it.
 *  Its own conversation is read like the panel's (`subagentId`). */
export interface AgentSubagent {
  /** The CLI's id for it. */
  id: string
  /** What it was asked to do, in a few words. */
  title: string
  /** Which kind of agent, as the CLI calls it. */
  kind?: string
  /** ISO timestamp. */
  startedAt: string
  /** Its record ends in a final answer, or in a stop. */
  finished: boolean
  /** The tool it runs now: its name and what it works on, on one line. */
  doing?: string
}

/** A file of a chat, for a client that previews it. */
export interface AgentFilePreview {
  /** Its media type (`image/png`, `text/markdown`). */
  type: string
  /** Base64: an image (whole unless a smaller one was asked for), the start of a text. */
  data: string
}

/** What an edit tool's call changed in one file, as the call says it. */
export interface AgentFileEdit {
  /** Relative to the checkout when it is in it. */
  path: string
  additions: number
  deletions: number
  /** Its lines, each after `+`, `-` or a space; `@@` begins another place. */
  diff: string
  /** `diff` is only its start; the counts are of all of it. */
  cut?: true
}

/** A tool call of the agent, from its start on, as its hooks reported it
 *  (`AgentHookSpec.toolUses`, the same for every CLI). Kept only in the
 *  runtime's memory: what ran before it started has no steps. */
export interface AgentStep {
  /** The CLI's id for the call. */
  id: string
  /** `running` until its end was reported, also while it goes on in the
   *  background; `stopped`: the turn or the agent ended first. */
  state: 'running' | 'done' | 'failed' | 'stopped'
  /** It runs, or ran, on beside the turn. */
  background?: true
  /** The tool's name as the CLI calls it. */
  tool: string
  /** What it worked on (a command, a path, a pattern), one line. */
  subject?: string
  /** What for, in the agent's words. */
  description?: string
  /** All of what it was asked (a script, a task) when that is more. */
  detail?: string
  /** The end of what it returned; not for an edit that was made. */
  output?: string
  /** What an edit tool changed, by file; absent when it failed. */
  edits?: AgentFileEdit[]
  /** The file it made or looked at that a chat previews: an absolute path, as
   *  in a message's `files`. */
  file?: string
  /** When it started, and when it ended (ISO). */
  at: string
  endedAt?: string
}

/** Steps a chat shows together before message `before` (the message count:
 *  at the end); a ghost stands for steps that ran before the runtime kept
 *  them (`agentStepGroups`). */
export interface AgentStepGroup {
  before: number
  steps: AgentStep[]
  ghost: boolean
}

/** A prompt on its way to a panel's agent, kept by the runtime from the moment
 *  a client sends it until the agent takes it (then it is gone: the
 *  conversation shows it as a message) or does not. Runtime memory only. */
export interface AgentPrompt {
  /** The runtime's id for it. */
  id: string
  /** As it was sent (empty for a prompt of only attachments). */
  text: string
  /** Files that go with it: absolute paths on the runtime's machine. */
  attachments: string[]
  /** `queued`: waits, in order, for the agent to be able to take a prompt.
   *  `sending`: typed, waiting for its turn to start (at most one).
   *  `failed`: typed and no turn started; it may still be in the terminal's
   *  input, so nothing more is typed until a turn starts or it is
   *  withdrawn. */
  state: 'queued' | 'sending' | 'failed'
  /** It does not wait for the turn: the turn is interrupted for it. */
  now?: true
  /** Why a `failed` prompt was not taken. */
  error?: string
}

/** A panel's agent conversation as the `agents.conversation` channel carries
 *  it: the messages and the agent's state, read together, so a turn that
 *  ended arrives with its reply. A message's id is its index. */
export interface AgentConversation {
  /** Changes when the adapter clears or selects another conversation. */
  generation: number
  /** Null while the panel hosts no agent. */
  status: AgentStatus | null
  /** What it does beyond that; absent while it only thinks or idles. */
  activity?: AgentActivity | null
  /** What it asks and a client can answer (`agents.answer`); absent when it
   *  asks nothing or only its terminal can. */
  ask?: AgentAsk
  canReceivePrompt: boolean
  /** How many earlier messages were left out (`AgentConversationPart`): the
   *  index of `messages[0]`. Absent when none were. */
  start?: number
  messages: AgentConversationMessage[]
  /** The panel's steps in the order they came. */
  steps: AgentStep[]
  /** When the runtime began keeping steps (ISO): turns before it have none. */
  stepsSince: string
  /** The prompts on their way to the agent, oldest first. */
  prompts: AgentPrompt[]
  /** The agents it started, oldest first; absent when there are none. */
  subagents?: AgentSubagent[]
  /** What works beside its turn now, commands and agents; absent when nothing
   *  does. */
  background?: AgentBackgroundWork[]
}

/** The part of a conversation a client asks for: its `latest` messages, and
 *  those from index `from` on when that is earlier. Without `latest`, all. */
export interface AgentConversationPart {
  latest?: number
  from?: number
}

/** A change to an `AgentConversation`: the messages from index `from` on are
 *  replaced by `messages` (a turn appended), or, with `append`, message
 *  `from` got that text added and `messages` follow it (a reply growing; only
 *  for a client that asked for a part). `from` counts in what the client has. The steps
 *  from `stepsFrom` on by `steps`, and the prompts all at once. */
export interface AgentConversationChange {
  generation?: number
  status?: AgentStatus | null
  activity?: AgentActivity | null
  ask?: AgentAsk | null
  canReceivePrompt?: boolean
  from?: number
  append?: string
  messages?: AgentConversationMessage[]
  stepsFrom?: number
  steps?: AgentStep[]
  stepsSince?: string
  prompts?: AgentPrompt[]
  subagents?: AgentSubagent[]
  background?: AgentBackgroundWork[]
}

const sameMessage = (a: AgentConversationMessage, b: AgentConversationMessage): boolean =>
  a.role === b.role && a.text === b.text && a.createdAt === b.createdAt && a.files?.join('\0') === b.files?.join('\0')

const sameStep = (a: AgentStep, b: AgentStep): boolean =>
  a === b || JSON.stringify(a) === JSON.stringify(b)

/** Where `after` stops sharing `before`'s items, or null when it does not. */
function firstChange<T>(before: readonly T[], after: readonly T[], same: (a: T, b: T) => boolean): number | null {
  let from = 0
  const shared = Math.min(before.length, after.length)
  while (from < shared && same(before[from], after[from])) from++
  return from < before.length || from < after.length ? from : null
}

/** The change from `before` to `after`, or null when nothing changed. */
export function diffAgentConversation(before: AgentConversation, after: AgentConversation, opts: { append?: boolean } = {}): AgentConversationChange | null {
  const change: AgentConversationChange = {}
  if (before.generation !== after.generation) change.generation = after.generation
  if (before.status !== after.status) change.status = after.status
  if (JSON.stringify(before.activity ?? null) !== JSON.stringify(after.activity ?? null)) change.activity = after.activity ?? null
  if (JSON.stringify(before.ask) !== JSON.stringify(after.ask)) change.ask = after.ask ?? null
  if (before.canReceivePrompt !== after.canReceivePrompt) change.canReceivePrompt = after.canReceivePrompt
  const from = firstChange(before.messages, after.messages, sameMessage)
  if (from !== null) {
    change.from = from
    const [old, next] = [before.messages[from], after.messages[from]]
    const grew = opts.append && old && next && next.text.startsWith(old.text) && sameMessage({ ...old, text: next.text }, next)
    if (grew) change.append = next.text.slice(old.text.length)
    change.messages = after.messages.slice(grew ? from + 1 : from)
  }
  const stepsFrom = firstChange(before.steps, after.steps, sameStep)
  if (stepsFrom !== null) {
    change.stepsFrom = stepsFrom
    change.steps = after.steps.slice(stepsFrom)
  }
  if (before.stepsSince !== after.stepsSince) change.stepsSince = after.stepsSince
  if (JSON.stringify(before.prompts) !== JSON.stringify(after.prompts)) change.prompts = after.prompts
  if (JSON.stringify(before.subagents ?? []) !== JSON.stringify(after.subagents ?? [])) change.subagents = after.subagents ?? []
  if (JSON.stringify(before.background ?? []) !== JSON.stringify(after.background ?? [])) change.background = after.background ?? []
  return Object.keys(change).length > 0 ? change : null
}

export function applyAgentConversationChange(conversation: AgentConversation, change: AgentConversationChange): AgentConversation {
  const subagents = change.subagents ?? conversation.subagents
  const background = change.background ?? conversation.background
  const activity = change.activity !== undefined ? change.activity : conversation.activity
  const ask = change.ask !== undefined ? change.ask : conversation.ask
  const grown = change.from !== undefined && change.append !== undefined ? conversation.messages[change.from] : undefined
  return {
    generation: change.generation ?? conversation.generation,
    status: change.status !== undefined ? change.status : conversation.status,
    ...(activity ? { activity } : {}),
    ...(ask ? { ask } : {}),
    canReceivePrompt: change.canReceivePrompt ?? conversation.canReceivePrompt,
    ...(conversation.start ? { start: conversation.start } : {}),
    messages: change.from !== undefined
      ? [...conversation.messages.slice(0, change.from), ...(grown ? [{ ...grown, text: grown.text + change.append }] : []), ...(change.messages ?? [])]
      : conversation.messages,
    steps: change.stepsFrom !== undefined
      ? [...conversation.steps.slice(0, change.stepsFrom), ...(change.steps ?? [])]
      : conversation.steps,
    stepsSince: change.stepsSince ?? conversation.stepsSince,
    prompts: change.prompts ?? conversation.prompts,
    ...(subagents ? { subagents } : {}),
    ...(background?.length ? { background } : {}),
  }
}

/** What identifies one agent CLI session on the runtime host that ran it.
 *  Hook events carry the transcript path for some CLIs; a persisted resume
 *  stamp does not, so every session store also locates a session from
 *  `sessionId` (+ `cwd`). */
export interface AgentSessionLocator {
  agentId: AgentId
  sessionId: string
  cwd?: string
  transcriptPath?: string
  leafId?: string | null
  /** An agent this session started whose conversation its CLI keeps inside
   *  the session, not in one of its own. */
  subagentId?: string
}
