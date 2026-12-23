// The desktop's notification display: the events the
// shared consumer (`attachNotifications`) hands it, gated by the core's gate,
// shown as OS notifications.

export {
  createNotificationDisplay,
  runNotificationAction,
  type NotificationDisplayDeps,
} from './display'
