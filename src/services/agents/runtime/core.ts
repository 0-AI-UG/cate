// The agents service core: hook ingestion, pid presence,
// change history, prompt context, the terminal agents (terminal.ts), the
// panel states over them and the prompts on their way to them (prompts.ts). Agents publish their notification events through
// the workspace's notifications.

import type { PatchHistory } from '@workspace/repository/runtime'
import type { FlowContent, RelationRoleOf } from '@workspace/relations/contract'
import path from 'node:path'
import { createHash } from 'node:crypto'
import { RpcError } from '@kernel/rpc/contract'
import { asObject } from '@kernel/state/contract'
import { createJsonStateFile } from '@kernel/state/node'
import type { Logger } from '@kernel/log/contract'
import type {
  AgentAnswer,
  AgentAsk,
  AgentChangesSnapshot,
  AgentConversationMessage,
  AgentFilePreview,
  AgentPrompt,
  AgentHookAgentState,
  AgentHookConfig,
  AgentId,
  AgentSendResult,
  AgentSession,
  AgentStep,
  AgentSubagent,
  PanelAgentState,
} from '../contract'
import type { StoredAgentChange } from './changes/store'
import { createChangedLineTotals } from './changes/lineTotals'
import { createAgentHooks, type AgentHooks, type AgentHooksDeps } from './hooks/agentHooks'
import { createAgentPresenceTracker, type AgentPresenceTracker, type ProcTree } from './presence'
import { createAgentPanels, type AgentPanels, type AgentPanelSource } from './panels'
import { createSettledAgentPanels, type SettledAgentPanels } from './settle'
import type { NotificationEvent } from '@workspace/notifications/contract'
import { createAgentConversations, type AgentConversations } from './conversations'
import { createAgentPrompts, type AgentPrompts } from './prompts'
import { createConversationLog, type ConversationLog } from './sessions/conversationLog'
import { createPromptContext, type AgentsDocument, type PromptContext, type PromptSkills } from './promptContext'

export interface TrustGate {
  isTrusted(): boolean
  /** Throws `RpcError('untrusted')`. */
  requireTrusted(): void
}

/** The machine settings the agents service reads. */
export interface AgentsSettingsReader {
  agentHookInjection(): AgentHookConfig
}

export interface AgentsCoreDeps {
  /** Canonical workspace root. */
  root: string
  /** `dataPaths(dataDir).agents`: holds `hooks/` and `changes/`. */
  agentsDir: string
  /** Whether an agent's CLI is on the computer (`AgentHooksDeps`). */
  installed?: (agentId: AgentId) => boolean
  patchHistory?: PatchHistory
  pullRequestNumber?: (cwd: string) => number | undefined
  trust: TrustGate
  settings: AgentsSettingsReader
  document: AgentsDocument
  /** Canonicalizes a checkout (the root when omitted) and refuses anything but
   *  the root or one of its worktree checkouts. */
  resolveCheckout(cwd: string | undefined): Promise<string>
  /** Publishes a notification event (the workspace's notifications). */
  notify(event: NotificationEvent): void
  /** A fresh process-table snapshot (the terminal service's scanner). */
  snapshot(): Promise<ProcTree>
  /** Flushes editors connected to a panel before its prompt is sent. */
  flushConnected?(panelId: string): Promise<void>
  /** What a panel gives as context, from its session. */
  panelContent(panelId: string): Promise<FlowContent | null>
  /** Where clients can open a file the panel's conversation shows (the
   *  workspace's files: `readable`). */
  readableFile(file: string | { name: string; bytes: Uint8Array }, panelId: string): Promise<string>
  /** The workspace's skills, for prompt context. */
  skills: PromptSkills
  /** Each panel type's relation role, for prompt context. */
  relationRole: RelationRoleOf
  /** Coding agents run in panels of the type (definition `hostsAgent`). */
  hostsAgent(type: string): boolean
  log?: Logger
  /** Tests: the host home dir and hook internals. */
  homeDir?: string
  hookOptions?: Partial<Pick<AgentHooksDeps, 'nodePath' | 'sessionStores' | 'titleRetryDelaysMs'>>
  isAlive?: (pid: number) => boolean
}

/** What the terminal agents (terminal.ts) are built from. */
export interface AgentsBase {
  readonly root: string
  readonly settings: AgentsSettingsReader
  readonly document: AgentsDocument
  readonly hooks: AgentHooks
  readonly presence: AgentPresenceTracker
  readonly notifications: { publish(event: NotificationEvent): void }
  readonly promptContext: PromptContext
}

/** What the core asks of the terminal agents. */
export interface AgentTerminals extends AgentPanelSource {
  /** Submits a prompt as the user would, with files that go with it. `anyway`:
   *  also while its turn seems to run, never at a question. */
  send(panelId: string, prompt: string, attachments?: readonly string[], anyway?: boolean): Promise<AgentSendResult>
  /** Stops the agent's turn as the person would (Esc, Ctrl-C). */
  interrupt(panelId: string): Promise<AgentSendResult>
  /** What an interrupt would stop: the agent's turn, or a question it waits
   *  on; null when neither, also while it only compacts or starts. */
  interruptible(panelId: string): 'turn' | 'question' | null
  /** What the agent asks now that a client can answer for the person. */
  ask(panelId: string): AgentAsk | null
  /** Answers it as the person would in the terminal; ok once the agent has the
   *  answer. Refused when it asks something else by now. */
  answer(panelId: string, askId: string, answer: AgentAnswer): Promise<AgentSendResult>
  /** `subagentId`: here and below, of that agent it started. */
  conversation(panelId: string, log?: ConversationLog, subagentId?: string): Promise<{ session: AgentSession; messages: AgentConversationMessage[] } | null>
  /** Changes whenever the conversation may have (the session store's file
   *  times), or null when it cannot tell, so it is read on every look. */
  conversationStamp(panelId: string, subagentId?: string): Promise<string | null>
  /** The agents the panel's agent started, oldest first. */
  subagents(panelId: string): Promise<AgentSubagent[]>
  /** An image a message carries inside the session store. */
  image(panelId: string, id: string, subagentId?: string): Promise<AgentFilePreview | null>
  /** A tool call of a panel's agent, or of `subagentId` it started, began,
   *  went on in the background or ended: the step as it is now, known by its
   *  id and start. */
  onStep(listener: (panelId: string, step: AgentStep, subagentId?: string) => void): () => void
  /** The CLI replaced/cleared its visible conversation. */
  onConversationReset(listener: (panelId: string) => void): () => void
  /** Whether prompts are on their way to the panel's agent (prompts.ts). */
  notePromptsPending(panelId: string, pending: boolean): void
  dispose(): void
}

export interface AgentsCore extends AgentsBase {
  readonly trust: TrustGate
  readonly terminals: AgentTerminals
  readonly panels: AgentPanels
  /** The panel states as clients see them: waits settled (settle.ts). */
  readonly shownPanels: SettledAgentPanels
  readonly conversations: AgentConversations
  readonly prompts: AgentPrompts
  resolveCheckout(cwd: string | undefined): Promise<string>
  inspectHooks(cwd?: string): Promise<AgentHookAgentState[]>
  panel(panelId: string): PanelAgentState | null
  /** Where a file the panel's conversation shows can be opened. */
  openable(panelId: string, id: string, subagentId?: string): Promise<{ path: string }>
  /** Hands a prompt to the panel's prompts (prompts.ts): it goes out once
   *  the agent can take one, `now` by interrupting its turn. The caller
   *  checked that an agent is there. */
  send(panelId: string, prompt: string, attachments?: readonly string[], now?: boolean): AgentPrompt
  /** Takes back a queued or failed prompt; null when there is none. */
  withdraw(panelId: string, promptId: string): { prompt: string; attachments: string[] } | null
  /** Stops the turn of the panel's agent. */
  interrupt(panelId: string): Promise<AgentSendResult>
  /** Answers what the panel's agent asks (`AgentTerminals.answer`). */
  answer(panelId: string, askId: string, answer: AgentAnswer): Promise<AgentSendResult>
  /** Panels whose agent is running a turn. */
  busy(): string[]
  /** Panels an agent is present in, busy or not. */
  hosting(): string[]
  /** Recorded agent edits in a checkout, each with the panels that showed
   *  its session; an unchanged revision omits records. */
  changes(cwd: string, knownRevision?: string): Promise<AgentChangesSnapshot>
  cachedChanges(cwd: string): AgentChangesSnapshot | undefined
  dispose(): Promise<void>
}

export function createAgentsCore(deps: AgentsCoreDeps, createTerminals: (base: AgentsBase) => AgentTerminals): AgentsCore {
  // Keep the last displayed title when a source panel closes or is renamed
  // after its final edit. The daemon is the sole writer of this archive.
  const titles = createJsonStateFile<Record<string, string>>({
    file: path.join(deps.agentsDir, 'panel-titles.json'), defaults: {}, mode: 0o600,
    normalize: (raw) => Object.fromEntries(Object.entries(asObject(raw) ?? {}).filter((entry): entry is [string, string] => typeof entry[1] === 'string')),
  })
  titles.load()
  let titleRevision = ''
  const rememberTitles = () => {
    const next = { ...titles.get() }
    for (const panel of deps.document.panels()) if (deps.hostsAgent(panel.type)) next[panel.id] = panel.title
    const revision = createHash('sha256').update(JSON.stringify(next)).digest('hex')
    if (revision !== titleRevision) {
      titles.set(next)
      titleRevision = revision
    }
  }
  rememberTitles()
  const stopTitles = deps.document.onChange(rememberTitles)
  const presence = createAgentPresenceTracker({ snapshot: deps.snapshot, isAlive: deps.isAlive })
  const hooks = createAgentHooks({
    hooksDir: path.join(deps.agentsDir, 'hooks'),
    changesDir: path.join(deps.agentsDir, 'changes'),
    patchHistory: deps.patchHistory,
    pullRequestNumber: deps.pullRequestNumber,
    panelTitle: (panelId) => deps.document.panel(panelId)?.title,
    homeDir: deps.homeDir,
    isTrusted: () => deps.trust.isTrusted(),
    installed: deps.installed,
    ...deps.hookOptions,
    onPost: ({ terminalId, agentId, pid, sessionId, starts }) =>
      presence.notePost(terminalId, agentId, pid, { id: sessionId, starts }),
    onChangeError: (error) => deps.log?.warn('could not capture agent edits', error),
  })
  const notifications = { publish: (event: NotificationEvent) => deps.notify(event) }
  /** The conversations prompt context reads, so each is parsed on from where
   *  the last prompt left it; gone with the conversation or its agent. */
  const contextLogs = new Map<string, ConversationLog>()
  const contextLog = (panelId: string): ConversationLog => {
    const log = contextLogs.get(panelId) ?? createConversationLog()
    contextLogs.set(panelId, log)
    return log
  }
  const promptContext = createPromptContext({
    document: deps.document,
    relationRole: deps.relationRole,
    skills: deps.skills,
    panelContent: deps.panelContent,
    agent: (panelId) => {
      const state = terminals.state(panelId)
      return state?.present && state.agentName
        ? { name: state.agentName, conversation: async () => (await terminals.conversation(panelId, contextLog(panelId)))?.messages ?? null }
        : null
    },
    flushConnected: deps.flushConnected,
  })
  const base: AgentsBase = { root: deps.root, settings: deps.settings, document: deps.document, hooks, presence, notifications, promptContext }
  const terminals = createTerminals(base)
  terminals.onConversationReset((panelId) => { contextLogs.delete(panelId) })
  terminals.onChange((panelId) => { if (!terminals.state(panelId)?.present) contextLogs.delete(panelId) })
  const lineTotals = createChangedLineTotals({
    read: async (checkout) => (await hooks.listChangesForTotals(checkout)).map(resolve),
    onChange: (panelIds) => { for (const panelId of panelIds) panels.refresh(panelId) },
    log: deps.log,
  })
  const panels = createAgentPanels(terminals, {
    contextSentAt: (panelId) => promptContext.sentAt(panelId),
    changedLines: (panelId) => lineTotals.of(panelId),
  })
  promptContext.onSent((panelId) => panels.refresh(panelId))
  const prompts = createAgentPrompts({ panels, terminals })
  const shownPanels = createSettledAgentPanels(panels, (panelId) => prompts.onItsWay(panelId))
  prompts.onChange((panelId) => terminals.notePromptsPending(panelId, prompts.of(panelId).some((prompt) => prompt.state !== 'failed')))
  const conversations = createAgentConversations({ panels, terminals, prompts })

  const resolve = ({ terminalId: _terminalId, panelId, ...rest }: StoredAgentChange) => ({
    ...rest, panelIds: panelId ? [panelId] : [],
    ...(panelId && titles.get()[panelId] ? { panelTitles: { ...rest.panelTitles, [panelId]: titles.get()[panelId] } } : {}),
  })
  async function changes(cwd: string, knownRevision?: string): Promise<AgentChangesSnapshot> {
    const [storeRevision, knownTitles] = knownRevision?.split(':') ?? []
    const checkout = await deps.resolveCheckout(cwd)
    const requestedTitles = titleRevision
    let snapshot = await hooks.readChanges(checkout, knownTitles === requestedTitles ? storeRevision : undefined)
    if (!snapshot.records && requestedTitles !== titleRevision) snapshot = await hooks.readChanges(checkout)
    const revision = `${snapshot.revision}:${titleRevision}`
    return snapshot.records ? { revision, records: snapshot.records.map(resolve) } : { revision }
  }

  // Totals follow each checkout's recorded edits; on start, the checkouts the
  // open agent panels work in are read once.
  const reloadLines = (cwd: string | undefined) => {
    deps.resolveCheckout(cwd).then((checkout) => lineTotals.reload(checkout), () => {})
  }
  const stopLineWatch = hooks.onChanges(reloadLines)
  const checkouts = new Set<string | undefined>([undefined])
  for (const panel of deps.document.panels()) {
    if (deps.hostsAgent(panel.type) && panel.worktreeId) checkouts.add(deps.document.worktreePath(panel.worktreeId))
  }
  for (const checkout of checkouts) reloadLines(checkout)

  return {
    ...base,
    trust: deps.trust,
    terminals,
    panels,
    shownPanels,
    conversations,
    prompts,
    resolveCheckout: (cwd) => deps.resolveCheckout(cwd),
    cachedChanges(cwd) {
      const snapshot = hooks.cachedChanges(cwd)
      return snapshot?.records ? { revision: `${snapshot.revision}:${titleRevision}`, records: snapshot.records.map(resolve) } : undefined
    },
    async inspectHooks(cwd) {
      deps.trust.requireTrusted()
      return hooks.inspectWorkspace(await deps.resolveCheckout(cwd))
    },
    panel: (panelId) => panels.state(panelId),
    send(panelId, prompt, attachments, now) {
      deps.trust.requireTrusted()
      return prompts.send(panelId, prompt, attachments, now)
    },
    withdraw(panelId, promptId) {
      deps.trust.requireTrusted()
      return prompts.withdraw(panelId, promptId)
    },
    async openable(panelId, id, subagentId) {
      const file = await conversations.file(panelId, id, subagentId)
      if (!file) throw new RpcError('rejected', 'The conversation does not show this file any more.')
      return { path: await deps.readableFile('path' in file ? file.path
        : { name: `pasted.${file.type.replace(/^image\//, '').replace('jpeg', 'jpg')}`, bytes: file.bytes }, panelId) }
    },
    async interrupt(panelId) {
      deps.trust.requireTrusted()
      if (!panels.state(panelId)) return { ok: false, error: 'agent-panel-not-found' }
      return terminals.interrupt(panelId)
    },
    async answer(panelId, askId, answer) {
      deps.trust.requireTrusted()
      return terminals.answer(panelId, askId, answer)
    },
    busy: () => Object.values(panels.all()).filter((state) => state.status === 'running').map((state) => state.panelId),
    hosting: () => Object.values(panels.all()).filter((state) => state.present).map((state) => state.panelId),
    changes,
    dispose() {
      stopLineWatch()
      lineTotals.dispose()
      stopTitles()
      titles.dispose()
      conversations.dispose()
      prompts.dispose()
      shownPanels.dispose()
      panels.dispose()
      terminals.dispose()
      return hooks.dispose()
    },
  }
}
