import { channelStream, defineCapability, method } from '@kernel/rpc/contract'
import type { AgentAnswer } from './ask'
import type { AgentConversation, AgentConversationChange, AgentConversationPart, AgentFilePreview } from './conversation'
import type { AgentHookAgentState } from './hooks'
import type { PanelAgentState } from './session'
import type { AgentId } from './registry'
import type { AgentTypeInfo } from './launch'
import type { AgentAvailability, AgentSetupOperation } from './setup'
import type { PlaceTarget } from '@workspace/document/contract'
import type { UsageSummary, UsageSummaryInput } from './usage/types'

/** Starting an agent from a client, as `cate agent start` does from a
 *  terminal: a new terminal panel, placed on a canvas when asked. Without a
 *  prompt the agent opens its interactive session. */
export interface AgentStartRequest {
  prompt?: string
  /** Files that go with the prompt: absolute paths on the runtime's machine
   *  (a prompt of only attachments may be empty). */
  attachments?: string[]
  agentId?: AgentId
  title?: string
  worktreeId?: string
  newWorktree?: string
  /** An idle terminal panel to run in instead of a new one. */
  terminalPanelId?: string
  canvasPanelId?: string
  position?: { x: number; y: number }
  /** A spot the client already picked (the placement picker). */
  at?: PlaceTarget
}

/** What became of a prompt as it was sent. `sent`: it is being typed.
 *  `queued`: the agent cannot take it yet; it goes as a turn of its own.
 *  `interrupting`: the turn is being stopped, and it goes next. */
export interface AgentPromptSent {
  promptId: string
  state: 'sent' | 'queued' | 'interrupting'
}

/** Every panel hosting an agent, keyed by panel id. */
export type AgentPanelStates = Record<string, PanelAgentState>
/** A change to `AgentPanelStates`: null removes the panel. */
export type AgentPanelStatesChange = Record<string, PanelAgentState | null>

export function applyAgentPanelStatesChange(states: AgentPanelStates, change: AgentPanelStatesChange): AgentPanelStates {
  const next = { ...states }
  for (const [panelId, state] of Object.entries(change)) {
    if (state) next[panelId] = state
    else delete next[panelId]
  }
  return next
}

/** The agents service. Paths are absolute paths inside
 *  the workspace root or one of its worktree checkouts. */
export const agentsCapability = defineCapability('agents', {
  methods: {
    /** Installs or signs in to a CLI of the computer, in a terminal of this
     *  workspace. One already running, in any workspace, is returned instead. */
    setupBegin: method<{ agentId: AgentId; action: 'login' | 'install' }, AgentSetupOperation>({ mutates: true, timeoutMs: 60_000 }),
    /** Per-agent hook injection state of a checkout (defaults to the root). */
    inspectHooks: method<{ cwd?: string }, AgentHookAgentState[]>(),
    /** The agent a panel hosts, or null. */
    panel: method<{ panelId: string }, PanelAgentState | null>(),
    /** The context that flows to the panel, exactly as it is sent, whether or
     *  not its next prompt takes it (null: none does). */
    previewContext: method<{ panelId: string }, string | null>(),
    /** Agents running a turn right now (closing their panels interrupts them). */
    busy: method<void, { panelIds: string[] }>(),
    /** The same functions as `cate agent start / types / send / interrupt`. */
    start: method<AgentStartRequest, { panelId: string; agentId: AgentId | null }>({ mutates: true, timeoutMs: 90_000 }),
    types: method<void, AgentTypeInfo[]>({ timeoutMs: 60_000 }),
    /** The same function as `cate agent send`: the runtime takes the prompt
     *  and sends it once the agent can take one, after those before it; its
     *  outcome shows in the conversation's prompts. `attachments`: files that
     *  go with it, absolute paths on the runtime's machine (a prompt of only
     *  attachments may be empty). `now`: a running turn is interrupted for
     *  it, and it goes before what is queued. */
    send: method<{ panelId: string; prompt: string; attachments?: string[]; now?: boolean }, AgentPromptSent>({ mutates: true }),
    /** Takes back a queued or failed prompt (its text and attachments, for
     *  the composer); null when there is none. */
    withdraw: method<{ panelId: string; promptId: string }, { prompt: string; attachments: string[] }>({ mutates: true }),
    interrupt: method<{ panelId: string }, { ok: true }>({ mutates: true }),
    /** Answers what the agent asks (the conversation's `ask`) as the person
     *  would in its terminal. Rejects in words when it asks something else by
     *  now, or did not take the answer. */
    answer: method<{ panelId: string; askId: string; answer: AgentAnswer }, { ok: true }>({ mutates: true, timeoutMs: 60_000 }),
    /** A file the panel's conversation, or its subagent's, shows; null when
     *  it is gone or shown by neither. Only while that conversation is watched. `maxPixels`:
     *  how long an image's longer side needs to be; a larger one may come
     *  smaller, maybe as another image type. */
    preview: method<{ panelId: string; subagentId?: string; id: string; maxPixels?: number }, AgentFilePreview | null>({ timeoutMs: 60_000 }),
    /** Where a file `preview` would show can be opened: its own path when it is
     *  in the workspace, else that of a copy in the `.cate/tmp` of the
     *  panel's checkout. Rejects in words when it cannot. */
    openable: method<{ panelId: string; subagentId?: string; id: string }, { path: string }>({ mutates: true, timeoutMs: 60_000 }),
    /** The agent CLIs' usage in this workspace for a window, totalled per
     *  agent, model and period (a cold 90-day scan reads every transcript
     *  on the machine). */
    usage: method<UsageSummaryInput, UsageSummary>({ timeoutMs: 180_000 }),
  },
  streams: {
    /** What the workspace can start. */
    availability: channelStream<void, AgentAvailability, AgentAvailability>(),
    /** Every agent panel's state: a snapshot, then changes. */
    panels: channelStream<void, AgentPanelStates, AgentPanelStatesChange>(),
    /** A panel's agent conversation with its state, live while the agent
     *  works: a snapshot, then changes. With `subagentId`, that of an agent
     *  it started; with `latest`, only that part of it. */
    conversation: channelStream<{ panelId: string; subagentId?: string } & AgentConversationPart, AgentConversation, AgentConversationChange>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface WorkspaceCapabilityRegistry {
    agents: typeof agentsCapability
  }
}
