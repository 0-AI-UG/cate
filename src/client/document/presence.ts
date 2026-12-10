// Reports this client's viewed and focused panel, whether it has the
// person's attention (`attention.ts`; runtimes back off background work
// without it) and that the person gives input, to the runtime's presence.
// Presence is not persisted, so the report goes again after each reconnect.

import { isClientAttentive, onClientAttention } from './attention'
import type { ClientStateStore } from './clientState'
import type { PresenceClient, PresenceEvent, PresenceReport } from '@workspace/document/contract'

export interface PresenceLink {
  report(params: PresenceReport): Promise<void>
  onReady(listener: (info: { reconnect: boolean }) => void): () => void
}

/** Input more often than this is reported once. */
export const ACTIVITY_REPORT_MS = 60_000

let lastActivityAt = -Infinity
const activityListeners = new Set<() => void>()

/** The shell tells that the person gave input (a key, a click, a tap). The
 *  runtime keeps the workspace running while a client is in use. */
export function noteClientActivity(now = Date.now()): void {
  if (now - lastActivityAt < ACTIVITY_REPORT_MS) return
  lastActivityAt = now
  for (const listener of [...activityListeners]) listener()
}

export function reportPresence(state: ClientStateStore, link: PresenceLink): () => void {
  let sent: Required<Omit<PresenceReport, 'active'>> | null = null
  let queued = false
  let stopped = false

  const current = (): Required<Omit<PresenceReport, 'active'>> => {
    const s = state.getSnapshot()
    return { viewing: [...s.viewing], focused: s.focusedPanelId, attentive: isClientAttentive() }
  }

  // Coalesces bursts (a click changes focus and view) into one report.
  const flush = () => {
    if (queued) return
    queued = true
    queueMicrotask(() => {
      queued = false
      if (stopped) return
      const next = current()
      if (sent && sent.focused === next.focused && sent.attentive === next.attentive && sameList(sent.viewing, next.viewing)) return
      sent = next
      link.report(next).catch(() => { sent = null })
    })
  }

  const active = () => { link.report({ active: true }).catch(() => {}) }

  const stopState = state.subscribe(flush)
  const stopAttention = onClientAttention(flush)
  activityListeners.add(active)
  const stopReady = link.onReady(({ reconnect }) => {
    if (!reconnect) return
    sent = null
    flush()
  })
  flush()

  return () => {
    stopped = true
    stopState()
    stopAttention()
    activityListeners.delete(active)
    stopReady()
  }
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i])
}

/** The other clients of a workspace, as its presence stream tells them: one
 *  entry per client (a client with two connections shows once). */
export function watchOtherClients(
  remote: { subscribe(params: undefined, options: { resume: true }): { onEvent(listener: (event: PresenceEvent) => void): () => void; cancel(): void } },
  ownClientId: string,
  onChange: (others: readonly PresenceClient[]) => void,
): () => void {
  const sub = remote.subscribe(undefined, { resume: true })
  sub.onEvent((event) => {
    const byClient = new Map<string, PresenceClient>()
    for (const client of event.clients) {
      if (client.clientId === ownClientId) continue
      const seen = byClient.get(client.clientId)
      if (!seen || client.lastActiveAt > seen.lastActiveAt) byClient.set(client.clientId, client)
    }
    onChange([...byClient.values()])
  })
  return () => sub.cancel()
}
