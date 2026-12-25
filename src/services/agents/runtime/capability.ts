import { RpcError } from '@kernel/rpc/contract'
import type { AgentSetupService } from './setup/service'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import { applyAgentPanelStatesChange, type agentsCapability, type UsageSummary, type UsageSummaryInput } from '../contract'
import type { AgentsCore } from './core'
import { interruptAgent, sendToAgent, startAgent, withdrawFromAgent } from './api'
import type { AgentStarter } from './start'

export function agentsCapabilityImpl(agents: AgentsCore, starter: AgentStarter, usage: (input: UsageSummaryInput) => Promise<UsageSummary>, setup?: AgentSetupService): CapabilityImpl<typeof agentsCapability> {
  const unavailable = (): never => { throw new RpcError('rejected', 'Agent setup is unavailable.') }
  return {
    setupBegin: (args) => setup ? setup.begin(args) : unavailable(),
    setupCancel: ({ operationId }) => setup ? setup.cancel(operationId) : unavailable(),
    usage,
    start: (request) => startAgent(starter, undefined, request),
    types: () => starter.types(),
    send: ({ panelId, prompt, attachments }) => sendToAgent(agents, starter, panelId, prompt, attachments),
    withdraw: ({ panelId, promptId }) => withdrawFromAgent(agents, starter, panelId, promptId),
    interrupt: ({ panelId }) => interruptAgent(agents, panelId),
    inspectHooks: ({ cwd }) => agents.inspectHooks(cwd),
    panel: ({ panelId }) => agents.panel(panelId),
    previewContext: ({ panelId }) => agents.promptContext.preview(panelId),
    busy: () => ({ panelIds: agents.busy() }),
    availability(_params, sink) {
      if (!setup) return unavailable()
      let rev = 0
      return setup.watch((state) => {
        if (rev === 0) sink.emit({ kind: 'snapshot', rev: rev++, snapshot: state })
        else sink.emit({ kind: 'change', rev: rev++, change: state })
      })
    },
    panels(_params, sink) {
      let rev = 0
      let states = agents.shownPanels.all()
      sink.emit({ kind: 'snapshot', rev, snapshot: states })
      return agents.shownPanels.subscribe((change) => {
        states = applyAgentPanelStatesChange(states, change)
        sink.emit({ kind: 'change', rev: ++rev, change })
      })
    },
    conversation({ panelId }, sink) {
      let rev = 0
      return agents.conversations.watch(panelId, (conversation, change) => {
        if (change) sink.emit({ kind: 'change', rev: ++rev, change })
        else sink.emit({ kind: 'snapshot', rev: rev = 0, snapshot: conversation })
      })
    },
  }
}
