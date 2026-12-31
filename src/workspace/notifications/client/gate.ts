// What a client shows of the events it gets: each waits a moment for a newer
// one about the same subject (or a cancel, when the agent went back to work), then shows when this
// client's settings and focus allow. Every shell gives it its own `show`.

import { notificationSubject, panelSubject, shouldShowNotification, type NotificationEvent, type NotificationSettings } from '../contract'
import { createNotificationDebouncer } from './debouncer'

export const NOTIFICATION_DEBOUNCE_MS = 300

export interface NotificationGateDeps {
  /** The client's settings store; the gate reads the notification slice. */
  settings: NotificationSettingsReader
  /** Whether this client has the person's attention. */
  isFocused(): boolean
  /** Shows one event, the shell's way. */
  show(workspaceId: string, event: NotificationEvent): void
  /** How long an event waits for a newer one or a cancel. */
  debounceMs?: number
}

/** What the gate reads of a client settings store. */
export interface NotificationSettingsReader {
  get<K extends keyof NotificationSettings>(key: K): NotificationSettings[K]
}

export interface NotificationGate {
  show(workspaceId: string, event: NotificationEvent): void
  /** What the panel asked for is answered: a pending event for it goes. */
  cancel(workspaceId: string, panelId: string): void
  dispose(): void
}

const keyOf = (workspaceId: string, name: string) => `${workspaceId}\0${name}`

export function createNotificationGate(deps: NotificationGateDeps): NotificationGate {
  const debouncer = createNotificationDebouncer(deps.debounceMs ?? NOTIFICATION_DEBOUNCE_MS, ({ workspaceId, event }: { workspaceId: string; event: NotificationEvent }) => {
    const settings = {
      notificationsEnabled: deps.settings.get('notificationsEnabled'),
      notifyOnlyWhenUnfocused: deps.settings.get('notifyOnlyWhenUnfocused'),
    }
    if (shouldShowNotification(settings, deps.isFocused())) deps.show(workspaceId, event)
  })
  return {
    // Warnings about no panel replace one another by their kind.
    show: (workspaceId, event) => debouncer.request(keyOf(workspaceId, notificationSubject(event).name ?? `kind:${event.kind}`), { workspaceId, event }),
    cancel: (workspaceId, panelId) => debouncer.cancel(keyOf(workspaceId, panelSubject(panelId).name)),
    dispose: () => debouncer.dispose(),
  }
}
