// The agent's status line inside the composer, based on the desktop's terminal
// status line (`AgentStatusLine.tsx`): the panels, notes and skills whose context
// flows to the agent's panel and the panels its own flows to (a menu lists
// them; a panel opens, and one with a line of its own disconnects), how that
// context goes with its prompts, and why its status does not reach Cate (a tap
// explains). Everything comes from the core. The
// desktop's "insert reference" pastes into the terminal view under the line;
// the chat has none open, so it is not offered here.

import SwiftUI

struct AgentStatusLine: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.navigate) private var navigate
    let workspaceId: String
    let panel: Panel
    let hooks: AgentHooks?
    @State private var explaining: AgentHooks?

    var body: some View {
        let connected = panel.connected
        let receivers = panel.flowsTo.compactMap(other)
        let count = connected.count + receivers.count
        HStack(spacing: 10) {
            if count > 0 {
                Menu {
                    if !connected.isEmpty {
                        Section("Context from") {
                            ForEach(connected) { source in
                                let from = source.end.kind == "panel" ? other(source.end.id) : nil
                                Menu {
                                    if let from { open(from) }
                                    if source.direct {
                                        Button(source.shared ? "Disconnect the Whole List" : "Disconnect", systemImage: "link.badge.minus", role: .destructive) {
                                            disconnect(source.end)
                                        }
                                    }
                                } label: {
                                    Label(source.title, systemImage: from.map { PanelIcon.symbol($0.icon) } ?? (source.end.kind == "skill" ? "puzzlepiece.extension" : "note.text"))
                                }
                            }
                        }
                    }
                    if !receivers.isEmpty {
                        Section("Flows to") {
                            ForEach(receivers) { receiver in
                                Menu { open(receiver) } label: {
                                    Label(receiver.title, systemImage: PanelIcon.symbol(receiver.icon))
                                }
                            }
                        }
                    }
                } label: {
                    ViewThatFits(in: .horizontal) {
                        Label("\(count) connected", systemImage: "link")
                        Label("\(count)", systemImage: "link")
                    }
                }
                .accessibilityLabel("\(count) connections")
                Menu {
                    Picker("Send Context", selection: Binding(get: { panel.contextMode }, set: setMode)) {
                        ForEach(core.contextModes, id: \.mode) { Text($0.label).tag($0.mode) }
                    }
                } label: {
                    ViewThatFits(in: .horizontal) {
                        Text("Context \(panel.contextModeLabel.lowercased())")
                        Text(panel.contextModeLabel)
                    }
                }
                .accessibilityLabel("Connected context: \(panel.contextModeLabel)")
            }
            if let hooks {
                Button { explaining = hooks } label: {
                    Image(systemName: "exclamationmark.triangle")
                }
                .accessibilityLabel(hooks.label)
            }
        }
        .labelStyle(StatusLabelStyle())
        .buttonStyle(.plain)
        .font(.caption)
        .foregroundStyle(.theme(\.textSecondary))
        .lineLimit(1)
        .alert(explaining?.label ?? "", isPresented: Binding(get: { explaining != nil }, set: { if !$0 { explaining = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(explaining?.text ?? "")
        }
    }

    private func other(_ id: String) -> Panel? {
        core.workspace(workspaceId)?.panels?.first { $0.id == id }
    }

    private func open(_ other: Panel) -> some View {
        Button("Open Panel", systemImage: "arrow.up.right") {
            navigate(PanelRoute(workspaceId: workspaceId, panelId: other.id))
        }
    }

    /// Removes the line from `source` to the agent's panel.
    private func disconnect(_ source: RelationEnd) {
        let params: [String: Any] = ["workspaceId": workspaceId, "panelId": panel.id, "source": source.params]
        Task { _ = try? await core.call("relations.disconnect", params, as: Bool.self) }
    }

    private func setMode(_ mode: String) {
        let params: [String: Any] = ["workspaceId": workspaceId, "panelId": panel.id, "mode": mode]
        Task { _ = try? await core.call("relations.setContextMode", params, as: Bool.self) }
    }
}

/// A small muted symbol before the words.
private struct StatusLabelStyle: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 4) {
            configuration.icon.foregroundStyle(.theme(\.textMuted)).imageScale(.small)
            configuration.title
        }
    }
}
