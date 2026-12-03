// The notification service extension: opens each push sealed for this device
// and shows what it says. Cate Connect adds only a generic alert, which stays
// when the push cannot be opened.

import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
    /// Injected by fixtures; the extension uses the shared production store.
    var keys = PushKeyStore.production()

    override func didReceive(
        _ request: UNNotificationRequest,
        withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        guard let content = request.content.mutableCopy() as? UNMutableNotificationContent else {
            contentHandler(request.content)
            return
        }
        SealedPush.present(content, keys: keys)
        contentHandler(content)
    }
}
