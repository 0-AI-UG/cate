// Notifications: what agents ask for, shown by this app while it runs (the
// core hands it each event) and pushed by the runtime through Cate Connect
// while it does not (opened by the notification extension). Both carry the
// same identifier for the same subject, so a push replaces a banner already
// shown.
// Reply opens the app and sends the reply to the agent from there.

import SwiftUI
import UIKit
import UserNotifications

/// An agent's session, as notifications and the agents home open it.
struct AgentRoute: Hashable {
    let workspaceId: String
    let panelId: String
}

/// Where opening a notification goes: what an agent asks to its chat, a sent
/// message to the panel it came from, which may hold no agent.
enum NotificationRoute: Hashable {
    case chat(AgentRoute)
    case panel(PanelRoute)
}

@MainActor
@Observable
final class Notifier: NSObject, UNUserNotificationCenterDelegate {
    private enum Action {
        static let reply = "reply"
    }

    /// What a notification asked to open; the root view navigates.
    var route: NotificationRoute?
    /// An action from a notification that did not go through.
    var failure: String?
    /// iOS has notifications off for Cate.
    private(set) var refused = false

    /// The agent session on screen: its notifications stay quiet.
    @ObservationIgnored var viewing: AgentRoute?
    @ObservationIgnored private weak var core: CoreHost?
    @ObservationIgnored private var token: String?
    @ObservationIgnored private var banners = ShownBanners()

    func attach(_ core: CoreHost) {
        self.core = core
        core.notifications = { [weak self] in self?.show($0) }
        core.withdrawNotification = { UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [$0]) }
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        center.setNotificationCategories([
            UNNotificationCategory(identifier: NotificationCategory.input, actions: [
                UNTextInputNotificationAction(identifier: Action.reply, title: "Reply", options: [.authenticationRequired, .foreground],
                                              textInputButtonTitle: "Send", textInputPlaceholder: "Tell the agent…"),
            ], intentIdentifiers: []),
            UNNotificationCategory(identifier: NotificationCategory.notice, actions: [], intentIdentifiers: []),
        ])
        Task { await refreshPermission() }
    }

    /// Reads whether iOS lets Cate notify, also after the person changed it
    /// in Settings. Already allowed: gets the push token. Asking waits until
    /// there is a computer whose agents could notify (`askIfNeeded`).
    func refreshPermission() async {
        let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        refused = status == .denied
        if status == .authorized, token == nil { UIApplication.shared.registerForRemoteNotifications() }
    }

    /// Asks once to notify, when a computer is connected.
    func askIfNeeded() {
        Task {
            let center = UNUserNotificationCenter.current()
            guard await center.notificationSettings().authorizationStatus == .notDetermined else { return }
            if (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) == true {
                UIApplication.shared.registerForRemoteNotifications()
            }
            await refreshPermission()
        }
    }

    // MARK: Push registration

    func registered(deviceToken: Data) {
        token = deviceToken.map { String(format: "%02x", $0) }.joined()
        Task { await sendDevice() }
    }

    /// Gives the core where this phone's pushes go (its APNs target, which
    /// only Cate Connect reads) and the key they are sealed with; it
    /// registers them with every computer it connects to.
    private func sendDevice() async {
        guard let core, let token else { return }
        let key = PushKey.loadOrCreate().withUnsafeBytes { Data($0) }.base64EncodedString()
        #if DEBUG
        let environment = "sandbox"
        #else
        let environment = "production"
        #endif
        await core.call("push.device", ["target": "apns:\(environment):\(token)", "key": key])
    }

    // MARK: Banners while the app runs

    private func show(_ notification: CoreNotification) {
        if let panelId = notification.panelId, viewing == AgentRoute(workspaceId: notification.workspaceId, panelId: panelId) { return }
        let content = UNMutableNotificationContent()
        content.title = notification.title
        content.subtitle = core?.workspace(notification.workspaceId)?.name ?? ""
        content.body = notification.body
        content.sound = .default
        content.categoryIdentifier = NotificationCategory.of(kind: notification.kind, panelId: notification.panelId, askId: notification.askId)
        content.threadIdentifier = notification.workspaceId
        var info: [String: Any] = ["workspaceId": notification.workspaceId, "kind": notification.kind]
        if let panelId = notification.panelId { info["panelId"] = panelId }
        if let askId = notification.askId { info["askId"] = askId }
        content.userInfo = info
        // Its push came first.
        guard banners.show(identifier: notification.id, kind: notification.kind, panelId: notification.panelId, title: notification.title, body: notification.body, pushed: false) else { return }
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: notification.id, content: content, trigger: nil))
    }

    // MARK: UNUserNotificationCenterDelegate

    /// What a notification names, taken out of its user info.
    private struct Subject: Sendable {
        let workspaceId: String?
        /// A push names its computer and the workspace's id there.
        let machineId: String?
        let pushedWorkspace: String?
        let kind: String
        let panelId: String?
        /// The question a reply answers.
        let askId: String?

        init(_ info: [AnyHashable: Any]) {
            workspaceId = info["workspaceId"] as? String
            machineId = info["machineId"] as? String
            pushedWorkspace = info["workspace"] as? String
            kind = info["kind"] as? String ?? ""
            panelId = info["panelId"] as? String
            askId = info["askId"] as? String
        }
    }

    // Both answer iOS on the main thread, which the `async` forms do not: iOS
    // updates the app's screen in the call, and off the main thread that
    // crashes the app or costs the chat it opens its navigation bar.

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification, withCompletionHandler completionHandler: @escaping @Sendable (UNNotificationPresentationOptions) -> Void) {
        let identifier = notification.request.identifier
        let pushed = notification.request.trigger is UNPushNotificationTrigger
        let title = notification.request.content.title
        let body = notification.request.content.body
        let subject = Subject(notification.request.content.userInfo)
        Task { @MainActor in
            completionHandler(await present(subject, identifier: identifier, title: title, body: body, pushed: pushed))
        }
    }

    private func present(_ subject: Subject, identifier: String, title: String, body: String, pushed: Bool) async -> UNNotificationPresentationOptions {
        if let viewing, viewing.panelId == subject.panelId, let core, await resolve(subject, core: core) == viewing { return [] }
        // A banner of this app's was noted as it was added (`show`).
        if pushed, !banners.show(identifier: identifier, kind: subject.kind, panelId: subject.panelId, title: title, body: body, pushed: true) { return [] }
        return [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse, withCompletionHandler completionHandler: @escaping @Sendable () -> Void) {
        let subject = Subject(response.notification.request.content.userInfo)
        let action = response.actionIdentifier
        let text = (response as? UNTextInputNotificationResponse)?.userText
        Task { @MainActor in
            await handle(subject, action: action, text: text)
            completionHandler()
        }
    }

    private func handle(_ subject: Subject, action: String, text: String?) async {
        guard let core, let target = await resolve(subject, core: core) else { return }
        route = subject.kind == NotificationKind.message
            ? .panel(PanelRoute(workspaceId: target.workspaceId, panelId: target.panelId))
            : .chat(target)
        guard action == Action.reply, let text, !text.isEmpty else { return }
        guard await core.connected(target.workspaceId) else {
            failure = "Could not reach the workspace to send the reply."
            return
        }
        // A question is answered by its id; anything else takes a prompt.
        let result = if let askId = subject.askId {
            await core.action("agents.answer", ["workspaceId": target.workspaceId, "panelId": target.panelId, "askId": askId, "answer": ["kind": "answers", "answers": [[text]]]])
        } else {
            await core.action("agents.send", ["workspaceId": target.workspaceId, "panelId": target.panelId, "prompt": text])
        }
        if !result.ok { failure = result.message ?? "The agent did not take the reply." }
    }

    /// The session a notification is about: a banner names the workspace, a
    /// push its computer and the workspace there.
    private func resolve(_ subject: Subject, core: CoreHost) async -> AgentRoute? {
        guard let panelId = subject.panelId else { return nil }
        if let workspaceId = subject.workspaceId { return AgentRoute(workspaceId: workspaceId, panelId: panelId) }
        guard let machineId = subject.machineId, let workspace = subject.pushedWorkspace,
              let workspaceId = await core.pushedWorkspace(machineId: machineId, workspace: workspace) else { return nil }
        return AgentRoute(workspaceId: workspaceId, panelId: panelId)
    }
}

/// Owns the core and the notifier from launch, so a notification that
/// launched the app is handled.
final class AppDelegate: NSObject, UIApplicationDelegate {
    @MainActor let core = CoreHost()
    @MainActor let notifier = Notifier()

    @MainActor
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        notifier.attach(core)
        return true
    }

    @MainActor
    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        notifier.registered(deviceToken: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        print("push registration failed: \(error)")
    }
}
