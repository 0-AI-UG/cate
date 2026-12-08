// The app's home lists threads waiting on the person, followed by paired
// workspaces. The core matches search for both lists.

import SwiftUI

struct HomeView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    @Environment(\.navigate) private var navigate
    let join: () -> Void
    @State private var query = ""
    @State private var closing: String?
    @State private var choosingWorkspace = false

    var body: some View {
        Group {
            if !core.ready, core.workspaces.isEmpty, core.closed.isEmpty {
                ProgressView()
            } else {
                list
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.background)
        .navigationTitle("Cate")
        .navigationBarTitleDisplayMode(.inline)
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search agents, terminals, workspaces")
        .onChange(of: query) { _, query in core.setSearch(query) }
        .closeDialog($closing)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                NavigationLink(value: DeviceSettingsRoute()) {
                    Label("Settings", systemImage: "gearshape")
                }
            }
            ToolbarItem(placement: .primaryAction) {
                Button("Join a workspace", systemImage: "plus", action: join)
                    .disabled(!core.ready)
            }
        }
        .safeAreaInset(edge: .bottom, alignment: .trailing) {
            if !core.workspaces.isEmpty { newAgentButton }
        }
    }

    private var noWorkspaces: some View {
        ContentUnavailableView {
            Label("No workspaces", systemImage: "desktopcomputer")
        } description: {
            Text("Pair this phone with a workspace open on your computer, then follow and steer its agents from here.")
        } actions: {
            Button("Join a workspace", action: join).buttonStyle(.glassProminent)
        }
    }

    private var newAgentButton: some View {
        let connected = core.workspaces.filter(\.connection.usable)
        return Button {
            if connected.count == 1 {
                navigate(NewAgentRoute(workspaceId: connected[0].id))
            } else {
                choosingWorkspace = true
            }
        } label: {
            Image(systemName: "square.and.pencil")
                .font(.title2.weight(.medium))
                .foregroundStyle(palette.background)
                .frame(width: 44, height: 44)
        }
        .buttonStyle(.glassProminent)
        .buttonBorderShape(.circle)
        .tint(palette.textPrimary)
        .accessibilityLabel("New Agent")
        .disabled(connected.isEmpty)
        .padding(.trailing, 20)
        .padding(.bottom, 8)
        .confirmationDialog("New agent in", isPresented: $choosingWorkspace, titleVisibility: .visible) {
            ForEach(connected) { workspace in
                Button(workspace.name) { navigate(NewAgentRoute(workspaceId: workspace.id)) }
            }
        }
    }

    private var list: some View {
        let query = core.search.query
        let matchingIDs = Set(core.search.workspaceIds)
        let workspaces = core.workspaces.filter { query.isEmpty || matchingIDs.contains($0.id) }
        let closed = core.closed.filter { query.isEmpty || matchingIDs.contains($0.id) }
        return List {
            if !query.isEmpty, core.threads.isEmpty, workspaces.isEmpty, closed.isEmpty, core.unreportedAgents == nil {
                ContentUnavailableView.search(text: query).listRowBackground(Color.clear)
            } else {
                Section {
                    if let unreported = core.unreportedAgents {
                        UnreportedAgentsRow(unreported: unreported)
                    }
                    ForEach(core.threads) { thread in
                        ThreadRow(thread: thread)
                    }
                    if core.threads.isEmpty, core.unreportedAgents == nil {
                        Text(query.isEmpty ? "No threads need your attention" : "No matching threads")
                            .font(.subheadline)
                            .foregroundStyle(.theme(\.textSecondary))
                    }
                } header: {
                    sectionTitle("Threads")
                }
                .listRowBackground(palette.surface)
            }
            if query.isEmpty || !workspaces.isEmpty || !closed.isEmpty {
                Section {
                    if workspaces.isEmpty, closed.isEmpty {
                        noWorkspaces
                    }
                    ForEach(workspaces) { workspace in
                        NavigationLink(value: workspace.id) {
                            workspaceLabel(workspace.name, summary: workspace.summary)
                        }
                        .swipeActions {
                            Button("Forget", role: .destructive) { Task { await core.forget(workspace.id) } }
                            Button("Close") { closing = workspace.id }
                                .tint(palette.textMuted)
                        }
                    }
                    ForEach(closed) { workspace in
                        Button { Task { await core.open(workspace.id) } } label: {
                            workspaceLabel(workspace.name, summary: "Closed on this phone", closed: true)
                        }
                        .swipeActions {
                            Button("Forget", role: .destructive) { Task { await core.forget(workspace.id) } }
                        }
                    }
                } header: {
                    sectionTitle("Workspaces")
                }
                .listRowBackground(palette.surface)
            }
        }
        .listSectionSpacing(14)
        .scrollContentBackground(.hidden)
        .refreshable { await core.openAll() }
    }

    private func sectionTitle(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .font(.largeTitle.bold())
            .foregroundStyle(.theme(\.textPrimary))
            .textCase(nil)
            .padding(.vertical, 4)
            .accessibilityAddTraits(.isHeader)
    }

    private func workspaceLabel(_ name: String, summary: String, closed: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(name).font(.headline).foregroundStyle(.theme(\.textPrimary))
            Text(summary)
                .font(.subheadline)
                .foregroundStyle(closed ? palette.textMuted : palette.textSecondary)
                .lineLimit(2)
        }
        .padding(.vertical, 2)
    }
}

/// The one warning for every agent whose status does not reach Cate (it
/// runs without Cate integration): one quiet line that opens the first workspace
/// with one.
struct UnreportedAgentsRow: View {
    @Environment(\.navigate) private var navigate
    let unreported: UnreportedAgents

    var body: some View {
        Button { navigate(unreported.workspaceId) } label: {
            Label("\(unreported.count == 1 ? "1 agent" : "\(unreported.count) agents") without Cate integration", systemImage: "exclamationmark.triangle")
                .font(.subheadline)
                .foregroundStyle(.theme(\.textSecondary))
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
    }
}

/// A thread: its agent (or a terminal for a command), title, where it runs,
/// and what it asked for. Tapping opens the agent's chat,
/// or the terminal a command ran in.
struct ThreadRow: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.navigate) private var navigate
    @Environment(\.palette) private var palette
    let thread: AgentThread
    @State private var failure: OpFailure?

    private var isAgent: Bool { thread.agentId != nil }
    private var terminal: PanelRoute { PanelRoute(workspaceId: thread.workspaceId, panelId: thread.panelId) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Button {
                if isAgent {
                    navigate(AgentRoute(workspaceId: thread.workspaceId, panelId: thread.panelId))
                } else {
                    navigate(terminal)
                }
            } label: {
                content.contentShape(.rect)
            }
            .buttonStyle(.plain)
        }
        .padding(.vertical, 4)
        .swipeActions(edge: .trailing) {
            if isAgent {
                Button("Review", systemImage: "arrow.left.arrow.right") { review() }
                    .tint(palette.textMuted)
            }
        }
        .contextMenu {
            if isAgent {
                Button("Review Changes", systemImage: "arrow.left.arrow.right") { review() }
            }
            Button("Open Terminal", systemImage: "terminal") { navigate(terminal) }
        }
        .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    private var content: some View {
        HStack(alignment: .top, spacing: 12) {
            AgentLogo(agentId: thread.agentId, name: thread.agentName)
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(thread.title)
                        .font(.body.weight(.semibold))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if let since = thread.since {
                        TimelineView(.everyMinute) { _ in
                            Text(Date(timeIntervalSince1970: since / 1000), format: .relative(presentation: .numeric, unitsStyle: .narrow))
                        }
                        .font(.caption)
                        .foregroundStyle(.theme(\.textMuted))
                    }
                }
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundStyle(.theme(\.textSecondary))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if let lines = thread.changedLines {
                        Text("+\(lines.additions) −\(lines.deletions)")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.theme(\.textMuted))
                    }
                }
                if let attention = thread.attention {
                    AttentionText(text: attention)
                }
            }
        }
        .foregroundStyle(.theme(\.textPrimary))
    }

    /// "workspace · worktree".
    private var subtitle: String {
        [thread.workspaceName, thread.worktree]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
            .joined(separator: " · ")
    }

    private func review() {
        Task {
            if let route = await core.reviewAgent(thread.workspaceId, panelId: thread.panelId) {
                navigate(route)
            } else {
                failure = OpFailure(message: "The agent's changes could not be shown.")
            }
        }
    }
}

/// An agent's logo, or a terminal for a plain command, on a raised square.
private struct AgentLogo: View {
    let agentId: String?
    let name: String?

    var body: some View {
        Group {
            if let agentId {
                Image("agent-\(agentId)")
                    .resizable()
                    .scaledToFit()
                    .frame(width: 20, height: 20)
                    .accessibilityLabel(name ?? "Agent")
            } else {
                Image(systemName: "terminal")
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(.theme(\.textPrimary))
                    .accessibilityLabel("Command")
            }
        }
        .frame(width: 34, height: 34)
        .background(.theme(\.raised), in: .rect(cornerRadius: 10))
    }
}

/// What an agent asked for while it waits on the person, in a quiet inset.
private struct AttentionText: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.callout)
            .foregroundStyle(.theme(\.textPrimary))
            .lineLimit(3)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(.theme(\.raised), in: .rect(cornerRadius: 10))
            .padding(.top, 4)
    }
}

private extension Workspace {
    /// Where it runs and how it is: its agents while connected, else its
    /// connection in the core's words.
    var summary: String {
        let state: String
        if connection.kind == .connected {
            state = agents.isEmpty ? "No agents" : agents.count == 1 ? "1 agent" : "\(agents.count) agents"
        } else {
            state = connection.title.isEmpty ? connection.text : connection.title
        }
        // No machine yet for a remembered workspace before the core's first state.
        return machineName.isEmpty ? state : "\(machineName) · \(state)"
    }
}
