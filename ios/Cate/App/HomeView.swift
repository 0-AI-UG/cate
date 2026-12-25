// The app's home lists threads waiting on the person, followed by the
// computers with their workspaces, open or not. The core matches search for
// both lists.

import SwiftUI

struct HomeView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    @Environment(\.navigate) private var navigate
    let connect: () -> Void
    @State private var query = ""
    @State private var closing: String?
    @State private var managing: WorkspaceChange?
    @State private var choosingWorkspace = false

    var body: some View {
        Group {
            if !core.ready, core.computers.isEmpty {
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
        .workspaceChange($managing)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                NavigationLink(value: DeviceSettingsRoute()) {
                    Label("Settings", systemImage: "gearshape")
                }
            }
            ToolbarItem(placement: .primaryAction) {
                Button("Connect a computer", systemImage: "plus", action: connect)
                    .disabled(!core.ready)
            }
        }
        .safeAreaInset(edge: .bottom, alignment: .trailing) {
            if !core.workspaces.isEmpty { newAgentButton }
        }
    }

    private var noComputers: some View {
        ContentUnavailableView {
            Label("No computers", systemImage: "desktopcomputer")
        } description: {
            Text("Connect this phone to a computer and all its workspaces, then follow and steer its agents from here.")
        } actions: {
            Button("Connect a computer", action: connect).buttonStyle(.glassProminent)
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
                Button(core.computers.count > 1 ? "\(workspace.name) on \(core.computer(workspace.machine)?.name ?? "")" : workspace.name) { navigate(NewAgentRoute(workspaceId: workspace.id)) }
            }
        }
    }

    private var list: some View {
        let query = core.search.query
        let matchingIDs = Set(core.search.workspaceIds)
        let workspaces = core.workspaces.filter { query.isEmpty || matchingIDs.contains($0.id) }
        let computers = core.computers.filter { computer in query.isEmpty || workspaces.contains { $0.machine == computer.id } }
        return List {
            if !query.isEmpty, core.threads.isEmpty, workspaces.isEmpty, core.unreportedAgents == nil {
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
            if core.computers.isEmpty, query.isEmpty {
                Section { noComputers } header: { sectionTitle("Workspaces") }
                    .listRowBackground(palette.surface)
            }
            ForEach(computers) { computer in
                let own = workspaces.filter { $0.machine == computer.id }
                Section {
                    ForEach(own) { workspace in
                        NavigationLink(value: workspace.id) {
                            WorkspaceRow(workspace: workspace, reachable: computer.connection.usable)
                        }
                        // By name alone, whatever state the row shows.
                        .accessibilityIdentifier(workspace.name)
                        .swipeActions {
                            if workspace.connection.kind != .closed {
                                Button("Close") { closing = workspace.id }
                                    .tint(palette.textMuted)
                            }
                        }
                        .contextMenu {
                            Button("Rename", systemImage: "pencil") { managing = .rename(workspace) }
                                .disabled(!computer.connection.usable)
                            Button("Hide on This Phone", systemImage: "eye.slash") { managing = .hide(workspace) }
                            Button("Remove Workspace", systemImage: "trash", role: .destructive) { managing = .remove(workspace) }
                                .disabled(!computer.connection.usable)
                        }
                    }
                    if own.isEmpty, computer.connection.usable {
                        Text("No workspaces yet")
                            .font(.subheadline)
                            .foregroundStyle(.theme(\.textSecondary))
                    }
                } header: {
                    VStack(alignment: .leading, spacing: 2) {
                        if computer.id == computers.first?.id { sectionTitle("Workspaces") }
                        ComputerHeading(computer: computer)
                    }
                }
                .listRowBackground(palette.surface)
            }
        }
        .listSectionSpacing(14)
        .scrollContentBackground(.hidden)
        .refreshable { await core.retryAll() }
    }

    private func sectionTitle(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .font(.largeTitle.bold())
            .foregroundStyle(.theme(\.textPrimary))
            .textCase(nil)
            .padding(.vertical, 4)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A change a person asked for in a workspace's row.
private enum WorkspaceChange {
    /// For everyone.
    case rename(Workspace)
    /// On this phone only.
    case hide(Workspace)
    /// Off its computer's list, for everyone.
    case remove(Workspace)
}

private extension View {
    /// Asks what the change needs asking, then does it.
    func workspaceChange(_ change: Binding<WorkspaceChange?>) -> some View {
        modifier(WorkspaceChangeDialog(change: change))
    }
}

private struct WorkspaceChangeDialog: ViewModifier {
    @Environment(CoreHost.self) private var core
    @Binding var change: WorkspaceChange?
    @State private var renaming: Workspace?
    @State private var name = ""
    @State private var question: Question?
    @State private var failure: OpFailure?

    private struct Question {
        let warning: WorkspaceWarning
        let confirm: String
        let run: () async -> ActionResult
    }

    func body(content: Content) -> some View {
        content
            .onChange(of: change != nil) { _, asked in
                guard asked, let next = change else { return }
                change = nil
                Task { await ask(next) }
            }
            .alert(
                "Rename Workspace",
                isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } }),
                presenting: renaming
            ) { workspace in
                TextField("Name", text: $name)
                Button("Rename") {
                    let next = name.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !next.isEmpty { run { await core.rename(workspace.id, to: next) } }
                }
                Button("Cancel", role: .cancel) {}
            } message: { _ in
                Text("The name changes for everyone.")
            }
            .alert(
                question?.warning.message ?? "",
                isPresented: Binding(get: { question != nil }, set: { if !$0 { question = nil } }),
                presenting: question
            ) { question in
                Button(question.confirm, role: .destructive) { run(question.run) }
                Button("Cancel", role: .cancel) {}
            } message: { question in
                Text(question.warning.detail)
            }
            .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    private func ask(_ change: WorkspaceChange) async {
        switch change {
        case .rename(let workspace):
            name = workspace.name
            renaming = workspace
        case .hide(let workspace):
            let id = workspace.id
            if let warning = await core.hideWarning(id) {
                question = Question(warning: warning, confirm: "Stop and Hide") { await core.hide(id) }
            } else {
                run { await core.hide(id) }
            }
        case .remove(let workspace):
            let id = workspace.id
            guard let warning = await core.removeWarning(id) else { return }
            question = Question(warning: warning, confirm: "Remove") { await core.remove(id) }
        }
    }

    private func run(_ work: @escaping () async -> ActionResult) {
        Task {
            let result = await work()
            if !result.ok { failure = OpFailure(message: result.message ?? "Could not change the workspace.") }
        }
    }
}

/// A computer over its workspaces: its name and, once for all of them, how it
/// is while it is not connected. Tapping opens its settings.
private struct ComputerHeading: View {
    @Environment(\.navigate) private var navigate
    let computer: Computer

    var body: some View {
        Button { navigate(ComputerRoute(id: computer.id)) } label: {
            HStack(spacing: 6) {
                Image(systemName: "desktopcomputer")
                Text(computer.name).fontWeight(.semibold).lineLimit(1)
                if !computer.connection.title.isEmpty {
                    Text(computer.connection.title).foregroundStyle(.theme(\.textMuted)).lineLimit(1)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(.theme(\.textMuted))
            }
            .font(.subheadline)
            .foregroundStyle(.theme(\.textSecondary))
            .textCase(nil)
            .padding(.vertical, 4)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityHint("Opens the computer's settings")
    }
}

/// A workspace and how it is; faded while its computer, whose heading says
/// why, is not connected.
private struct WorkspaceRow: View {
    let workspace: Workspace
    let reachable: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(workspace.name).font(.headline).foregroundStyle(.theme(\.textPrimary))
            Text(reachable ? workspace.summary : workspace.root)
                .font(.subheadline)
                .foregroundStyle(.theme(\.textSecondary))
                .lineLimit(2)
        }
        .padding(.vertical, 2)
        .opacity(reachable ? 1 : 0.55)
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

/// A thread: its agent, title, where it runs, and what it asked for. Tapping
/// opens the agent's chat (its terminal while the agent is not yet known).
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

    /// "workspace · worktree", with its computer when there are several.
    private var subtitle: String {
        [thread.workspaceName, core.computers.count > 1 ? thread.machineName : nil, thread.worktree]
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
    /// Its agents while this phone is in it, else how it is.
    var summary: String {
        switch connection.kind {
        case .connected where connection.title.isEmpty:
            agents.isEmpty ? "No agents" : agents.count == 1 ? "1 agent" : "\(agents.count) agents"
        case .closed: open ? "Open on the computer" : "Not open"
        default: connection.title
        }
    }
}
