// The `agentClis` capability: the agent CLIs of the machine and the accounts
// they are signed in to, with their installs and sign-ins (which a workspace
// starts, `agents.setupBegin`). One set per computer, whatever workspace is open.

import { channelStream, defineCapability, method } from '@kernel/rpc/contract'
import type { AgentClisState } from './setup'
import type { UsageLimitsReport, UsagePricing } from './usage/types'

export const agentClisCapability = defineCapability('agentClis', {
  methods: {
    /** The signed-in accounts' subscription windows, asked of the CLIs,
     *  with what is left and the pace; `refresh` skips the minute-long cache. */
    usageLimits: method<{ refresh?: boolean }, UsageLimitsReport>({ timeoutMs: 45_000 }),
    /** Refetches the model rate table ahead of its daily refresh. */
    refreshUsageRates: method<void, UsagePricing>({ timeoutMs: 20_000 }),
    /** Ends a running install or sign-in, in whichever workspace it runs. */
    setupCancel: method<{ operationId: string }, { ok: true }>({ mutates: true }),
  },
  streams: {
    /** Which CLIs are installed, who is signed in, and what is being set up. Checked again while
     *  anyone watches. */
    state: channelStream<void, AgentClisState, AgentClisState>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface MachineCapabilityRegistry {
    agentClis: typeof agentClisCapability
  }
}
