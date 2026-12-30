// The agents service as the rest of the runtime sees it:
// the only owner of agent state. It builds its core (with the terminal
// agents) and the starter, and answers the few calls other modules make;
// hooks and terminal agents stay private to this module.

import { createAgentSetup } from './setup/service'
import { commandOnPath } from './setup/onPath'
import { AGENT_DEFS, agentHooksOn } from '../contract'
import path from 'node:path'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import type { CateServiceHandlers } from '@kernel/api/contract'
import type {
  AgentChangesSnapshot,
  AgentId,
  agentsCapability,
} from '../contract'
import type { agentApi } from '../contract/api'
import { createAgentApiHandlers, sendToAgent } from './api'
import { agentsCapabilityImpl } from './capability'
import { createAgentsCore, type AgentsCoreDeps } from './core'
import { agentReady, inspectAgentCliHooks } from './hooks/readiness'
import type { LaunchIntent } from '@services/terminal/contract'
import { createTerminalAgents, type AgentTerminalService, type MovableAgent, type TerminalAgents } from './terminal'
import { createAgentStarter, type AgentStartArgs, type AgentStartPorts } from './start'
import { AGENT_SESSION_STORES } from './sessions'
import type { MachineAgents } from './machineAgents'

export interface AgentsRuntimeDeps extends AgentsCoreDeps {
  /** The workspace's id on this machine. */
  workspaceId: string
  /** The terminal service: the terminal agents plug into its extension points. */
  terminal: AgentTerminalService
  /** What starting an agent needs from panels and worktrees. */
  start: AgentStartPorts
  /** The machine's agent CLIs, their installs and their usage. */
  machine: Pick<MachineAgents, 'clis' | 'setups' | 'usage'>
  /** The environment the agent CLIs run with. */
  env(): NodeJS.ProcessEnv
  onAgentSettingsChange?(listener: () => void): () => void
  /** Setting an agent up turns it on again. */
  enableAgent?(agentId: AgentId): Promise<void>
}

export interface AgentsRuntime {
  /** Starts an agent for `callerPanelId` (undefined for a client). */
  start(callerPanelId: string | undefined, args: AgentStartArgs): Promise<{ panelId: string; agentId: AgentId }>
  /** `cate agent send`'s function: throws when no agent can take it. */
  send(panelId: string, prompt: string): { promptId: string }
  /** Panels whose agent is running a turn. */
  busy(): string[]
  /** Panels an agent is present in, busy or not. */
  hosting(): string[]
  /** The panel's running agent, which goes along when the panel moves to
   *  another checkout; null when none runs. */
  movable(panelId: string): MovableAgent | null
  /** Takes a movable agent to the checkout its panel was just bound to: the
   *  launch that resumes its session there, or starts it anew. */
  move(panelId: string, agent: MovableAgent, checkouts: { from: string; to: string }): LaunchIntent
  /** Recorded agent edits in a checkout, each with the panels that showed
   *  its session; an unchanged revision omits records. */
  changes(cwd: string, knownRevision?: string): Promise<AgentChangesSnapshot>
  cachedChanges(cwd: string): AgentChangesSnapshot | undefined
  onChanges(listener: (cwd: string) => void): () => void
  /** Which agent CLIs can run a hook-backed turn in `cwd`. */
  readiness(cwd: string): Promise<{ agentId: AgentId; ready: boolean }[]>
  /** The `agents` capability and the `cate.agent.*` handlers. */
  capability(): CapabilityImpl<typeof agentsCapability>
  apiHandlers(): CateServiceHandlers<typeof agentApi>
  dispose(): Promise<void>
}

export function createAgentsRuntime(deps: AgentsRuntimeDeps): AgentsRuntime {
  const stores = deps.hookOptions?.sessionStores ?? AGENT_SESSION_STORES
  let terminalAgents!: TerminalAgents
  const core = createAgentsCore({ installed: (agentId) => commandOnPath(AGENT_DEFS[agentId].command, deps.env()), ...deps, hookOptions: { ...deps.hookOptions, sessionStores: stores } }, (base) =>
    terminalAgents = createTerminalAgents(base, deps.terminal, { stampsFile: path.join(deps.agentsDir, 'stamps.json'), env: deps.env }))
  const setup = createAgentSetup({ workspaceId: deps.workspaceId, root: deps.root, agentsDir: deps.agentsDir, clis: deps.machine.clis, setups: deps.machine.setups, trust: deps.trust, start: deps.start, terminal: deps.terminal, enable: deps.enableAgent, hooksReady: async (agentId) => agentHooksOn(core.settings.agentHookInjection(), agentId) })
  // Warm availability on the runtime, before any client opens a launch menu.
  void setup.inspect().catch(() => {})
  const offSettings = deps.onAgentSettingsChange?.(() => setup.invalidate())
  const starter = createAgentStarter(core, deps.start, setup)
  return {
    start: (callerPanelId, args) => starter.start(callerPanelId, args),
    send: (panelId, prompt) => sendToAgent(core, starter, panelId, prompt),
    busy: () => core.busy(),
    hosting: () => core.hosting(),
    movable: (panelId) => terminalAgents.movable(panelId),
    move: (panelId, agent, checkouts) => terminalAgents.move(panelId, agent, checkouts),
    onChanges: (listener) => core.hooks.onChanges(listener),
    cachedChanges: (cwd) => core.cachedChanges(cwd),
    changes: (cwd, knownRevision) => core.changes(cwd, knownRevision),
    async readiness(cwd) {
      const states = await inspectAgentCliHooks((dir) => core.hooks.inspectFolders(dir), cwd)
      const config = core.settings.agentHookInjection()
      return states.map((state) => ({ agentId: state.agent.id, ready: agentReady(state, config) }))
    },
    capability: () => agentsCapabilityImpl(core, starter, (input) => deps.machine.usage.summary(deps.root, input), setup),
    apiHandlers: () => createAgentApiHandlers(core, starter),
    dispose: () => { offSettings?.(); setup.dispose(); return core.dispose() },
  }
}
