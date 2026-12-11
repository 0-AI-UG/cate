// The agent's status line inside the composer, based on the desktop's terminal
// status line (`AgentStatusLine.tsx`): the panels connected to the agent's
// panel and those they lead to (a menu lists them; each opens, and one the
// panel connects to directly disconnects) and how their context
// goes with its prompts and why its status does not reach Cate (a tap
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
        let connected = connectedPanels
        HStack(spacing: 10) {
            if !connected.isEmpty {
                Menu {
                    ForEach(connected) { other in
                        Menu {
                            Button("Open Panel", systemImage: "arrow.up.right") {
                                navigate(PanelRoute(workspaceId: workspaceId, panelId: other.id))
                            }
                            if panel.connectsTo.contains(other.id) {
                                Divider()
                                Button("Disconnect", systemImage: "link.badge.minus", role: .destructive) {
                                    disconnect(other)
                                }
                            }
                        } label: {
                            Label(other.title, systemImage: PanelIcon.symbol(other.icon))
                        }
                    }
                } label: {
                    ViewThatFits(in: .horizontal) {
                        Label("\(connected.count) connected", systemImage: "link")
                        Label("\(connected.count)", systemImage: "link")
                    }
                }
                .accessibilityLabel("\(connected.count) connected panels")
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

    /// The panels of the relation graph, in walk order.
    private var connectedPanels: [Panel] {
        let panels = core.workspace(workspaceId)?.panels ?? []
        return panel.connected.compactMap { id in panels.first { $0.id == id } }
    }

    /// Removes every relation between the agent's panel and `other`.
    private func disconnect(_ other: Panel) {
        let params: [String: Any] = ["workspaceId": workspaceId, "panelId": panel.id, "otherId": other.id]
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
