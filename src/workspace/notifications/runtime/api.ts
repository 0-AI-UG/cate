// Serves `cate notify`: the message goes into the workspace's notification
// events, and every consumer of those takes it from there.

import { randomBytes } from 'node:crypto'
import type { ApiRouter } from '@kernel/api/runtime'
import { notificationApi } from '../contract/api'
import type { Notifications } from './notifications'

export interface NotificationApiDeps {
  notifications: Pick<Notifications, 'publish'>
  panelTitle(panelId: string): string | undefined
}

export function registerNotificationApi(router: Pick<ApiRouter, 'registerService'>, deps: NotificationApiDeps): () => void {
  return router.registerService(notificationApi, {
    send: ({ text, title }, { caller: { panelId } }) => {
      deps.notifications.publish({
        kind: 'message.sent',
        // Short: a device's id for it takes 64 characters (`pushCollapseId`).
        id: randomBytes(8).toString('hex'),
        ...(panelId ? { panelId } : {}),
        title: title ?? (panelId ? deps.panelTitle(panelId) : undefined) ?? 'Cate',
        body: text,
      })
    },
  })
}
