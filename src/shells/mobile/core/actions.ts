// The core API for agents in a workspace: their conversations (followed live,
// conversations.ts), prompts and interrupts, starting one in a terminal
// (`cate.agent.start`) and its changes in a review panel. Failures come back
// as words.

import { agentHostType } from '@client/host'
import { runtimeFor } from '@kernel/rpc/client'
import { errorMessage } from '@kernel/interaction'
import { openAgentChanges } from '@panels/review/client'
import type { Point } from '@workspace/canvas/contract'
import type { PlaceTarget } from '@workspace/document/contract'
import { fsClient } from '@workspace/files/client'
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
  | 'agents.watch' | 'agents.preview' | 'agents.openFile' | 'agents.unwatch' | 'agents.more' | 'agents.send' | 'agents.withdraw' | 'agents.attach' | 'agents.interrupt'
  | 'agents.choices' | 'agents.start' | 'agents.review'

/** A worktree name for a new agent: its prompt's first words, and a suffix
 *  so two agents with the same start do not collide. */
export function agentWorktreeName(prompt: string, suffix = Math.random().toString(36).slice(2, 6)): string {
  const words = prompt.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 32).replace(/-+$/, '')
  return `agent-${words || 'work'}-${suffix}`
}

export function createActionHandlers(conversations: MobileConversations): Handlers<ActionMethod> {
  /** Images opened from a chat, by the file they were stored in. */
  const pasted = new Map<string, string>()
  const preview: Handlers<'agents.preview'>['agents.preview'] = ({ workspaceId, panelId, subagentId, id }) =>
    runtimeFor(workspaceId).agents.preview({ panelId, id, ...(subagentId !== undefined ? { subagentId } : {}) }).catch(() => null)
  return {
    async 'agents.watch'(params) {
      conversations.watch(params)
      return null
    },
    'agents.preview': preview,
    async 'agents.openFile'(params) {
      const { workspaceId, panelId, subagentId, id } = params
      if (id.startsWith('/')) return openFilePanel(workspaceId, id, panelId)
      // Pasted into the CLI: a file of its own from the first time it opens.
      const key = [workspaceId, panelId, subagentId ?? '', id].join('\0')
      let path = pasted.get(key)
      if (!path) {
        const image = await preview(params)
        if (!image) return null
        const name = `pasted.${image.type.replace(/^image\//, '').replace('jpeg', 'jpg')}`
        path = (await fsClient(workspaceId).storeScreenshot(name, base64ToBytes(image.data))).path
        pasted.set(key, path)
      }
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
      const newWorktree = worktree ? agentWorktreeName(prompt) : undefined
      const start = (where: { canvasPanelId?: string; position?: Point; at?: PlaceTarget }) =>
        runtimeFor(workspaceId).agents.start({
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
