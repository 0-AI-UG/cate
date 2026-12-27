// Agent chats in the app (`agents.watch`): each follows a panel's agent
// conversation (`watchAgentChat`), lays it out as the app shows it
// (`chatTimeline.ts`) and tells the app what changed as `chat` view events:
// the chat's state and its items from the first one that changed, so the
// app redraws only those. A long chat opens with its latest messages only,
// and the runtime sends no more; the native app asks for earlier ones
// (`agents.more`) as it scrolls up.

import { watchAgentChat } from '@services/agents/client'
import type { MobileBridge, MobileChat, MobileChatItem, MobileViewEvent } from '../contract'
import { createChatTimeline } from './chatTimeline'

/** Messages a chat opens with, and adds each time it is scrolled up. */
export const CHAT_PAGE = 10
/** Pages read ahead with the one asked for, so the next ones show at once. */
const PAGES_AHEAD = 2

export interface MobileConversations {
  /** `pending`: a new agent's first prompt, on its way with the agent. */
  watch(params: { viewId: string; workspaceId: string; panelId: string; subagentId?: string; pending?: string }): void
  unwatch(viewId: string): void
  /** Shows the chat's earlier page too. */
  more(viewId: string): void
}

const sameFiles = (a: string[] | undefined, b: string[] | undefined): boolean => a?.join('\0') === b?.join('\0')

function sameItem(a: MobileChatItem, b: MobileChatItem): boolean {
  if (a.id !== b.id) return false
  if (a.kind === 'prompt') return b.kind === 'prompt' && a.text === b.text && a.sent === b.sent && sameFiles(a.files, b.files)
  if (a.kind === 'reply') return b.kind === 'reply' && a.text === b.text && a.createdAt === b.createdAt && sameFiles(a.files, b.files)
  if (a.kind === 'subagents') return b.kind === 'subagents' && JSON.stringify(a.subagents) === JSON.stringify(b.subagents)
  return b.kind === 'steps' && a.ghost === b.ghost && a.steps.length === b.steps.length
    && a.steps.every((step, index) => {
      const other = b.steps[index]
      return step.at === other.at && step.tool === other.tool && step.subject === other.subject && step.file === other.file
    })
}

export function createMobileConversations(bridge: MobileBridge): MobileConversations {
  const watches = new Map<string, { stop(): void; more(): void }>()

  return {
    watch({ viewId, workspaceId, panelId, subagentId, pending }) {
      watches.get(viewId)?.stop()
      const handle = watchAgentChat(workspaceId, panelId, { subagentId, latest: CHAT_PAGE })
      const timeline = createChatTimeline(pending ?? null)
      let start = 0
      let readingEarlier = false
      let generation: number | null = null
      let shown: (MobileChat & { earlier: boolean }) | null = null
      const emit = (event: MobileViewEvent) => {
        void bridge('view.event', { viewId, json: JSON.stringify(event) }).catch(() => {})
      }
      const update = () => {
        const conversation = handle.get()
        if (conversation && generation !== conversation.generation) {
          generation = conversation.generation
          start = 0
          readingEarlier = false
          shown = null
        }
        const messages = (conversation?.start ?? 0) + (conversation?.messages.length ?? 0)
        // History shrank past the current page; reopen at its latest page.
        if (start > 0 && start >= messages) readingEarlier = false
        if (!readingEarlier) start = Math.max(0, messages - CHAT_PAGE)
        // An earlier page that was asked for may still be on its way.
        const from = Math.max(start, conversation?.start ?? 0)
        const window = { ...timeline.update(conversation, from), earlier: from > 0 }
        const before = shown
        const items = window.items
        const shownItems = before?.items ?? []
        let changed = 0
        while (changed < items.length && changed < shownItems.length && sameItem(items[changed], shownItems[changed])) changed++
        const same = before !== null && changed === items.length && changed === shownItems.length
          && before.generation === window.generation
          && before.loaded === window.loaded && before.status === window.status && before.canReceivePrompt === window.canReceivePrompt
          && before.earlier === window.earlier
          && JSON.stringify(before.queued) === JSON.stringify(window.queued) && JSON.stringify(before.failed) === JSON.stringify(window.failed)
          && JSON.stringify(before.turn) === JSON.stringify(window.turn)
          && JSON.stringify(before.activity) === JSON.stringify(window.activity)
        shown = window
        if (same) return
        emit({ kind: 'chat', ...window, from: changed, items: window.items.slice(changed) })
      }
      const off = handle.subscribe(update)
      watches.set(viewId, {
        stop() {
          off()
          handle.release()
        },
        more() {
          if (!start) return
          readingEarlier = true
          start = Math.max(0, start - CHAT_PAGE)
          if (start < (handle.get()?.start ?? 0)) handle.earlier(Math.max(0, start - PAGES_AHEAD * CHAT_PAGE))
          else update()
        },
      })
      update()
    },
    unwatch(viewId) {
      watches.get(viewId)?.stop()
      watches.delete(viewId)
    },
    more(viewId) {
      watches.get(viewId)?.more()
    },
  }
}
