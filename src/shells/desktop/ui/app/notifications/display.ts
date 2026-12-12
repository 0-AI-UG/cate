// The desktop's display for the shared notification consumer
// (`attachNotifications`, architecture 10.4, 12.2 rule 7): through the core's
// gate (the client's notification settings and attention), each event becomes an
// OS notification through `clientUi().notify` (the desktop declares
// `osNotifications`). Clicking one reveals its panel.

import { isClientAttentive } from '@client/document'
import { revealPanel } from '@client/host'
import { clientUi } from '@kernel/interaction'
import type { NotificationAction } from '@kernel/interaction/contract'
import { createNotificationGate, type NotificationGate, type NotificationSettingsReader } from '@workspace/notifications/client'
import type { NotificationEvent } from '@workspace/notifications/contract'

/** Runs a notification's click action: reveals its panel, as every other
 *  "show me this panel" does (client/host's revealPanel). The shell calls it
 *  when an OS notification is clicked. */
export function runNotificationAction(action: NotificationAction): Promise<boolean> {
  return revealPanel(action.workspaceId, action.type === 'focusPanel' ? action.panelId : action.terminalId)
}

export interface NotificationDisplayDeps {
  /** The client's settings store. */
  settings: NotificationSettingsReader
  /** How long an event waits for a newer one or a cancel. */
  debounceMs?: number
}

export function createNotificationDisplay(deps: NotificationDisplayDeps): NotificationGate {
  const show = (workspaceId: string, event: NotificationEvent) => {
    const action: NotificationAction | undefined = event.panelId
      ? { type: 'focusPanel', workspaceId, panelId: event.panelId }
      : undefined
    clientUi().notify?.({ title: event.title, body: event.body, ...(action ? { action } : {}) })
  }

  return createNotificationGate({ settings: deps.settings, isFocused: isClientAttentive, show, ...(deps.debounceMs !== undefined ? { debounceMs: deps.debounceMs } : {}) })
}
