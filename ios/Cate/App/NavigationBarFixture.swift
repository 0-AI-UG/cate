#if DEBUG
import SwiftUI
import UserNotifications

/// Hides the app's navigation bar behind SwiftUI's back, and sends notifications
/// of agents. Launch with --navigation-bar-fixture.
struct NavigationBarFixture: View {
    @State private var hidden = 0

    var body: some View {
        VStack {
            Button("Notify") { Task { await Self.notify() } }
            Button("Hide bar \(hidden)") {
                let windows = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows)
                guard let navigation = windows.lazy.compactMap({ Self.navigation(in: $0.rootViewController) }).first else { return }
                navigation.setNavigationBarHidden(true, animated: false)
                if navigation.isNavigationBarHidden { hidden += 1 }
            }
        }
    }

    /// Notifications of agents, each once the banner before it is gone.
    private static func notify() async {
        let center = UNUserNotificationCenter.current()
        guard (try? await center.requestAuthorization(options: [.alert])) == true else { return }
        for index in 1...3 {
            let content = UNMutableNotificationContent()
            content.title = "Agent \(index)"
            content.body = "Needs input"
            content.userInfo = ["workspaceId": "fixture", "panelId": "agent-\(index)", "kind": "agent.needsInput"]
            try? await center.add(UNNotificationRequest(identifier: "fixture-\(index)", content: content, trigger: UNTimeIntervalNotificationTrigger(timeInterval: 15 * Double(index), repeats: false)))
        }
    }

    private static func navigation(in controller: UIViewController?) -> UINavigationController? {
        guard let controller else { return nil }
        return controller as? UINavigationController ?? controller.children.lazy.compactMap { navigation(in: $0) }.first
    }
}
#endif
