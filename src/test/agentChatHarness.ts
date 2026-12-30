// An agent's chat over the real runtime path: an agents core with one terminal
// panel, the hook endpoint, the conversation channel and the chat timeline the
// app renders. The terminal is the caller's: a stand-in that records payloads
// are posted for, or a real CLI's PTY (`cli`).

import { mkdir } from 'node:fs/promises'
import path from 'node:path'
import { panelDefinition } from '@panels/definitions'
import { AGENT_DEFS, AGENT_HOOK_SPECS, agentPhase, normalizeAgentHookPayload, type AgentAnswer, type AgentConversation, type AgentConversationMessage, type AgentHookEvent, type AgentId, type AgentPhase, type AgentSendResult, type AgentSessionLocator, type AgentSubagent, type AgentToolUse } from '@services/agents/contract'
import { createAgentApiHandlers } from '@services/agents/runtime/api'
import { createAgentsCore } from '@services/agents/runtime/core'
import type { AgentStarter } from '@services/agents/runtime/start'
import type { AgentsDocument } from '@services/agents/runtime/promptContext'
import { AGENT_SESSION_STORES } from '@services/agents/runtime/sessions'
import { createTerminalAgents, type AgentTerminalService, type TerminalAgents } from '@services/agents/runtime/terminal'
import { HeadlessScreen } from '@services/terminal/runtime/headlessScreen'
import { parseProgramStatus, PROGRAM_STATUS_REPLY, type ActivityScan, type EnvContributor, type ProgramStatus } from '@services/terminal/runtime'
import { createChatTimeline } from '@shells/mobile/core/chatTimeline'
import type { AgentCommand } from '@services/agents/runtime/hooks/links'
import { commandWords, type AgentTraceRecorder } from './agentTrace'
import type { MobileChat } from '@shells/mobile/contract'
import type { NotificationEvent } from '@workspace/notifications/contract'

export interface AgentChatHarness {
  /** The environment the agent's CLI starts in (hook endpoint and token). */
  env: Record<string, string>
  /** What the app's chat shows now. */
  chat(): MobileChat
  /** Every chat shown so far, each as it changed. */
  chats: MobileChat[]
  notifications: NotificationEvent[]
  /** What the CLI's hooks reported so far, as its adapter reads it: the
   *  lifecycle, and the tool calls with their whole input. */
  events: AgentHookEvent[]
  uses: AgentToolUse[]
  /** What the panel's agent means for the person now, as threads show it. */
  phase(): AgentPhase | null
  /** A hook payload, as the CLI's hook posts it; from process `pid`, and of
   *  another CLI, when it is not the panel's agent. */
  post(payload: object, from?: { pid: number; agentId?: AgentId }): Promise<void>
  /** A reply in the stand-in's session store. */
  reply(text: string): void
  /** All messages in the stand-in's session store. */
  stored(messages: AgentConversationMessage[]): void
  /** A prompt in the stand-in's session store. */
  prompt(text: string): void
  /** Input typed into the terminal. */
  type(data: string): void
  /** A prompt sent from a client, which waits its turn (prompts.ts). */
  send(prompt: string): void
  /** One sent now: a running turn is interrupted for it. */
  sendNow(prompt: string): void
  /** What `cate agent list` says of the panel, and `cate agent wait` when it
   *  returns. */
  listed(): Promise<AgentListed | undefined>
  waited(): Promise<{ timedOut: boolean; agents: AgentListed[] }>
  /** Answers what the chat asks now, as a client does. */
  answer(answer: AgentAnswer, askId?: string): Promise<AgentSendResult>
  /** Everything written to the terminal. */
  written: string[]
  /** What Cate did to the agent: `key:` typed into its terminal, or `prompt:`,
   *  `interrupt` and `answer:` given to Cate's code in the CLI. */
  did: string[]
  /** Every prompt the stand-in got, typed or as a command; `onPrompt` answers
   *  one as the CLI would. */
  typed: string[]
  onPrompt(answer: (text: string) => void): void
  /** The agents the stand-in's session store lists. */
  subagents: AgentSubagent[]
  /** Opens the chat of one of them: what it shows. */
  openSubagent(id: string): () => MobileChat
  /** The process scan sees the agent as `pid`, and under it `children`, each
   *  the parent of the next. */
  present(pid: number, children?: Array<[pid: number, name: string]>): void
  /** The process scan sees no agent any more. */
  gone(): void
  /** What the CLI declares about itself (OSC 7501). */
  declare(state: ProgramStatus['state'], app?: string): void
  /** Output the CLI wrote. */
  output(data: string): void
  dispose(): Promise<void>
}

interface AgentListed { state: string; canReceivePrompt: boolean; blocked?: string }

const TERMINAL = 'pty-1'
const PANEL = 'term'
/** The stand-in's process: above every pid the system gives. */
export const STAND_IN_PID = 9_000_001

export async function createAgentChatHarness(agentId: AgentId, directory: string, cli?: {
  cwd: string
  /** Where the real session store readers find the CLI's sessions. */
  homeDir: string
  /** Configures the CLI once Cate's hooks are in the checkout; its
   *  environment. */
  configure(): Promise<Record<string, string>>
  write(data: string): void
  /** Records the story (agentTrace.ts). */
  trace?: AgentTraceRecorder
}): Promise<AgentChatHarness> {
  const contributors = new Set<EnvContributor>()
  const inputs = new Set<(id: string, data: string) => void>()
  const outputs = new Set<(id: string, data: string) => void>()
  const activity = new Set<(scan: ActivityScan) => void>()
  const declares = new Set<(id: string, status: ProgramStatus) => void>()
  const declare = (status: ProgramStatus) => { for (const listener of declares) listener(TERMINAL, status) }
  // Reads a real CLI's declarations as the terminal service does.
  const screen = cli && new HeadlessScreen(120, 40, 0, (payload) => {
    const said = parseProgramStatus(payload)
    if (said === '?') cli.write(PROGRAM_STATUS_REPLY)
    else if (said) {
      if (said.app === agentId) cli.trace?.add({ declared: said.state })
      declare(said)
    }
  })
  const add = <T>(set: Set<T>, value: T) => { set.add(value); return () => { set.delete(value) } }
  const cwd = cli?.cwd ?? directory
  const typed: string[] = []
  const written: string[] = []
  const did: string[] = []
  let byPerson = false
  let input: string | null = null
  let answerPrompt: (text: string) => void = () => {}
  const subagents: AgentSubagent[] = []
  const terminal: AgentTerminalService = {
    registerEnvContributor: (contribute) => add(contributors, contribute),
    registerLaunchIntent: () => () => {},
    onInput: (listener) => add(inputs, listener),
    onOutput: (listener) => add(outputs, listener),
    onExit: () => () => {},
    onActivity: (listener) => add(activity, listener),
    onProgramStatus: (listener) => add(declares, listener),
    write: (id, data) => {
      written.push(data)
      if (!byPerson) {
        did.push(`key:${data}`)
        cli?.trace?.add({ did: `key:${data}` })
      }
      for (const listener of inputs) listener(id, data)
      if (cli) { cli.write(data); return }
      // The stand-in draws what is pasted, and takes it with Enter.
      const pasted = /^\x1b\[200~([\s\S]*)\x1b\[201~$/.exec(data)
      if (pasted) {
        input = pasted[1]
        setTimeout(() => { for (const listener of outputs) listener(id, data) }, 0)
      } else if (data === '\r' && input !== null) {
        const text = input
        input = null
        setTimeout(() => { typed.push(text); answerPrompt(text) }, 0)
      } else setTimeout(() => { for (const listener of outputs) listener(id, data) }, 0)
    },
    cwd: async () => cwd,
    read: async () => ({ alt: false, text: '' }),
    statuses: () => ({}),
  }
  const document: AgentsDocument = {
    panel: (id) => id === PANEL ? { id: PANEL, type: 'terminal', title: 'Terminal', fields: {} } : undefined,
    panels: () => [{ id: PANEL, type: 'terminal', title: 'Terminal', fields: {} }],
    relations: () => [],
    note: () => null, skill: () => null,
    worktreePath: () => undefined,
    setRelationContextMode: () => {},
    setTitleFromAgent: () => {},
    onChange: () => () => {},
  }
  let processes = { nameByPid: new Map<number, string>(), childrenByPid: new Map<number, number[]>() }
  const messages: AgentConversationMessage[] = []
  const notifications: NotificationEvent[] = []
  const store = AGENT_SESSION_STORES[agentId]
  let terminals!: TerminalAgents
  const core = createAgentsCore({
    root: cwd,
    agentsDir: path.join(directory, 'agents'),
    trust: { isTrusted: () => true, requireTrusted: () => {} },
    settings: { agentHookInjection: () => ({ [agentId]: 'on' }) },
    relationRole: (type) => panelDefinition(type)?.relation,
    panelContent: async () => null,
    ...(cli ? {} : { isAlive: (pid: number) => processes.nameByPid.has(pid) }),
    readableFile: async (file) => typeof file === 'string' ? file : file.name,
    skills: { automatic: () => [], mark: () => '', reference: async () => ({ description: '', path: null }) },
    hostsAgent: (type) => panelDefinition(type)?.hostsAgent === true,
    installed: (id) => id === agentId,
    document,
    resolveCheckout: async (checkout) => checkout ?? cwd,
    snapshot: async () => processes,
    notify: (event) => { notifications.push(event) },
    homeDir: cli?.homeDir ?? path.join(directory, 'home'),
    hookOptions: {
      titleRetryDelaysMs: [0],
      ...(cli ? {} : {
        sessionStores: {
          ...AGENT_SESSION_STORES,
          [agentId]: { ...store, files: undefined, title: async () => null, subagents: async () => [...subagents], subagentSession: async ({ session }: { session: AgentSessionLocator }, id: string) => ({ ...session, subagentId: id }), conversation: async () => [...messages] },
        },
      }),
    },
  }, (base) => terminals = createTerminalAgents(base, terminal, { stampsFile: path.join(directory, 'stamps.json'), env: () => ({}) }))

  const api = createAgentApiHandlers(core, { starting: () => [] } as unknown as AgentStarter)
  const ctx = { signal: new AbortController().signal } as Parameters<typeof api.wait>[1]
  const events: AgentHookEvent[] = []
  const uses: AgentToolUse[] = []
  const hookOffs = [core.hooks.subscribe((event) => { events.push(event) }), core.hooks.onToolUse((_terminalId, use) => { uses.push(use) })]

  await mkdir(cwd, { recursive: true })
  let env: Record<string, string> = { PATH: '/usr/bin' }
  if (cli) {
    await core.hooks.prepareWorkspace(cwd, {}, undefined, agentId)
    env = { ...await cli.configure() }
  }
  const scan = (pid: number, running: string | null) => {
    for (const listener of activity) {
      listener({ terminalId: TERMINAL, panelId: PANEL, pid, activity: running ? { type: 'running', processName: running } : { type: 'idle' }, readsInput: true, tree: processes })
    }
  }
  const present = (pid: number, children: Array<[pid: number, name: string]> = []) => {
    processes = {
      nameByPid: new Map([[pid, AGENT_DEFS[agentId].command], ...children]),
      childrenByPid: new Map(children.map(([child], index) => [index === 0 ? pid : children[index - 1][0], [child]])),
    }
    scan(pid, AGENT_DEFS[agentId].command)
  }
  const spawn = async () => {
    for (const contribute of contributors) {
      const extra = await contribute({ terminalId: TERMINAL, panelId: PANEL, cwd, launch: null, executable: '/bin/zsh', args: [], env })
      if (extra) env = { ...env, ...extra }
    }
  }
  await spawn()
  if (cli?.trace) env = { ...env, CATE_HOOK_ENDPOINT: await cli.trace.endpoint(env.CATE_HOOK_ENDPOINT) }

  const timeline = createChatTimeline()
  const chats: MobileChat[] = [timeline.update(null)]
  let off: (() => void) | null = null
  let traced = '[]'
  const subagentOffs: Array<() => void> = []
  const watch = () => {
    off ??= core.conversations.watch(PANEL, (conversation: AgentConversation) => {
      const read = JSON.stringify(conversation.messages)
      if (read !== traced) cli?.trace?.add({ messages: conversation.messages })
      traced = read
      const next = timeline.update(conversation)
      if (JSON.stringify(next) !== JSON.stringify(chats.at(-1))) chats.push(next)
    })
  }
  if (!cli) present(STAND_IN_PID)

  // The stand-in's side of the link (runtime/hooks/links.ts).
  const over = new AbortController()
  const asked = new Set<string>()
  const waitsFor = async (askId?: string): Promise<void> => {
    while (!over.signal.aborted) {
      const response = await fetch(`${env.CATE_HOOK_ENDPOINT}/commands`, {
        method: 'POST',
        headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
        body: JSON.stringify({ agentId, terminalId: env.CATE_TERMINAL_ID, ...(askId ? { askId } : {}) }),
        signal: over.signal,
      })
      if (response.status === 200) {
        const command = await response.json() as AgentCommand
        did.push(commandWords(command))
        if (command.kind === 'prompt') { typed.push(command.text); answerPrompt(command.text) }
      }
      if (askId || (response.status !== 200 && response.status !== 204)) return
    }
  }
  const takesCommands = !cli && !!AGENT_HOOK_SPECS[agentId].takes
  if (takesCommands) void waitsFor().catch(() => {})
  watch()

  return {
    env,
    chats,
    chat: () => chats.at(-1)!,
    notifications,
    events,
    uses,
    phase: () => agentPhase(core.panels.state(PANEL) ?? undefined),
    typed,
    written,
    did,
    onPrompt: (answer) => { answerPrompt = answer },
    subagents,
    openSubagent(id) {
      const own = createChatTimeline()
      let shown = own.update(null)
      subagentOffs.push(core.conversations.watch(PANEL, (conversation) => { shown = own.update(conversation) }, id))
      return () => shown
    },
    gone() {
      processes = { nameByPid: new Map(), childrenByPid: new Map() }
      scan(STAND_IN_PID, null)
    },
    async post(payload, from) {
      const askId = takesCommands && !from ? normalizeAgentHookPayload(agentId, TERMINAL, payload as Record<string, unknown>)?.askId : undefined
      if (askId && !asked.has(askId)) {
        asked.add(askId)
        void waitsFor(askId).catch(() => {})
      }
      await fetch(`${env.CATE_HOOK_ENDPOINT}/hook`, {
        method: 'POST',
        headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
        body: JSON.stringify({ agentId: from?.agentId ?? agentId, terminalId: env.CATE_TERMINAL_ID, payload, ...(from ? { pid: from.pid } : {}) }),
      })
    },
    stored: (all) => { messages.splice(0, messages.length, ...all) },
    reply: (text) => { messages.push({ role: 'assistant', text, createdAt: new Date().toISOString() }) },
    prompt: (text) => { messages.push({ role: 'user', text, createdAt: new Date().toISOString() }) },
    type: (data) => {
      cli?.trace?.add({ typed: data })
      byPerson = true
      try { terminal.write(TERMINAL, data) } finally { byPerson = false }
    },
    send: (prompt) => { cli?.trace?.add({ sent: prompt }); core.send(PANEL, prompt) },
    sendNow: (prompt) => { cli?.trace?.add({ sent: prompt, now: true }); core.send(PANEL, prompt, [], true) },
    listed: async () => (await api.list({}, ctx) as AgentListed[])[0],
    waited: async () => await api.wait({ panelIds: [PANEL], timeoutSeconds: 60 }, ctx) as { timedOut: boolean; agents: AgentListed[] },
    answer: (answer, askId = chats.at(-1)!.ask?.id ?? '') => { cli?.trace?.add({ answered: answer }); return core.answer(PANEL, askId, answer) },
    present,
    declare: (state, app = agentId) => declare({ state, app }),
    output: (data) => {
      screen?.write(data)
      for (const listener of outputs) listener(TERMINAL, data)
    },
    async dispose() {
      over.abort()
      off?.()
      for (const stop of hookOffs) stop()
      for (const stop of subagentOffs) stop()
      terminals.dispose()
      screen?.dispose()
      await core.dispose()
    },
  }
}
