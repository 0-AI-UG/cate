// The iOS shell: native SwiftUI over the client core, which
// runs headless in a hidden web view (CoreHost). The home lists threads and
// workspaces on one navigation stack that opens chats, workspaces and panels.
// A pairing link (the QR code's
// universal link scanned with the Camera app, or `cate://pair` from its web
// page) opens the connect sheet; a notification opens its agent's chat.

import SwiftUI

@main
struct CateApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        WindowGroup {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("--chat-scroll-fixture") {
                ChatScrollFixture().environment(delegate.core)
            } else if ProcessInfo.processInfo.arguments.contains("--terminal-fixture") {
                TerminalFixture().environment(delegate.core)
            } else if ProcessInfo.processInfo.arguments.contains("--terminal-places") {
                TerminalPlacesFixture().environment(delegate.core)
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
    @State private var connecting: ConnectRequest?

    var body: some View {
        NavigationStack(path: $path) {
            HomeView(connect: connect)
                .keepsNavigationBar()
                .navigationDestination(for: String.self) { WorkspaceView(workspaceId: $0) }
                .navigationDestination(for: DeviceSettingsRoute.self) { _ in DeviceSettingsView() }
                .navigationDestination(for: ComputerRoute.self) { ComputerView(id: $0.id) }
                .navigationDestination(for: SettingsRoute.self) { SettingsView(workspaceId: $0.workspaceId) }
                .navigationDestination(for: PanelRoute.self) { PanelView(route: $0).keepsNavigationBar() }
                .navigationDestination(for: CanvasPanelRoute.self) { route in
                    PanelView(route: route.panel)
                        .navigationTransition(.zoom(sourceID: route.panel.panelId, in: route.zoom))
                }
                .navigationDestination(for: AgentRoute.self) { AgentChatView(workspaceId: $0.workspaceId, panelId: $0.panelId).keepsNavigationBar() }
                .navigationDestination(for: SubagentRoute.self) { SubagentChatView(route: $0) }
                .navigationDestination(for: NewAgentRoute.self) { AgentChatView(workspaceId: $0.workspaceId, panelId: nil, placement: $0.placement) }
        }
        .environment(\.navigate) { path.append($0) }
        .environment(\.goHome) { path = NavigationPath() }
        .environment(\.connectComputer, connect)
        .sheet(item: $connecting) { request in
            ConnectView(link: request.link) {
                connecting = nil
                path = NavigationPath()
            }
        }
        .onChange(of: notifier.route) { _, route in
            guard let route else { return }
            notifier.route = nil
            var next = NavigationPath()
            switch route {
            case .chat(let chat): next.append(chat)
            case .panel(let panel): next.append(panel)
            }
            path = next
        }
        .modifier(CorePrompts())
        #if DEBUG
        .overlay { if ProcessInfo.processInfo.arguments.contains("--navigation-bar-fixture") { NavigationBarFixture() } }
        #endif
        .onChange(of: scenePhase, initial: true) { _, phase in
            core.ask("app.active", "app.setActive", ["active": phase == .active])
            // The person may come back from Settings.
            if phase == .active { Task { await notifier.refreshPermission() } }
        }
        .onOpenURL { url in
            guard QRScanner.isPairingLink(url.absoluteString) else { return }
            connecting = ConnectRequest(link: url.absoluteString)
        }
        .onChange(of: core.computers.isEmpty, initial: true) { _, empty in if !empty { notifier.askIfNeeded() } }
        .overlay {
            if let failure = core.failure {
                ContentUnavailableView("Cate could not start", systemImage: "exclamationmark.triangle", description: Text(failure))
                    .background(.background)
            }
        }
        .themed(core)
    }

    private func connect() {
        connecting = ConnectRequest(link: nil)
    }
}

/// What the core asks the person, wherever they are: a destructive action
/// (closing a terminal, discarding changes), trusting a workspace, where a link opens; and a notification action that
/// did not go through.
private struct CorePrompts: ViewModifier {
    @Environment(CoreHost.self) private var core
    @Environment(Notifier.self) private var notifier

    func body(content: Content) -> some View {
        content
            .alert(core.confirmation?.title ?? "", isPresented: Binding(get: { core.confirmation != nil }, set: { _ in }), presenting: core.confirmation) { request in
                Button(request.confirmLabel, role: .destructive) { core.answerConfirmation(true) }
                Button("Cancel", role: .cancel) { core.answerConfirmation(false) }
            } message: { request in
                Text(request.message)
            }
            .alert("Trust this workspace?", isPresented: Binding(get: { core.trustPrompt != nil }, set: { _ in })) {
                Button("Trust") { Task { _ = await core.action("workspaces.answerTrust", ["trusted": true]) } }
                Button("Not Now", role: .cancel) { Task { _ = await core.action("workspaces.answerTrust", ["trusted": false]) } }
            } message: {
                Text("\(core.trustPrompt?.label ?? "This workspace") runs terminals, agents and git only once it is trusted. Trusting it applies for everyone who opens it.")
            }
            .alert("Open link", isPresented: Binding(get: { core.linkPrompt != nil }, set: { _ in }), presenting: core.linkPrompt) { _ in
                Button("In Cate") { core.answerLinkPrompt("cate") }
                Button("In Safari") { core.answerLinkPrompt("external") }
                Button("Cancel", role: .cancel) { core.answerLinkPrompt("cancel") }
            } message: { prompt in
                Text("\(prompt.url)\n\nYou can change this later in Settings.")
            }
            // Swiped away, it opens nothing.
            .sheet(item: Binding(get: { core.spotRequest }, set: { next in if next == nil, let id = core.spotRequest?.id { core.answerSpot(id, nil) } })) { request in
                SpotRequestSheet(request: request).id(request.id)
            }
            .alert("Not sent", isPresented: Binding(get: { notifier.failure != nil }, set: { if !$0 { notifier.failure = nil } })) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(notifier.failure ?? "")
            }
    }
}

struct ConnectRequest: Identifiable {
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

extension EnvironmentValues {
    /// Opens the connect sheet (pairing again with a computer that refuses).
    @Entry var connectComputer: () -> Void = {}
    /// Back to the home screen: what was on screen is gone.
    @Entry var goHome: () -> Void = {}
    /// Opens a route's screen on the app's navigation stack.
    @Entry var navigate: (any Hashable) -> Void = { _ in }
}
