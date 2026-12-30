// `cate.agent.*` service handlers. The router validates
// arguments; handlers resolve each panel to its agent.

import { RpcError } from '@kernel/rpc/contract'
import type { CateServiceHandlers } from '@kernel/api/contract'
import type { agentApi } from '../contract/api'
import { AGENT_DEFS, agentHooksIssue, agentPhase, isPromptAttachments, type AgentAnswer, type AgentHooksIssue, type AgentId, type AgentPromptSent, type AgentStartRequest, type PanelAgentState } from '../contract'
import type { AgentsCore } from './core'
import type { AgentStarter } from './start'

/** The panel's prompts on their way, without their attachments. */
function promptsOf(agents: AgentsCore, panelId: string) {
  return agents.prompts.of(panelId).map(({ attachments: _attachments, ...prompt }) => prompt)
}

/** Why no prompt goes out to a present agent, and what the caller can do:
 *  without its hooks no prompt could be confirmed, so none is ever typed. */
const BLOCKED: Record<AgentHooksIssue, string> = {
  off: 'agent-integration-off: turn on its Cate integration (Settings), or type into it with cate terminal type',
  outside: 'agent-outside-workspace: it runs outside the workspace, where Cate installs no hooks; start it inside the workspace, or type into it with cate terminal type',
  unconfirmed: 'agent-integration-unconfirmed: it may be showing a question, or need an update; check its screen with cate terminal read',
}

interface AgentSummary {
  panelId: string
  title: string
  agentId: AgentId | null
  agentName: string | null
  state: string
  canReceivePrompt: boolean
  /** Why no prompt goes out until a person acts (`BLOCKED`). */
  blocked?: string
  prompts: ReturnType<typeof promptsOf>
}

/** What it asks the person, whose answer it waits for. */
const asks = (state: PanelAgentState): string =>
  `agent-asks: ${state.activity?.kind === 'asking' ? state.activity.message : 'it waits for an answer'} (answer in Cate, or look with cate terminal read)`

function summary(agents: AgentsCore, state: PanelAgentState): AgentSummary {
  const issue = state.present ? agentHooksIssue(state) : null
  const blocked = issue ? BLOCKED[issue] : agentPhase(state) === 'blocked' ? asks(state) : null
  return {
    panelId: state.panelId,
    title: agents.document.panel(state.panelId)?.title ?? '',
    agentId: state.agentId,
    agentName: state.agentName,
    // Open but not yet at its prompt: starting, as a started agent is.
    state: state.present && state.status === 'notRunning' ? 'starting' : state.status,
    canReceivePrompt: state.canReceivePrompt,
    ...(blocked ? { blocked } : {}),
    prompts: promptsOf(agents, state.panelId),
  }
}

/** A started agent before its CLI is observed: listed and waited for, not
 *  yet prompted. */
function startingSummary(agents: AgentsCore, { panelId, agentId }: { panelId: string; agentId: AgentId }): AgentSummary {
  return {
    panelId,
    title: agents.document.panel(panelId)?.title ?? '',
    agentId,
    agentName: AGENT_DEFS[agentId].displayName,
    state: 'starting',
    canReceivePrompt: false,
    prompts: promptsOf(agents, panelId),
  }
}

/** Every agent panel `list` and `wait` see, starting ones last. */
function agentSummaries(agents: AgentsCore, starter: AgentStarter): AgentSummary[] {
  const starting = starter.starting()
  const startingIds = new Set(starting.map((started) => started.panelId))
  return [
    ...liveAgents(agents).filter((state) => !startingIds.has(state.panelId)).map((state) => summary(agents, state)),
    ...starting.map((started) => startingSummary(agents, started)),
  ]
}

const isStarting = (starter: AgentStarter, panelId: string): boolean =>
  starter.starting().some((started) => started.panelId === panelId)

/** Reading or interrupting an agent that is still starting fails with a hint. */
function refuseStarting(starter: AgentStarter, panelId: string): void {
  if (isStarting(starter, panelId)) {
    throw new RpcError('rejected', 'agent-starting: wait until it is ready with cate agent wait')
  }
}

/** An agent panel to list, send and wait: an agent CLI is open in the
 *  terminal (from the moment its process shows), or one ran there. */
const isAgentPanel = (state: PanelAgentState | null): state is PanelAgentState =>
  !!state && (state.present || state.status !== 'notRunning')

function liveAgents(agents: AgentsCore): PanelAgentState[] {
  return Object.values(agents.panels.all()).filter(isAgentPanel)
}

/** Why `panelId` is no agent panel. */
function notAnAgent(agents: AgentsCore, panelId: string): RpcError {
  if ([...agents.terminals.panelIds()].includes(panelId)) {
    return new RpcError('gone', `no-agent-in-terminal: start one there with cate agent start --panel ${panelId}, or use cate terminal read, type and press on it`)
  }
  return new RpcError('gone', 'agent-panel-not-found')
}

function live(agents: AgentsCore, panelId: string): PanelAgentState {
  const state = agents.panels.state(panelId)
  if (isAgentPanel(state)) return state
  throw notAnAgent(agents, panelId)
}

/** Starts an agent for a caller panel (a client: none), placing it on a
 *  canvas when asked: `cate agent start` and the agents capability. */
export function startAgent(starter: AgentStarter, callerPanelId: string | undefined, request: AgentStartRequest) {
  const { canvasPanelId, position, at, ...args } = request
  const placement = at ? { at } : canvasPanelId ? { near: canvasPanelId, ...(position ? { position } : {}) } : undefined
  return starter.start(callerPanelId, { ...args, ...(placement ? { placement } : {}) })
}

/** A prompt to a live agent panel, the one path for every caller
 *  (`cate agent send`, the capability, other modules): the runtime takes it
 *  and sends it once the agent can take one. Refused only when nothing ever
 *  could take it; what happens next shows in the panel's prompts. `now`:
 *  a running turn is interrupted for it. */
export function sendToAgent(agents: AgentsCore, starter: AgentStarter, panelId: string, prompt: string, attachments?: string[], now?: boolean): AgentPromptSent {
  // Still starting: it waits with the prompts before it.
  const state = isStarting(starter, panelId) ? null : live(agents, panelId)
  if (state && !state.present) throw new RpcError('gone', 'agent-not-running')
  // Unconfirmed hooks may still turn out to work, so that prompt waits.
  const issue = state && agentHooksIssue(state)
  if (issue && issue !== 'unconfirmed') throw new RpcError('rejected', BLOCKED[issue])
  if (attachments !== undefined && !isPromptAttachments(attachments)) throw new RpcError('rejected', 'invalid-attachments')
  const { id, state: sent, now: interrupts } = agents.send(panelId, prompt, attachments, now)
  return { promptId: id, state: sent === 'sending' ? 'sent' : interrupts && agents.terminals.interruptible(panelId) ? 'interrupting' : 'queued' }
}

/** Takes back a queued or failed prompt, the one path for every caller
 *  (`cate agent withdraw`, the capability): its text and attachments. A
 *  failed prompt's text may still be in the agent's input. */
export function withdrawFromAgent(agents: AgentsCore, starter: AgentStarter, panelId: string, promptId: string): { prompt: string; attachments: string[] } {
  if (!isStarting(starter, panelId)) live(agents, panelId)
  const withdrawn = agents.withdraw(panelId, promptId)
  if (!withdrawn) throw new RpcError('gone', 'prompt-not-found')
  return withdrawn
}

/** Stops a live agent panel's turn: `cate agent interrupt` and the capability. */
export async function interruptAgent(agents: AgentsCore, panelId: string): Promise<{ ok: true }> {
  live(agents, panelId)
  const result = await agents.interrupt(panelId)
  if (!result.ok) throw new RpcError('rejected', result.error)
  return { ok: true }
}

/** Answers what a live agent panel asks, for the person. */
export async function answerAgent(agents: AgentsCore, panelId: string, askId: string, answer: AgentAnswer): Promise<{ ok: true }> {
  live(agents, panelId)
  const result = await agents.answer(panelId, askId, answer)
  if (!result.ok) throw new RpcError('rejected', result.error)
  return { ok: true }
}

export function createAgentApiHandlers(agents: AgentsCore, starter: AgentStarter): CateServiceHandlers<typeof agentApi> {
  return {
    start: (args, ctx) => startAgent(starter, ctx.caller.panelId, args as AgentStartRequest),

    types: () => starter.types(),

    list: () => agentSummaries(agents, starter),

    async read({ panelId }) {
      refuseStarting(starter, panelId)
      const state = live(agents, panelId)
      if (!state.session) throw new RpcError('rejected', 'no-agent-session')
      let conversation: Awaited<ReturnType<typeof agents.terminals.conversation>>
      try {
        conversation = await agents.terminals.conversation(panelId)
      } catch {
        throw new RpcError('rejected', 'agent-conversation-unavailable')
      }
      if (!conversation) throw new RpcError('gone', 'agent-conversation-not-found')
      return { ...summary(agents, state), session: conversation.session, messages: conversation.messages }
    },

    wait: ({ panelIds, timeoutSeconds }, ctx) => waitForAgents(agents, starter, panelIds ?? [], timeoutSeconds, ctx.signal),

    send: async ({ targetPanelId, prompt, now }) => sendToAgent(agents, starter, targetPanelId, prompt, undefined, now),

    withdraw: async ({ targetPanelId, promptId }) => withdrawFromAgent(agents, starter, targetPanelId, promptId),

    interrupt: async ({ targetPanelId }) => {
      refuseStarting(starter, targetPanelId)
      return interruptAgent(agents, targetPanelId)
    },
  }
}

function waitForAgents(agents: AgentsCore, starter: AgentStarter, panelIds: string[], timeoutSeconds: number, signal: AbortSignal) {
  type Result = { agents: AgentSummary[]; timedOut: boolean }
  return new Promise<Result>((resolve, reject) => {
    let settled = false
    const finish = (outcome: Result | RpcError): void => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      off()
      signal.removeEventListener('abort', onAbort)
      if (outcome instanceof RpcError) reject(outcome)
      else resolve(outcome)
    }
    // A starting agent is waited for: it becomes ready once its CLI is up.
    const selected = (): AgentSummary[] | string => {
      const available = agentSummaries(agents, starter)
      if (panelIds.length === 0) return available
      const picked = panelIds.map((id) => available.find((entry) => entry.panelId === id))
      const missing = panelIds.find((_, index) => !picked[index])
      return missing === undefined ? picked as AgentSummary[] : missing
    }
    // Nothing more to wait for: at its prompt with its prompts gone out, or
    // one not taken holding them, or only a person can go on (both show why).
    // Once that lasts, as every client is told: the next turn may follow at once.
    const lasts = ({ panelId }: AgentSummary): boolean => {
      const [now, shown] = [agents.panels.state(panelId), agents.shownPanels.all()[panelId]]
      return !!now && !!shown && agentPhase(now) === agentPhase(shown)
    }
    const ready = (entry: AgentSummary): boolean => lasts(entry) && (entry.blocked !== undefined
      || entry.canReceivePrompt && (entry.prompts.length === 0 || entry.prompts.some((prompt) => prompt.state === 'failed')))
    const check = (): void => {
      const entries = selected()
      if (typeof entries === 'string') { finish(notAnAgent(agents, entries)); return }
      if (entries.every(ready)) finish({ agents: entries, timedOut: false })
    }
    const onAbort = (): void => finish(new RpcError('timeout', 'wait cancelled'))
    const offPanels = agents.panels.subscribe(check)
    const offShown = agents.shownPanels.subscribe(check)
    const offPrompts = agents.prompts.onChange(check)
    const off = (): void => { offPanels(); offShown(); offPrompts() }
    const timer = setTimeout(() => {
      const available = agentSummaries(agents, starter)
      const entries = panelIds.length > 0 ? available.filter((entry) => panelIds.includes(entry.panelId)) : available
      finish({ agents: entries, timedOut: true })
    }, timeoutSeconds * 1_000)
    signal.addEventListener('abort', onAbort)
    check()
  })
}
