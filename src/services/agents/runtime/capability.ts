import { RpcError } from '@kernel/rpc/contract'
import type { AgentSetupService } from './setup/service'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import { applyAgentPanelStatesChange, type agentsCapability, type UsageSummary, type UsageSummaryInput } from '../contract'
import type { AgentsCore } from './core'
import { answerAgent, interruptAgent, sendToAgent, startAgent, withdrawFromAgent } from './api'
import { shrinkImage } from './shrinkImage'
import type { AgentStarter } from './start'
import { createConversationWindow } from './conversationWindow'

export function agentsCapabilityImpl(agents: AgentsCore, starter: AgentStarter, usage: (input: UsageSummaryInput) => Promise<UsageSummary>, setup?: AgentSetupService): CapabilityImpl<typeof agentsCapability> {
  const unavailable = (): never => { throw new RpcError('rejected', 'Agent setup is unavailable.') }
  return {
    setupBegin: (args) => setup ? setup.begin(args) : unavailable(),
    usage,
    start: (request) => startAgent(starter, undefined, request),
    types: () => starter.types(),
    send: ({ panelId, prompt, attachments, now }) => sendToAgent(agents, starter, panelId, prompt, attachments, now),
    withdraw: ({ panelId, promptId }) => withdrawFromAgent(agents, starter, panelId, promptId),
    preview: async ({ panelId, subagentId, id, maxPixels }) => {
      const file = await agents.conversations.preview(panelId, id, subagentId)
      return file && maxPixels !== undefined ? shrinkImage(file, maxPixels) : file
    },
    openable: ({ panelId, subagentId, id }) => agents.openable(panelId, id, subagentId),
    interrupt: ({ panelId }) => interruptAgent(agents, panelId),
    answer: ({ panelId, askId, answer }) => answerAgent(agents, panelId, askId, answer),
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
    conversation({ panelId, subagentId, latest, from }, sink) {
      let rev = 0
      return agents.conversations.watch(panelId, createConversationWindow({ latest, from }, {
        snapshot: (snapshot) => sink.emit({ kind: 'snapshot', rev: rev = 0, snapshot }),
        change: (change) => sink.emit({ kind: 'change', rev: ++rev, change }),
      }), subagentId)
    },
  }
}
