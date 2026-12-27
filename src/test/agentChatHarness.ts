// An agent's chat over the real runtime path: an agents core with one terminal
// panel, the hook endpoint, the conversation channel and the chat timeline the
// app renders. The terminal is the caller's: a stand-in that records payloads
// are posted for, or a real CLI's PTY (`cli`).

import { mkdir } from 'node:fs/promises'
import path from 'node:path'
import { panelDefinition } from '@panels/definitions'
import { AGENT_DEFS, type AgentConversation, type AgentConversationMessage, type AgentId } from '@services/agents/contract'
import { createAgentsCore } from '@services/agents/runtime/core'
import type { AgentsDocument } from '@services/agents/runtime/promptContext'
import { AGENT_SESSION_STORES } from '@services/agents/runtime/sessions'
import { createTerminalAgents, type AgentTerminalService, type TerminalAgents } from '@services/agents/runtime/terminal'
import type { ActivityScan, EnvContributor } from '@services/terminal/runtime'
import { createChatTimeline } from '@shells/mobile/core/chatTimeline'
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
  /** A hook payload, as the CLI's hook posts it. */
  post(payload: object): Promise<void>
  /** A reply in the stand-in's session store. */
  reply(text: string): void
  /** A prompt in the stand-in's session store. */
  prompt(text: string): void
  /** Input typed into the terminal. */
  type(data: string): void
  /** The process scan sees the agent as `pid`. */
  present(pid: number): void
  /** Output the CLI wrote. */
  output(data: string): void
  dispose(): Promise<void>
}

const TERMINAL = 'pty-1'
const PANEL = 'term'

export async function createAgentChatHarness(agentId: AgentId, directory: string, cli?: {
  cwd: string
  /** Where the real session store readers find the CLI's sessions. */
  homeDir: string
  /** Configures the CLI once Cate's hooks are in the checkout; its
   *  environment. */
  configure(): Promise<Record<string, string>>
  write(data: string): void
}): Promise<AgentChatHarness> {
  const contributors = new Set<EnvContributor>()
  const inputs = new Set<(id: string, data: string) => void>()
  const outputs = new Set<(id: string, data: string) => void>()
  const activity = new Set<(scan: ActivityScan) => void>()
  const add = <T>(set: Set<T>, value: T) => { set.add(value); return () => { set.delete(value) } }
  const cwd = cli?.cwd ?? directory
  const terminal: AgentTerminalService = {
    registerEnvContributor: (contribute) => add(contributors, contribute),
    registerLaunchIntent: () => () => {},
    onInput: (listener) => add(inputs, listener),
    onOutput: (listener) => add(outputs, listener),
    onExit: () => () => {},
    onActivity: (listener) => add(activity, listener),
    write: (id, data) => {
      for (const listener of inputs) listener(id, data)
      cli?.write(data)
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
    skills: { automatic: () => [], mark: () => '', reference: async () => ({ description: '', path: null }) },
    hostsAgent: (type) => panelDefinition(type)?.hostsAgent === true,
    document,
    resolveCheckout: async (checkout) => checkout ?? cwd,
    snapshot: async () => processes,
    notify: (event) => { notifications.push(event) },
    homeDir: cli?.homeDir ?? path.join(directory, 'home'),
    hookOptions: {
      titleRetryDelaysMs: [0],
      endPollMs: 100,
      ...(cli ? {} : {
        approvalConfigReaders: { codex: { envKeys: [], read: async () => ({ source: 'config', mode: 'manual', detail: 'test' }) } },
        sessionStores: {
          ...AGENT_SESSION_STORES,
          [agentId]: { ...store, files: undefined, title: async () => null, subagents: async () => [], conversation: async () => [...messages] },
        },
      }),
    },
  }, (base) => terminals = createTerminalAgents(base, terminal, { stampsFile: path.join(directory, 'stamps.json'), env: () => ({}) }))

  await mkdir(cwd, { recursive: true })
  let env: Record<string, string> = { PATH: '/usr/bin' }
  if (cli) {
    await core.hooks.prepareWorkspace(cwd, {}, undefined, agentId)
    env = { ...await cli.configure() }
  }
  const present = (pid: number) => {
    processes = { nameByPid: new Map([[pid, AGENT_DEFS[agentId].command]]), childrenByPid: new Map() }
    for (const listener of activity) {
      listener({ terminalId: TERMINAL, panelId: PANEL, pid, activity: { type: 'running', processName: AGENT_DEFS[agentId].command }, readsInput: true, tree: processes })
    }
  }
  const spawn = async () => {
    for (const contribute of contributors) {
      const extra = await contribute({ terminalId: TERMINAL, panelId: PANEL, cwd, launch: null, executable: '/bin/zsh', args: [], env })
      if (extra) env = { ...env, ...extra }
    }
  }
  await spawn()

  const timeline = createChatTimeline()
  const chats: MobileChat[] = [timeline.update(null)]
  let off: (() => void) | null = null
  const watch = () => {
    off ??= core.conversations.watch(PANEL, (conversation: AgentConversation) => {
      const next = timeline.update(conversation)
      if (JSON.stringify(next) !== JSON.stringify(chats.at(-1))) chats.push(next)
    })
  }
  if (!cli) present(1)
  watch()

  return {
    env,
    chats,
    chat: () => chats.at(-1)!,
    notifications,
    async post(payload) {
      await fetch(`${env.CATE_HOOK_ENDPOINT}/hook`, {
        method: 'POST',
        headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
        body: JSON.stringify({ agentId, terminalId: env.CATE_TERMINAL_ID, payload }),
      })
    },
    reply: (text) => { messages.push({ role: 'assistant', text, createdAt: new Date().toISOString() }) },
    prompt: (text) => { messages.push({ role: 'user', text, createdAt: new Date().toISOString() }) },
    type: (data) => terminal.write(TERMINAL, data),
    present,
    output: (data) => { for (const listener of outputs) listener(TERMINAL, data) },
    async dispose() {
      off?.()
      terminals.dispose()
      await core.dispose()
    },
  }
}
