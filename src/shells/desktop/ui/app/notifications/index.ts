// The desktop's notification display (architecture 10.4): the events the
// shared consumer (`attachNotifications`) hands it, gated by the core's gate,
// shown as OS notifications.

export {
  createNotificationDisplay,
  runNotificationAction,
  onNotificationFocus,
  type NotificationDisplayDeps,
} from './display'
