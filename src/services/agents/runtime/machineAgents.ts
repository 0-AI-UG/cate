// The agents service's machine side, one per daemon: the agent CLIs with their
// accounts, their installs and sign-ins, and what they used. Workspaces build on it (`createAgentsRuntime`);
// clients reach it through the `agentClis` capability.

import path from 'node:path'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import type { Logger } from '@kernel/log/contract'
import type { agentClisCapability } from '../contract'
import { AGENT_SESSION_STORES } from './sessions'
import { createAgentClis, type AgentClis } from './setup/clis'
import { createAgentSetupOperations, type AgentSetupOperations } from './setup/operations'
import type { AgentUsageService } from './usage/usage'

export interface MachineAgentsDeps {
  homeDir: string
  /** The machine's agents directory. */
  agentsDir: string
  /** The environment the CLIs run with. */
  env(): NodeJS.ProcessEnv
  log?: Logger
}

export interface MachineAgents {
  readonly clis: AgentClis
  readonly setups: AgentSetupOperations
  readonly usage: AgentUsageService
  capability(): CapabilityImpl<typeof agentClisCapability>
  dispose(): void
}

export function createMachineAgents(deps: MachineAgentsDeps): MachineAgents {
  const clis = createAgentClis({ homeDir: deps.homeDir, env: deps.env })
  const setups = createAgentSetupOperations({ file: path.join(deps.agentsDir, 'setup.json'), onFinished: () => clis.invalidate() })
  let loading: Promise<AgentUsageService> | undefined
  const load = () => loading ??= import('./usage/usage').then(({ createAgentUsage }) => createAgentUsage({
    dataDir: path.join(deps.agentsDir, 'usage'),
    homeDir: deps.homeDir,
    stores: AGENT_SESSION_STORES,
    env: deps.env,
    log: deps.log,
  })).catch((error: unknown) => { loading = undefined; throw error })
  const usage: AgentUsageService = {
    summary: async (root, input) => (await load()).summary(root, input),
    refreshRates: async () => (await load()).refreshRates(),
    limits: async (refresh) => (await load()).limits(refresh),
  }
  return {
    clis,
    setups,
    usage,
    capability: () => ({
      usageLimits: (args) => usage.limits(args?.refresh === true),
      refreshUsageRates: () => usage.refreshRates(),
      state(_params, sink) {
        let rev = 0
        const say = () => {
          const state = { ...clis.state(), operations: setups.list() }
          if (rev === 0) sink.emit({ kind: 'snapshot', rev: rev++, snapshot: state })
          else sink.emit({ kind: 'change', rev: rev++, change: state })
        }
        const offs = [clis.watch(say), setups.subscribe(say)]
        return () => { for (const off of offs) off() }
      },
      setupCancel: ({ operationId }) => { setups.cancel(operationId); return { ok: true } },
    }),
    dispose: () => { clis.dispose(); setups.dispose() },
  }
}
