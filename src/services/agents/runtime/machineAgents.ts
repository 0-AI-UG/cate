// The agents service's machine side, one per daemon: the agent CLIs with their
// accounts, and what they used. Workspaces build on it (`createAgentsRuntime`);
// clients reach it through the `agentClis` capability.

import type { CapabilityImpl } from '@kernel/rpc/runtime'
import type { Logger } from '@kernel/log/contract'
import type { agentClisCapability } from '../contract'
import { AGENT_SESSION_STORES } from './sessions'
import { createAgentClis, type AgentClis } from './setup/clis'
import type { AgentUsageService } from './usage/usage'

export interface MachineAgentsDeps {
  homeDir: string
  /** The machine's agents directory. */
  usageDir: string
  /** The environment the CLIs run with. */
  env(): NodeJS.ProcessEnv
  log?: Logger
}

export interface MachineAgents {
  readonly clis: AgentClis
  readonly usage: AgentUsageService
  capability(): CapabilityImpl<typeof agentClisCapability>
  dispose(): void
}

export function createMachineAgents(deps: MachineAgentsDeps): MachineAgents {
  const clis = createAgentClis({ homeDir: deps.homeDir, env: deps.env })
  let loading: Promise<AgentUsageService> | undefined
  const load = () => loading ??= import('./usage/usage').then(({ createAgentUsage }) => createAgentUsage({
    dataDir: deps.usageDir,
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
    usage,
    capability: () => ({
      usageLimits: (args) => usage.limits(args?.refresh === true),
      refreshUsageRates: () => usage.refreshRates(),
      state(_params, sink) {
        let rev = 0
        return clis.watch((state) => {
          if (rev === 0) sink.emit({ kind: 'snapshot', rev: rev++, snapshot: state })
          else sink.emit({ kind: 'change', rev: rev++, change: state })
        })
      },
    }),
    dispose: () => clis.dispose(),
  }
}
