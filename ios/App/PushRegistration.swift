import UIKit
import UserNotifications

/// Where this device's pushes go and the key they are sealed with, once the
/// platform push service gave the app a token.
enum PushTokenState: Equatable {
    case notRequested
    case requesting
    case ready(target: String, key: String)
    case unavailable(String)
}

/// The device's platform push registration, shared by every workspace the
/// app opens. Each workspace registers the same target with its runtime.
@MainActor
protocol PushTokenSource: AnyObject {
    var state: PushTokenState { get }
    func request()
}

/// APNs through UIKit. The app asks for notification permission only when
/// the person enables notifications; a later launch registers again on its
/// own when permission was given. On a Simulator or a build without the
/// `aps-environment` entitlement, registration fails and the reason shows.
@MainActor
final class APNsPushTokens: PushTokenSource {
    private(set) var state = PushTokenState.notRequested
    private let keys: PushKeyStore

    init(keys: PushKeyStore) {
        self.keys = keys
    }

    /// Registers again when permission was given before.
    func resume() {
        Task {
            guard await UNUserNotificationCenter.current().notificationSettings().authorizationStatus == .authorized,
                  state == .notRequested else { return }
            state = .requesting
            UIApplication.shared.registerForRemoteNotifications()
        }
    }

    func request() {
        guard state != .requesting else { return }
        state = .requesting
        Task {
            let granted = (try? await UNUserNotificationCenter.current()
                .requestAuthorization(options: [.alert, .sound, .badge])) ?? false
            guard granted else {
                state = .unavailable("Notifications are off for Cate in Settings.")
                return
            }
            UIApplication.shared.registerForRemoteNotifications()
        }
    }

    func registered(deviceToken: Data) {
        let token = deviceToken.map { String(format: "%02x", $0) }.joined()
        #if DEBUG
        let environment = "sandbox"
        #else
        let environment = "production"
        #endif
        do {
            let key = try keys.loadOrCreate().withUnsafeBytes { Data($0) }.base64EncodedString()
            state = .ready(target: "apns:\(environment):\(token)", key: key)
        } catch {
            state = .unavailable("This device could not keep its push key.")
        }
    }

    func failed(_ error: any Error) {
        state = .unavailable(error.localizedDescription)
    }
}
