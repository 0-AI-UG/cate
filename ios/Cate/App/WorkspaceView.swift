// One workspace as Cate lays it out: one of its dock's panels on screen at a
// time, picked in the row of chips under the title; a canvas panel shows its
// map (PlaceViews). The last few panels shown stay open behind it, so
// switching back is instant, and the dock's sessions are opened ahead
// (`panel.warm`). `+` adds a panel to the dock, or on a canvas at a spot
// picked on its map. On a canvas the bottom bar starts a new agent there.
// The title menu adds a surface picker to the dock, opens the selected
// panel's agent chat, starts an agent or closes the panel. Workspace settings show who
// else is here, and closing or stopping it.

import SwiftUI
import UIKit

struct WorkspaceView: View {
    @Environment(CoreHost.self) private var core
    let workspaceId: String
    /// The dock panel on screen.
    @State private var selected: String?
    /// The canvas point in the middle of the map on screen.
    @State private var center: CGPoint?
    /// A new panel's type, while it waits for its spot on the canvas.
    @State private var placing: PanelChoice?
    /// A canvas note whose text is being edited.
    @State private var editingNote: String?
    @Environment(\.navigate) private var navigate
    /// The dock panels shown last, the one on screen last; they stay open.
    @State private var kept: [String] = []
    /// It was asked to open: closed from then on means it stayed closed.
    @State private var asked = false

    /// How many dock panels stay open, the one on screen included.
    private static let keptCount = 3

    var body: some View {
        let workspace = core.workspace(workspaceId)
        let connected = workspace?.connection.usable == true
        let docked = (workspace?.panels ?? []).filter { $0.onCanvas == nil }
        let panel = selected.flatMap { id in docked.first { $0.id == id } }
        let canvas = panel?.type == "canvas" ? panel : nil
        let agent = workspace?.agents.first { $0.panelId == panel?.id }
        let placement = canvas.map { Placement(canvasPanelId: $0.id, point: center) }
        Group {
            if let workspace, workspace.panels != nil {
                ZStack {
                    ForEach(docked.filter { kept.contains($0.id) && $0.type != "canvas" }) { shown in
                        let onScreen = shown.id == panel?.id
                        PanelView(route: PanelRoute(workspaceId: workspaceId, panelId: shown.id), inWorkspace: true)
                            .environment(\.panelOnScreen, onScreen)
                            .opacity(onScreen ? 1 : 0)
                            .allowsHitTesting(onScreen)
                            .accessibilityHidden(!onScreen)
                    }
                    if let canvas {
                        PlaceHost(workspaceId: workspaceId) { actions in
                            CanvasPlace(workspaceId: workspaceId, canvasPanel: canvas, actions: actions, center: $center, placing: $placing, editingNote: $editingNote)
                        }
                        .id(canvas.id)
                    } else if panel == nil {
                        ContentUnavailableView("Nothing in the dock", systemImage: "rectangle.stack", description: Text("Add a panel with +, or start an agent."))
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .disabled(!connected)
                .allowsHitTesting(connected)
                .safeAreaInset(edge: .top, spacing: canvas == nil ? nil : 0) {
                    VStack(spacing: 0) {
                        if !docked.isEmpty { PlaceSwitcher(panels: docked, selected: $selected) }
                        if !connected { ConnectionBanner(workspace: workspace) }
                    }
                }
            } else if let workspace, workspace.connection.kind == .closed, !asked {
                ProgressView("Opening the workspace.")
            } else if let workspace {
                ConnectionState(workspace: workspace)
            } else {
                ContentUnavailableView("Workspace not found", systemImage: "desktopcomputer.trianglebadge.exclamationmark")
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.theme(\.canvas))
        .scrollEdgeEffectHidden(for: .top)
        .toolbarBackgroundVisibility(.hidden, for: .navigationBar)
        .navigationTitle(workspace?.name ?? "Workspace")
        .navigationSubtitle(workspace.map { subtitle($0, panels: docked.count) } ?? "")
        .navigationBarTitleDisplayMode(.inline)
        // A title menu only while it has something (every item needs the
        // connection), set from a background so the screen keeps its
        // identity when it comes and goes.
        .background {
            if workspace?.panels != nil, connected {
                Color.clear.toolbarTitleMenu {
                    Section {
                        Button("New Panel", systemImage: "plus") {
                            Task {
                                if let id = await core.createPanel(workspaceId, type: "surface", at: nil) {
                                    selected = id
                                }
                            }
                        }
                        if canvas == nil {
                            if let agent {
                                Button("Open Chat", systemImage: "bubble.left") {
                                    navigate(AgentRoute(workspaceId: workspaceId, panelId: agent.panelId))
                                }
                            }
                            Button("New Agent", systemImage: "square.and.pencil") { navigate(NewAgentRoute(workspaceId: workspaceId)) }
                        }
                    }
                    if let panel {
                        Section {
                            Button("Close \(panel.title)", systemImage: "xmark", role: .destructive) {
                                Task { await core.removePanel(workspaceId, panelId: panel.id) }
                            }
                        }
                    }
                }
            }
        }
        .toolbar {
            if let workspace, !workspace.others.isEmpty {
                ToolbarItem(placement: .topBarTrailing) {
                    PresenceAvatars(others: workspace.others)
                }
            }
            if workspace?.panels != nil, connected {
                ToolbarItem(placement: .topBarTrailing) {
                    NewPanelMenu(
                        workspaceId: workspaceId,
                        placement: placement,
                        opened: placement == nil ? { selected = $0 } : nil,
                        pick: placement == nil ? nil : { placing = $0 },
                        noted: placement == nil ? nil : { editingNote = $0 }
                    )
                }
            }
            if workspace != nil {
                ToolbarItem(placement: .topBarTrailing) {
                    NavigationLink(value: SettingsRoute(workspaceId: workspaceId)) {
                        Label("Settings", systemImage: "gearshape")
                    }
                }
            }
            if connected, let placement {
                ToolbarSpacer(.flexible, placement: .bottomBar)
                ToolbarItem(placement: .bottomBar) {
                    NavigationLink(value: NewAgentRoute(workspaceId: workspaceId, placement: placement)) {
                        Label("New agent here", systemImage: "square.and.pencil").labelStyle(.titleAndIcon)
                    }
                    .buttonStyle(.glassProminent)
                }
            }
        }
        // The first canvas in the dock, else its first panel, until one is
        // picked; another when the one on screen closes.
        .onChange(of: docked.map(\.id), initial: true) { _, ids in
            kept.removeAll { !ids.contains($0) }
            guard workspace?.panels != nil, selected.map({ !ids.contains($0) }) ?? true else { return }
            selected = docked.first { $0.type == "canvas" }?.id ?? ids.first
            center = nil
        }
        .onChange(of: selected, initial: true) {
            center = nil
            placing = nil
            // The keyboard belongs to the panel left behind.
            UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
            guard let selected else { return }
            kept = Array((kept.filter { $0 != selected } + [selected]).suffix(Self.keptCount))
        }
        .task {
            await core.open(workspaceId)
            // The state that shows it opening comes a moment later.
            try? await Task.sleep(for: .milliseconds(500))
            asked = true
        }
        // Each warm holds the sessions a while; renewed while the workspace is open.
        .task(id: connected ? docked.map(\.id) : []) {
            while connected, !Task.isCancelled {
                await core.call("panel.warm", ["workspaceId": workspaceId, "panelIds": docked.map(\.id)])
                try? await Task.sleep(for: .seconds(25))
            }
        }
    }

    /// Under the title: the connection's words until the workspace's
    /// panels arrive, then its computer and its dock's panels.
    private func subtitle(_ workspace: Workspace, panels: Int) -> String {
        guard workspace.panels != nil else { return workspace.connection.text }
        let count = panels == 1 ? "1 panel" : "\(panels) panels"
        return [core.computer(workspace.machine)?.name, count].compactMap(\.self).joined(separator: " · ")
    }
}

/// The dock's panels as a row of chips under the title, the one on screen
/// filled: the workspace's switcher.
private struct PlaceSwitcher: View {
    @Environment(\.palette) private var palette
    let panels: [Panel]
    @Binding var selected: String?

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal) {
                HStack(spacing: 6) {
                    ForEach(panels) { panel in
                        let on = panel.id == selected
                        Button {
                            selected = panel.id
                        } label: {
                            Label(panel.title, systemImage: PanelIcon.symbol(panel.icon))
                                .labelStyle(.titleAndIcon)
                                .font(.subheadline.weight(on ? .semibold : .medium))
                                .lineLimit(1)
                                .foregroundStyle(on ? palette.background : palette.textPrimary)
                                .padding(.horizontal, 12)
                                .frame(height: 30)
                                .background(on ? palette.textPrimary : palette.surface, in: .capsule)
                                .overlay {
                                    if !on { Capsule().strokeBorder(palette.border, lineWidth: 0.5) }
                                }
                        }
                        .buttonStyle(.plain)
                        .id(panel.id)
                        .accessibilityAddTraits(on ? .isSelected : [])
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 6)
            }
            .scrollIndicators(.hidden)
            .onChange(of: selected, initial: true) { _, id in
                guard let id else { return }
                withAnimation(.snappy) { proxy.scrollTo(id, anchor: .center) }
            }
        }
    }
}

/// While the workspace is not connected: why, and what to do.
private struct ConnectionState: View {
    @Environment(CoreHost.self) private var core
    let workspace: Workspace

    var body: some View {
        if workspace.connection.updating {
            ProgressView(workspace.connection.title)
        } else if workspace.connection.kind == .connecting {
            ProgressView(workspace.connection.text)
        } else {
            ContentUnavailableView {
                Label(workspace.connection.title.isEmpty ? "Not connected" : workspace.connection.title, systemImage: "bolt.horizontal")
            } description: {
                Text(workspace.connection.text)
            } actions: {
                if workspace.connection.kind == .closed {
                    Button("Open") { Task { await core.open(workspace.id) } }.buttonStyle(.glassProminent)
                } else {
                    ConnectionActions(connection: workspace.connection, computer: workspace.machine, workspace: workspace.id)
                }
            }
        }
    }
}

/// Over the last panels seen while the connection is down.
private struct ConnectionBanner: View {
    @Environment(CoreHost.self) private var core
    let workspace: Workspace

    var body: some View {
        HStack(spacing: 10) {
            ConnectionLabel(connection: workspace.connection)
            ConnectionActions(connection: workspace.connection, computer: workspace.machine, workspace: workspace.id, compact: true)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassEffect(.regular, in: .capsule)
        .padding(.top, 4)
    }
}

struct SettingsRoute: Hashable {
    let workspaceId: String
}

/// A workspace's settings: its connection, who else is here, its computer
/// (`ComputerView` has what belongs to that), and closing or stopping it. This
/// device's own are on the home screen (`DeviceSettingsView`).
struct SettingsView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    let workspaceId: String
    @State private var closing: String?
    @State private var stopWarning: WorkspaceWarning?
    @State private var failure: OpFailure?
    @Environment(\.goHome) private var goHome

    var body: some View {
        let workspace = core.workspace(workspaceId)
        List {
            Group {
                if let workspace {
                    Section {
                        ConnectionLabel(connection: workspace.connection)
                        if workspace.connection.kind == .closed {
                            Button("Open") { Task { await core.open(workspaceId) } }
                        } else {
                            ConnectionActions(connection: workspace.connection, computer: workspace.machine, workspace: workspace.id, compact: true)
                        }
                    }
                    if !workspace.others.isEmpty {
                        Section {
                            PresenceRow(others: workspace.others)
                        }
                    }
                    if let computer = core.computer(workspace.machine) {
                        Section {
                            NavigationLink(value: ComputerRoute(id: computer.id)) {
                                LabeledContent {
                                    Text(computer.name)
                                } label: {
                                    Label("Computer", systemImage: "desktopcomputer")
                                }
                            }
                        } footer: {
                            Text(workspace.root)
                        }
                    }
                    Section {
                        if workspace.connection.kind != .closed {
                            Button("Close Workspace", systemImage: "xmark.circle") { closing = workspaceId }
                        }
                        if workspace.open {
                            Button("Stop Workspace", systemImage: "stop.circle", role: .destructive) {
                                Task { stopWarning = await core.stopWarning(workspaceId) }
                            }
                        }
                    }
                }
            }
            .listRowBackground(palette.surface)
        }
        .scrollContentBackground(.hidden)
        .background(palette.background)
        .navigationTitle("Settings")
        .closeDialog($closing, closed: goHome)
        .alert(item: $failure) { Alert(title: Text($0.message)) }
        .alert(
            stopWarning?.message ?? "",
            isPresented: Binding(get: { stopWarning != nil }, set: { if !$0 { stopWarning = nil } }),
            presenting: stopWarning
        ) { _ in
            Button("Stop", role: .destructive) { stop() }
            Button("Cancel", role: .cancel) {}
        } message: { warning in
            Text(warning.detail)
        }
    }

    private func stop() {
        Task {
            let result = await core.stop(workspaceId)
            if result.ok { goHome() } else { failure = OpFailure(message: result.message ?? "Could not stop the workspace.") }
        }
    }
}

/// Who else is here, as overlapping initials.
private struct PresenceAvatars: View {
    @Environment(\.palette) private var palette
    let others: [OtherClient]

    var body: some View {
        HStack(spacing: -6) {
            ForEach(others.prefix(3)) { client in
                Text(client.initials)
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(palette.textPrimary)
                    .frame(width: 26, height: 26)
                    .background(Circle().fill(palette.elevated))
                    .overlay(Circle().stroke(palette.background, lineWidth: 1.5))
                    .opacity(client.attentive ? 1 : 0.6)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Also here: \(others.map(\.name).joined(separator: ", "))")
    }
}


/// Who else is in the workspace: one avatar per other client, its device's
/// initials, faded while it does not have its person's attention.
private struct PresenceRow: View {
    @Environment(\.palette) private var palette
    let others: [OtherClient]

    var body: some View {
        LabeledContent {
            HStack(spacing: -4) {
                ForEach(others.prefix(4)) { client in
                    Text(client.initials)
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(palette.textPrimary)
                        .frame(width: 24, height: 24)
                        .background(Circle().fill(palette.elevated))
                        .overlay(Circle().stroke(palette.surface, lineWidth: 1.5))
                        .opacity(client.attentive ? 1 : 0.6)
                }
            }
        } label: {
            Label("Also here", systemImage: "person.2")
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Also here: \(others.map(\.name).joined(separator: ", "))")
    }
}

extension View {
    /// Closes the workspace `workspaceId` names, asking first, in the core's
    /// words, when that stops running work (as every client closes one).
    /// `closed` runs once it is.
    func closeDialog(_ workspaceId: Binding<String?>, closed: @escaping () -> Void = {}) -> some View {
        modifier(CloseDialog(workspaceId: workspaceId, closed: closed))
    }
}

private struct CloseDialog: ViewModifier {
    @Environment(CoreHost.self) private var core
    @Binding var workspaceId: String?
    let closed: () -> Void
    @State private var warning: (id: String, warning: WorkspaceWarning)?

    func body(content: Content) -> some View {
        content
            .onChange(of: workspaceId) { _, id in
                guard let id else { return }
                Task {
                    if let found = await core.closeWarning(id) {
                        warning = (id, found)
                    } else {
                        await close(id)
                    }
                    workspaceId = nil
                }
            }
            .alert(
                warning?.warning.message ?? "",
                isPresented: Binding(get: { warning != nil }, set: { if !$0 { warning = nil } }),
                presenting: warning
            ) { pending in
                Button("Stop and Close", role: .destructive) { Task { await close(pending.id) } }
                Button("Cancel", role: .cancel) {}
            } message: { pending in
                Text(pending.warning.detail)
            }
    }

    private func close(_ id: String) async {
        await core.close(id)
        closed()
    }
}

/// The actions the core offers for the state of a computer, or of a
/// `workspace` on it, main action first.
struct ConnectionActions: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.connectComputer) private var connect
    let connection: Connection
    let computer: String
    var workspace: String?
    var compact = false
    /// Asking before an update ends the computer's terminals and agents.
    @State private var confirmingUpdate = false
    @State private var updateFailure: String?

    var body: some View {
        if connection.updating {
            ProgressView(compact ? "Updating" : "Updating Cate on the computer")
                .controlSize(compact ? .small : .regular)
        } else {
            ForEach(Array(connection.actions.enumerated()), id: \.element) { index, action in
                button(action)
                    .buttonStyle(index == 0 && !compact ? AnyPrimitiveButtonStyle(.glassProminent) : AnyPrimitiveButtonStyle(.glass))
                    .controlSize(compact ? .small : .regular)
            }
            .confirmationDialog("Update Cate on the computer?", isPresented: $confirmingUpdate, titleVisibility: .visible) {
                Button("Update", role: .destructive) { update() }
            } message: {
                Text("Updating ends the terminals and running agents of all its workspaces, for everyone in them.")
            }
            .alert("The computer was not updated", isPresented: Binding(get: { updateFailure != nil }, set: { if !$0 { updateFailure = nil } })) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(updateFailure ?? "")
            }
        }
    }

    private func update() {
        Task {
            let result = await core.update(computer: computer)
            if !result.ok { updateFailure = result.message ?? "The computer did not answer." }
        }
    }

    @ViewBuilder private func button(_ action: Connection.Action) -> some View {
        switch action {
        case .updateRuntime: Button(compact ? "Update" : "Update Computer") { confirmingUpdate = true }
        case .retry: Button(compact ? "Retry" : "Try Again") { Task { if let workspace { await core.retry(workspace) } else { await core.retry(computer: computer) } } }
        case .pair: Button("Pair Again", action: connect)
        }
    }
}

/// A type-erased button style, to pick one per button.
struct AnyPrimitiveButtonStyle: PrimitiveButtonStyle {
    private let make: (Configuration) -> AnyView
    init<S: PrimitiveButtonStyle>(_ style: S) { make = { AnyView(style.makeBody(configuration: $0)) } }
    func makeBody(configuration: Configuration) -> some View { make(configuration) }
}

/// A connection in the core's words, marked by a neutral symbol.
struct ConnectionLabel: View {
    let connection: Connection

    var body: some View {
        Label {
            Text(connection.text).lineLimit(2)
        } icon: {
            Image(systemName: symbol)
        }
        .font(.subheadline)
        .foregroundStyle(.theme(\.textSecondary))
    }

    private var symbol: String {
        switch connection.kind {
        case .connected: "checkmark.circle"
        case .connecting: "arrow.triangle.2.circlepath"
        case .closed, .stopped: "pause.circle"
        case .offline, .incompatible, .refused: "exclamationmark.triangle"
        }
    }
}
