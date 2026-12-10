// Agent chats in the app (`agents.watch`): each follows a panel's agent
// conversation (`watchAgentChat`), lays it out as the app shows it
// (`chatTimeline.ts`) and tells the app what changed as `chat` view events:
// the chat's state and its items from the first one that changed, so the
// app redraws only those. A long chat opens with its latest messages only;
// the native app asks for earlier ones (`agents.more`) as it scrolls up.

import { watchAgentChat } from '@services/agents/client'
import type { MobileBridge, MobileChat, MobileChatItem, MobileViewEvent } from '../contract'
import { createChatTimeline } from './chatTimeline'

/** Messages a chat opens with, and adds each time it is scrolled up. */
export const CHAT_PAGE = 10

export interface MobileConversations {
  /** `pending`: a new agent's first prompt, on its way with the agent. */
  watch(params: { viewId: string; workspaceId: string; panelId: string; pending?: string }): void
  unwatch(viewId: string): void
  /** Shows the chat's earlier page too. */
  more(viewId: string): void
}

function sameItem(a: MobileChatItem, b: MobileChatItem): boolean {
  if (a.id !== b.id) return false
  if (a.kind === 'prompt') return b.kind === 'prompt' && a.text === b.text && a.sent === b.sent
  if (a.kind === 'reply') return b.kind === 'reply' && a.text === b.text && a.createdAt === b.createdAt
  return b.kind === 'steps' && a.ghost === b.ghost && a.steps.length === b.steps.length
    && a.steps.every((step, index) => {
      const other = b.steps[index]
      return step.at === other.at && step.tool === other.tool && step.subject === other.subject
    })
}

export function createMobileConversations(bridge: MobileBridge): MobileConversations {
  const watches = new Map<string, { stop(): void; more(): void }>()

  return {
    watch({ viewId, workspaceId, panelId, pending }) {
      watches.get(viewId)?.stop()
      const handle = watchAgentChat(workspaceId, panelId)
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
        const messages = conversation?.messages.length ?? 0
        // History shrank past the current page; reopen at its latest page.
        if (start > 0 && start >= messages) readingEarlier = false
        if (!readingEarlier) start = Math.max(0, messages - CHAT_PAGE)
        const window = { ...timeline.update(conversation, start), earlier: start > 0 }
        const before = shown
        const items = window.items
        const shownItems = before?.items ?? []
        let from = 0
        while (from < items.length && from < shownItems.length && sameItem(items[from], shownItems[from])) from++
        const same = before !== null && from === items.length && from === shownItems.length
          && before.generation === window.generation
          && before.loaded === window.loaded && before.status === window.status && before.canReceivePrompt === window.canReceivePrompt
          && before.earlier === window.earlier
          && JSON.stringify(before.queued) === JSON.stringify(window.queued) && JSON.stringify(before.failed) === JSON.stringify(window.failed)
          && JSON.stringify(before.turn) === JSON.stringify(window.turn)
        shown = window
        if (same) return
        emit({ kind: 'chat', ...window, from, items: window.items.slice(from) })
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
          update()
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
