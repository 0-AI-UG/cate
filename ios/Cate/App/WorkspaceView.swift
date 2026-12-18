// One workspace as Cate lays it out: one of its dock's panels on screen at a
// time, picked in the row of chips under the title; a canvas panel shows its
// map (PlaceViews). The last few panels shown stay open behind it, so
// switching back is instant, and the dock's sessions are opened ahead
// (`panel.warm`). `+` adds a panel to the dock, or on a canvas at a spot
// picked on its map. On a canvas the bottom bar starts a new agent there.
// The title menu adds a surface picker to the dock, opens the selected
// panel's agent chat, starts an agent or closes the panel. Workspace settings show who
// else is here, the computer it runs on, and closing or stopping it.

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
    /// A canvas waiting for its close to be confirmed: it takes its panels.
    @State private var closingCanvas: Panel?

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
                                if panel.type == "canvas", panel.canvas?.nodes.isEmpty == false {
                                    closingCanvas = panel
                                } else {
                                    Task { await core.removePanel(workspaceId, panelId: panel.id) }
                                }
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
        .confirmationDialog("Close \(closingCanvas?.title ?? "")?", isPresented: Binding(get: { closingCanvas != nil }, set: { if !$0 { closingCanvas = nil } }), titleVisibility: .visible, presenting: closingCanvas) { canvas in
            Button("Close Canvas and Its Panels", role: .destructive) {
                Task { await core.removePanel(workspaceId, panelId: canvas.id) }
            }
        } message: { canvas in
            Text("The \(canvas.canvas?.nodes.count ?? 0) panels on it close too.")
        }
        .task { await core.open(workspaceId) }
        // Each warm holds the sessions a while; renewed while the workspace is open.
        .task(id: connected ? docked.map(\.id) : []) {
            while connected, !Task.isCancelled {
                await core.call("panel.warm", ["workspaceId": workspaceId, "panelIds": docked.map(\.id)])
                try? await Task.sleep(for: .seconds(25))
            }
        }
    }

    /// Under the title: the connection's words until the workspace's
    /// panels arrive, then the machine it runs on and its dock's panels.
    private func subtitle(_ workspace: Workspace, panels: Int) -> String {
        guard workspace.panels != nil else { return workspace.connection.text }
        let count = panels == 1 ? "1 panel" : "\(panels) panels"
        return workspace.machineName.isEmpty ? count : "\(workspace.machineName) · \(count)"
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
                    Button("Connect") { Task { await core.open(workspace.id) } }.buttonStyle(.glassProminent)
                } else {
                    ConnectionActions(workspace: workspace)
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
            ConnectionActions(workspace: workspace, compact: true)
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

/// A workspace's settings: its connection, who else is here, the computer it
/// runs on, and closing or stopping it. This device's own are on the home screen
/// (`DeviceSettingsView`).
struct SettingsView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    let workspaceId: String
    @State private var closing: String?
    @State private var stopWarning: WorkspaceWarning?

    var body: some View {
        let workspace = core.workspace(workspaceId)
        List {
            Group {
                if let workspace {
                    Section {
                        ConnectionLabel(connection: workspace.connection)
                        if workspace.connection.kind == .closed {
                            Button("Connect") { Task { await core.open(workspaceId) } }
                        } else {
                            ConnectionActions(workspace: workspace, compact: true)
                        }
                    }
                    if !workspace.others.isEmpty {
                        Section {
                            PresenceRow(others: workspace.others)
                        }
                    }
                    if let whenClosed = workspace.whenClosed {
                        AvailabilitySection(workspaceId: workspace.id, whenClosed: whenClosed)
                    }
                    if workspace.power != nil || workspace.push != nil {
                        ComputerSection(workspace: workspace)
                    }
                    Section {
                        Button("Close Workspace", systemImage: "xmark.circle") { closing = workspaceId }
                        if workspace.connection.kind == .connected {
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
        .closeDialog($closing)
        .alert(
            stopWarning?.message ?? "",
            isPresented: Binding(get: { stopWarning != nil }, set: { if !$0 { stopWarning = nil } }),
            presenting: stopWarning
        ) { _ in
            Button("Stop", role: .destructive) { Task { await core.stop(workspaceId) } }
            Button("Cancel", role: .cancel) {}
        } message: { warning in
            Text(warning.detail)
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

/// What happens to the workspace once it is closed, as the
/// desktop's Availability page offers it: finish what's running, always stay
/// available or stop it (the default), worded for the machine (one that sleeps, or a
/// server). This phone reaches it only while it runs.
private struct AvailabilitySection: View {
    @Environment(CoreHost.self) private var core
    let workspaceId: String
    let whenClosed: WhenClosed
    @State private var failure: OpFailure?

    private var machine: String { whenClosed.machine ?? "the computer" }
    private var server: Bool { !whenClosed.machineSleeps }

    private var choices: [(value: String, label: String)] {
        let always = (value: "always", label: server ? "Always stay available (recommended)" : "Always stay available")
        // A server is meant to stay available: that comes first.
        var list = server ? [always] : []
        list.append((value: "stop", label: "Stop it"))
        list.append((value: "finish", label: "Finish what's running, then stop"))
        if !server { list.append(always) }
        if whenClosed.choice == "custom" { list.append((value: "custom", label: "Custom")) }
        return list
    }

    private var description: String {
        let work = whenClosed.commands ? "Agents and commands" : "Agents"
        switch whenClosed.choice {
        case "finish":
            return server
                ? "\(work) keep going until they are done, then it stops. Opening it over SSH starts it again."
                : "\(work) keep going until they are done. \(machine) stays awake until then, then sleeps as usual."
        case "always":
            return server
                ? "Keeps running so you can connect from any device at any time."
                : "Keeps running and keeps \(machine) awake, so this phone can connect at any time. Uses more battery."
        case "stop":
            return "Stops once no device uses it: closing it in Cate stops it."
        default:
            return "Set by hand in the workspace's settings.json. Picking another option replaces it."
        }
    }

    var body: some View {
        Section {
            Picker("After closing", selection: Binding(
                get: { whenClosed.choice },
                set: { choice in if choice != "custom" { set(choice, commands: true) } }
            )) {
                ForEach(choices, id: \.value) { Text($0.label).tag($0.value) }
            }
            if whenClosed.choice == "finish" {
                Toggle("Include terminal commands", isOn: Binding(
                    get: { whenClosed.commands },
                    set: { set("finish", commands: $0) }
                ))
            }
        } header: {
            Text("Availability")
        } footer: {
            if whenClosed.choice == "always" {
                Text(description)
            } else {
                Text("\(description) This phone cannot connect once the workspace stops\(server ? "" : " or \(machine) sleeps").")
            }
        }
        .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    private func set(_ choice: String, commands: Bool) {
        Task {
            let result = await core.action("runtime.setWhenClosed", ["workspaceId": workspaceId, "choice": choice, "commands": commands])
            if !result.ok { failure = OpFailure(message: result.message ?? "Could not change the setting.") }
        }
    }
}

/// The runtime's machine: keep it awake while you are away, and whether this
/// phone gets alerts from the workspace when the app is closed.
private struct ComputerSection: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    let workspace: Workspace
    @State private var failure: OpFailure?

    private static let durations: [(label: String, minutes: Int?)] = [
        ("30 minutes", 30), ("1 hour", 60), ("5 hours", 300), ("Until turned off", nil),
    ]

    var body: some View {
        Section {
            if let power = workspace.power {
                Menu {
                    ForEach(Self.durations, id: \.label) { duration in
                        Button(duration.label) { setPower(duration.minutes.map { $0 as Any } ?? NSNull()) }
                    }
                    if power.requested {
                        Button("Turn Off", role: .destructive) { setPower(false) }
                    }
                } label: {
                    LabeledContent {
                        powerLabel(power)
                    } label: {
                        Label("Keep awake", systemImage: power.holding ? "cup.and.saucer.fill" : "cup.and.saucer")
                    }
                }
                .foregroundStyle(palette.textPrimary)
            }
            if let push = workspace.push {
                LabeledContent {
                    Text(push.blocked == nil && push.registered ? "On" : push.blocked == "cateConnectOff" ? "Off" : "Unavailable")
                } label: {
                    Label("Alerts while away", systemImage: "bell.badge")
                }
                if push.blocked == "cateConnectOff" {
                    Button("Turn On Cate Connect") {
                        Task {
                            let result = await core.action("push.useCateConnect", ["workspaceId": workspace.id])
                            if !result.ok { failure = OpFailure(message: result.message ?? "Could not turn on Cate Connect.") }
                        }
                    }
                }
            }
        } header: {
            Text("This computer")
        } footer: {
            if workspace.push?.blocked == "cateConnectOff" {
                Text("Alerts reach this phone through Cate Connect when the app is closed. The workspace's network access is on the same network only.")
            } else if workspace.push?.blocked == "serviceUnavailable" {
                Text("Cate Connect is not sending alerts right now. Agents still show here while the app is open.")
            } else if workspace.power?.busy == true {
                Text("Kept awake by what happens when you close Cate.")
            }
        }
        .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    @ViewBuilder
    private func powerLabel(_ power: PowerState) -> some View {
        if power.requested, let endsAt = power.endsAt {
            Text("until \(Date(timeIntervalSince1970: endsAt / 1_000), style: .time)")
        } else if power.requested {
            Text("On")
        } else if power.busy {
            Text("Automatic")
        } else {
            Text("Off")
        }
    }

    private func setPower(_ duration: Any) {
        Task {
            let result = await core.action("power.set", ["workspaceId": workspace.id, "duration": duration])
            if !result.ok { failure = OpFailure(message: result.message ?? "Could not keep the computer awake.") }
        }
    }
}

extension View {
    /// Closes the workspace `workspaceId` names, asking first, in the core's
    /// words, when that stops running work (as every client closes one).
    func closeDialog(_ workspaceId: Binding<String?>) -> some View {
        modifier(CloseDialog(workspaceId: workspaceId))
    }
}

private struct CloseDialog: ViewModifier {
    @Environment(CoreHost.self) private var core
    @Binding var workspaceId: String?
    @State private var warning: (id: String, warning: WorkspaceWarning)?

    func body(content: Content) -> some View {
        content
            .onChange(of: workspaceId) { _, id in
                guard let id else { return }
                Task {
                    if let found = await core.closeWarning(id) {
                        warning = (id, found)
                    } else {
                        await core.close(id)
                    }
                    workspaceId = nil
                }
            }
            .alert(
                warning?.warning.message ?? "",
                isPresented: Binding(get: { warning != nil }, set: { if !$0 { warning = nil } }),
                presenting: warning
            ) { pending in
                Button("Stop and Close", role: .destructive) { Task { await core.close(pending.id) } }
                Button("Cancel", role: .cancel) {}
            } message: { pending in
                Text(pending.warning.detail)
            }
    }
}

/// The actions the core offers for a connection state, main action first.
struct ConnectionActions: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.joinWorkspace) private var join
    let workspace: Workspace
    var compact = false
    /// Asking before an update ends the workspace's terminals and agents.
    @State private var confirmingUpdate = false
    @State private var updateFailure: String?

    var body: some View {
        if workspace.connection.updating {
            ProgressView(compact ? "Updating" : "Updating the runtime")
                .controlSize(compact ? .small : .regular)
        } else {
            ForEach(Array(workspace.connection.actions.enumerated()), id: \.element) { index, action in
                button(action)
                    .buttonStyle(index == 0 && !compact ? AnyPrimitiveButtonStyle(.glassProminent) : AnyPrimitiveButtonStyle(.glass))
                    .controlSize(compact ? .small : .regular)
            }
            .confirmationDialog("Update the runtime?", isPresented: $confirmingUpdate, titleVisibility: .visible) {
                Button("Update Runtime", role: .destructive) { updateRuntime() }
            } message: {
                Text("Updating ends the workspace's terminals and running agents for everyone connected to it.")
            }
            .alert("The runtime was not updated", isPresented: Binding(get: { updateFailure != nil }, set: { if !$0 { updateFailure = nil } })) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(updateFailure ?? "")
            }
        }
    }

    private func updateRuntime() {
        Task {
            let result = await core.updateRuntime(workspace.id)
            if !result.ok { updateFailure = result.message ?? "The runtime did not answer." }
        }
    }

    @ViewBuilder private func button(_ action: Connection.Action) -> some View {
        switch action {
        case .updateRuntime: Button(compact ? "Update" : "Update Runtime") { confirmingUpdate = true }
        case .retry: Button(compact ? "Retry" : "Try Again") { Task { await core.retry(workspace.id) } }
        case .pair: Button("Pair Again", action: join)
        case .forget: Button("Forget", role: .destructive) { Task { await core.forget(workspace.id) } }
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
