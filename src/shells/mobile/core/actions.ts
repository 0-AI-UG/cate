// The core API for agents in a workspace: their conversations (followed live,
// conversations.ts), prompts and interrupts, starting one in a terminal
// (`cate.agent.start`) and its changes in a review panel. Failures come back
// as words.

import { agentHostType } from '@client/host'
import { workspaceFor } from '@kernel/rpc/client'
import { errorMessage } from '@kernel/interaction'
import { openAgentChanges } from '@panels/review/client'
import type { Point } from '@workspace/canvas/contract'
import type { PlaceTarget } from '@workspace/document/contract'
import { fileRefs } from '@workspace/files/client'
import { base64ToBytes } from '@workspace/files/contract'
import type { MobileCoreMethods } from '../contract'
import { attempt } from './attempt'
import type { MobileConversations } from './conversations'
import { openFilePanel } from './links'
import { atSpot, placementOptions } from './placement'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

export type ActionMethod =
  | 'agents.watch' | 'agents.preview' | 'agents.openFile' | 'agents.unwatch' | 'agents.more' | 'agents.send' | 'agents.withdraw' | 'agents.attach' | 'agents.answer' | 'agents.interrupt'
  | 'agents.choices' | 'agents.start' | 'agents.review'

/** A worktree name for a new agent: its prompt's first words, and a suffix
 *  so two agents with the same start do not collide. */
export function agentWorktreeName(prompt: string, suffix = Math.random().toString(36).slice(2, 6)): string {
  const words = prompt.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 32).replace(/-+$/, '')
  return `agent-${words || 'work'}-${suffix}`
}

export function createActionHandlers(conversations: MobileConversations): Handlers<ActionMethod> {
  return {
    async 'agents.watch'(params) {
      conversations.watch(params)
      return null
    },
    'agents.preview': ({ workspaceId, panelId, subagentId, id, maxPixels }) =>
      workspaceFor(workspaceId).agents.preview({ panelId, id, ...(subagentId !== undefined ? { subagentId } : {}), ...(maxPixels !== undefined ? { maxPixels } : {}) }).catch(() => null),
    async 'agents.openFile'({ workspaceId, panelId, subagentId, id }) {
      // Often outside the workspace (an agent's scratch folder) or only in the
      // CLI's store: the runtime says where it can be opened.
      const { path } = await workspaceFor(workspaceId).agents.openable({ panelId, id, ...(subagentId !== undefined ? { subagentId } : {}) })
      return openFilePanel(workspaceId, path, panelId)
    },
    async 'agents.unwatch'({ viewId }) {
      conversations.unwatch(viewId)
      return null
    },
    async 'agents.more'({ viewId }) {
      conversations.more(viewId)
      return null
    },
    // A person who writes to an agent at work wants it to read that now.
    'agents.send': ({ workspaceId, panelId, prompt, attachments }) =>
      attempt(() => workspaceFor(workspaceId).agents.send({ panelId, prompt, now: true, ...(attachments?.length ? { attachments } : {}) })),
    async 'agents.withdraw'({ workspaceId, panelId, promptId }) {
      return workspaceFor(workspaceId).agents.withdraw({ panelId, promptId }).catch(() => null)
    },
    async 'agents.attach'({ workspaceId, near, name, data }) {
      try {
        const bytes = base64ToBytes(data)
        const [path] = await fileRefs.upload([{ path: name, kind: 'file', size: bytes.length, bytes: async () => bytes }], { workspaceId, near })
        return { ok: true, path }
      } catch (error) {
        return { ok: false, message: errorMessage(error) }
      }
    },
    'agents.answer': ({ workspaceId, panelId, askId, answer }) =>
      attempt(() => workspaceFor(workspaceId).agents.answer({ panelId, askId, answer })),
    'agents.interrupt': ({ workspaceId, panelId }) =>
      attempt(() => workspaceFor(workspaceId).agents.interrupt({ panelId })),
    async 'agents.choices'({ workspaceId }) {
      const runtime = workspaceFor(workspaceId)
      const [choices, canCreateWorktree] = await Promise.all([
        runtime.agents.types().catch(() => []),
        runtime.vcs.isRepo({}).catch(() => false),
      ])
      return { choices, canCreateWorktree }
    },
    async 'agents.start'({ workspaceId, prompt, attachments, agentId, worktree, placement }) {
      const { near, position } = placementOptions(agentHostType() ?? '', placement)
      const newWorktree = worktree ? agentWorktreeName(prompt) : undefined
      const start = (where: { canvasPanelId?: string; position?: Point; at?: PlaceTarget }) =>
        workspaceFor(workspaceId).agents.start({
          prompt,
          ...(attachments?.length ? { attachments } : {}),
          agentId,
          ...(newWorktree ? { newWorktree } : {}),
          ...where,
        })
      try {
        const spot = placement?.spot
        const picked = spot
          ? atSpot(workspaceId, { ...placement, spot }, (at) => start({ at }))
          : null
        const started = await (picked ?? start({ ...(near ? { canvasPanelId: near } : {}), ...(position ? { position } : {}) }))
        return { ok: true, panelId: started.panelId }
      } catch (error) {
        return { ok: false, message: errorMessage(error) }
      }
    },
    async 'agents.review'({ workspaceId, panelId }) {
      return openAgentChanges({ workspaceId, panelId })
    },
  }
}
