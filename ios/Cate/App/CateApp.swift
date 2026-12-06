// The iOS shell (architecture 15): native SwiftUI over the client core, which
// runs headless in a hidden web view (CoreHost). One stack: the workspaces,
// then a workspace's places (its dock and canvases) and its panels. A pairing link (the QR
// code's universal link scanned with the Camera app, or `cate://pair` from its web page)
// opens the join sheet and joins; a
// notification opens its workspace and the agent it is about.

import SwiftUI

@main
struct CateApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        WindowGroup {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("--chat-scroll-fixture") {
                ChatScrollFixture().environment(delegate.core)
            } else {
                appRoot
            }
            #else
            appRoot
            #endif
        }
    }

    private var appRoot: some View {
        RootView()
            .environment(delegate.core)
            .environment(delegate.notifier)
            // The core's web view must be in the window to keep running.
            .background(HiddenCoreView(webView: delegate.core.webView))
    }
}

struct RootView: View {
    @Environment(CoreHost.self) private var core
    @Environment(Notifier.self) private var notifier
    @Environment(\.scenePhase) private var scenePhase
    @State private var path = NavigationPath()
    @State private var joining: JoinRequest?

    var body: some View {
        NavigationStack(path: $path) {
            WorkspacesView(join: { joining = JoinRequest(link: nil) })
                .navigationDestination(for: String.self) { WorkspaceView(workspaceId: $0) }
                .navigationDestination(for: DeviceSettingsRoute.self) { _ in DeviceSettingsView() }
                .agentDestinations()
        }
        .environment(\.joinWorkspace) { joining = JoinRequest(link: nil) }
        // Every screen goes on this one path: a screen shown apart from it
        // (`navigationDestination(isPresented:)`) is dropped when the path
        // changes, as a chat opened from it does.
        .environment(\.navigate) { path.append($0) }
        .sheet(item: $joining) { request in
            JoinView(link: request.link) { workspaceId in
                joining = nil
                path = NavigationPath([workspaceId])
            }
        }
        .onChange(of: notifier.route) { _, route in
            guard let route else { return }
            notifier.route = nil
            var next = NavigationPath()
            next.append(route.workspaceId)
            next.append(route)
            path = next
        }
        .alert("Close terminal?", isPresented: Binding(get: { core.confirmation != nil }, set: { _ in })) {
            Button("Close", role: .destructive) { core.answerConfirmation(true) }
            Button("Cancel", role: .cancel) { core.answerConfirmation(false) }
        } message: {
            Text(core.confirmation ?? "")
        }
        .alert("Trust this workspace?", isPresented: Binding(get: { core.trustPrompt != nil }, set: { _ in })) {
            Button("Trust") { Task { _ = await core.action("workspaces.answerTrust", ["trusted": true]) } }
            Button("Not Now", role: .cancel) { Task { _ = await core.action("workspaces.answerTrust", ["trusted": false]) } }
        } message: {
            Text("\(core.trustPrompt?.label ?? "This workspace") runs terminals, agents and git only once it is trusted. Trusting it applies for everyone who opens it.")
        }
        .confirmationDialog("Open link", isPresented: Binding(get: { core.linkPrompt != nil }, set: { _ in }), titleVisibility: .visible, presenting: core.linkPrompt) { _ in
            Button("In Cate") { core.answerLinkPrompt("cate") }
            Button("In Safari") { core.answerLinkPrompt("external") }
            Button("Cancel", role: .cancel) { core.answerLinkPrompt("cancel") }
        } message: { prompt in
            Text("\(prompt.url)\n\nYou can change this later in Settings.")
        }
        .alert("Not sent", isPresented: Binding(get: { notifier.failure != nil }, set: { if !$0 { notifier.failure = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(notifier.failure ?? "")
        }
        // The core's notification gate shows no banner while the app is in
        // front and `notifyOnlyWhenUnfocused` is on.
        .onChange(of: scenePhase, initial: true) { _, phase in
            Task { await core.call("app.setActive", ["active": phase == .active]) }
        }
        .onOpenURL { url in
            guard QRScanner.isPairingLink(url.absoluteString) else { return }
            joining = JoinRequest(link: url.absoluteString)
        }
        .overlay {
            if let failure = core.failure {
                ContentUnavailableView("Cate could not start", systemImage: "exclamationmark.triangle", description: Text(failure))
                    .background(.background)
            }
        }
    }
}

extension View {
    /// The screens a workspace leads to: its panels, its agents and their
    /// chats, a new agent chat and the workspace itself.
    func agentDestinations() -> some View {
        navigationDestination(for: PanelRoute.self) { PanelView(route: $0) }
            .navigationDestination(for: AgentRoute.self) { AgentChatView(workspaceId: $0.workspaceId, panelId: $0.panelId) }
            .navigationDestination(for: NewAgentRoute.self) { AgentChatView(workspaceId: $0.workspaceId, panelId: nil, placement: $0.placement) }
            .navigationDestination(for: AgentsRoute.self) { AgentsView(workspaceId: $0.workspaceId) }
            .navigationDestination(for: SettingsRoute.self) { SettingsView(workspaceId: $0.workspaceId) }
    }
}

struct JoinRequest: Identifiable {
    let id = UUID()
    let link: String?
}

/// Keeps the core's web view in the window, invisible and out of the way.
struct HiddenCoreView: UIViewRepresentable {
    let webView: UIView

    func makeUIView(context: Context) -> UIView {
        let container = UIView(frame: .zero)
        container.isUserInteractionEnabled = false
        container.alpha = 0.01
        webView.frame = CGRect(x: 0, y: 0, width: 1, height: 1)
        container.addSubview(webView)
        return container
    }

    func updateUIView(_ view: UIView, context: Context) {}
}
