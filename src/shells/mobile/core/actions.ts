// The core API for agents in a workspace: their conversations (followed live,
// conversations.ts), prompts and interrupts, starting one in a terminal
// (`cate.agent.start`) and its changes in a review panel; keep-awake and
// pushes. Failures come back as words.

import { agentHostType } from '@client/host'
import { runtimeFor } from '@kernel/rpc/client'
import { errorMessage } from '@kernel/interaction'
import { openAgentChanges } from '@panels/review/client'
import { fsClient } from '@workspace/files/client'
import { base64ToBytes } from '@workspace/files/contract'
import type { MobileActionResult, MobileCoreMethods } from '../contract'
import type { MobileAgents } from './agents'
import type { MobileConversations } from './conversations'
import { placementOptions } from './placement'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

export type ActionMethod =
  | 'agents.watch' | 'agents.unwatch' | 'agents.more' | 'agents.send' | 'agents.withdraw' | 'agents.attach' | 'agents.interrupt'
  | 'agents.choices' | 'agents.start' | 'agents.review'
  | 'power.set' | 'push.device' | 'push.useCateConnect'

const ok: MobileActionResult = { ok: true }

async function attempt(work: () => Promise<unknown>): Promise<MobileActionResult> {
  try {
    await work()
    return ok
  } catch (error) {
    return { ok: false, message: errorMessage(error) }
  }
}

/** A worktree name for a new agent: its prompt's first words, and a suffix
 *  so two agents with the same start do not collide. */
export function agentWorktreeName(prompt: string, suffix = Math.random().toString(36).slice(2, 6)): string {
  const words = prompt.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 32).replace(/-+$/, '')
  return `agent-${words || 'work'}-${suffix}`
}

export function createActionHandlers(agents: MobileAgents, conversations: MobileConversations): Handlers<ActionMethod> {
  return {
    async 'agents.watch'(params) {
      conversations.watch(params)
      return null
    },
    async 'agents.unwatch'({ viewId }) {
      conversations.unwatch(viewId)
      return null
    },
    async 'agents.more'({ viewId }) {
      conversations.more(viewId)
      return null
    },
    'agents.send': ({ workspaceId, panelId, prompt, attachments }) =>
      attempt(() => runtimeFor(workspaceId).agents.send({ panelId, prompt, ...(attachments?.length ? { attachments } : {}) })),
    async 'agents.withdraw'({ workspaceId, panelId, promptId }) {
      return runtimeFor(workspaceId).agents.withdraw({ panelId, promptId }).catch(() => null)
    },
    async 'agents.attach'({ workspaceId, name, kind, data }) {
      try {
        const files = fsClient(workspaceId)
        const bytes = base64ToBytes(data)
        const { path } = kind === 'image' ? await files.storeScreenshot(name, bytes) : await files.storeDownload(name, bytes)
        return { ok: true, path }
      } catch (error) {
        return { ok: false, message: errorMessage(error) }
      }
    },
    'agents.interrupt': ({ workspaceId, panelId }) =>
      attempt(() => runtimeFor(workspaceId).agents.interrupt({ panelId })),
    async 'agents.choices'({ workspaceId }) {
      const runtime = runtimeFor(workspaceId)
      const [choices, canCreateWorktree] = await Promise.all([
        runtime.agents.types().catch(() => []),
        runtime.vcs.isRepo({}).catch(() => false),
      ])
      return { choices, canCreateWorktree }
    },
    async 'agents.start'({ workspaceId, prompt, attachments, agentId, worktree, placement }) {
      const { near, position } = placementOptions(agentHostType() ?? '', placement)
      try {
        const started = await runtimeFor(workspaceId).agents.start({
          prompt,
          ...(attachments?.length ? { attachments } : {}),
          agentId,
          ...(worktree ? { newWorktree: agentWorktreeName(prompt) } : {}),
          ...(near ? { canvasPanelId: near } : {}),
          ...(position ? { position } : {}),
        })
        return { ok: true, panelId: started.panelId }
      } catch (error) {
        return { ok: false, message: errorMessage(error) }
      }
    },
    async 'agents.review'({ workspaceId, panelId }) {
      return openAgentChanges({ workspaceId, panelId })
    },

    'power.set': ({ workspaceId, duration }) => attempt(() => runtimeFor(workspaceId).power.set({ duration })),
    async 'push.device'(device) {
      agents.setPushDevice(device)
      return null
    },
    async 'push.useCateConnect'({ workspaceId }) {
      const result = await attempt(() => runtimeFor(workspaceId).settings.set({ key: 'runtimeNetwork', value: 'cateConnect' }))
      agents.refreshPush(workspaceId)
      return result
    },
  }
}
