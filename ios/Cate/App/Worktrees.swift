// A workspace's parallel checkouts on this phone: a panel that runs in one
// can move to another (`WorktreePicker`, in its screen's toolbar and its
// card's menu). A canvas map marks a tile's checkout on the tile itself
// (`PanelTile`).

import SwiftUI

// MARK: Switching

extension EnvironmentValues {
    /// Moves a panel to a checkout: `(panelId, worktreeId)`. Set by
    /// `worktreeSwitching(_:)`.
    @Entry var switchWorktree: ((String, String) -> Void)?
}

extension View {
    /// Lets the pickers inside move panels of `workspaceId`; asks before a
    /// switch that stops what runs in the panel.
    func worktreeSwitching(_ workspaceId: String) -> some View {
        modifier(WorktreeSwitching(workspaceId: workspaceId))
    }
}

private struct WorktreeSwitching: ViewModifier {
    @Environment(CoreHost.self) private var core
    let workspaceId: String
    /// A switch the panel refused while busy, waiting on the person.
    @State private var busy: BusySwitch?
    @State private var failure: OpFailure?

    private struct BusySwitch {
        let panelId: String
        let worktreeId: String
        let message: String
    }

    func body(content: Content) -> some View {
        content
            .environment(\.switchWorktree) { panelId, worktreeId in send(panelId, worktreeId, discard: false) }
            .confirmationDialog(
                busy?.message ?? "",
                isPresented: Binding(get: { busy != nil }, set: { if !$0 { busy = nil } }),
                titleVisibility: .visible,
                presenting: busy
            ) { busy in
                Button("Stop and Switch", role: .destructive) { send(busy.panelId, busy.worktreeId, discard: true) }
            }
            .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    private func send(_ panelId: String, _ worktreeId: String, discard: Bool) {
        Task {
            var params: [String: Any] = ["workspaceId": workspaceId, "panelId": panelId, "worktreeId": worktreeId]
            if discard { params["discard"] = true }
            let result = await core.action("panel.setWorktree", params)
            if result.dirty == true {
                busy = BusySwitch(panelId: panelId, worktreeId: worktreeId, message: result.message ?? "The panel is busy. Switch the worktree anyway?")
            } else if !result.ok {
                failure = OpFailure(message: result.message ?? "The worktree could not be switched.")
            }
        }
    }
}

/// Picks the checkout a panel runs in, for a panel that can move and a
/// workspace with parallel checkouts; nothing otherwise. Its style is the
/// caller's (`.menu` in a card's menu, `.inline` in a toolbar menu).
struct WorktreePicker: View {
    @Environment(\.switchWorktree) private var switchWorktree
    let panel: Panel
    let worktrees: [Worktree]

    var body: some View {
        if panel.switchesWorktree, worktrees.count > 1, let switchWorktree {
            Picker(selection: Binding(
                get: { panel.worktreeId ?? "" },
                set: { id in if id != panel.worktreeId { switchWorktree(panel.id, id) } }
            )) {
                ForEach(worktrees) { worktree in
                    Text(worktree.label).tag(worktree.id)
                }
            } label: {
                Label("Worktree", systemImage: "arrow.triangle.branch")
            }
        }
    }
}

/// The detail view's toolbar button: the panel's checkout, which opens the
/// picker.
struct WorktreeMenu: View {
    let panel: Panel
    let worktrees: [Worktree]

    var body: some View {
        if panel.switchesWorktree, worktrees.count > 1 {
            let current = worktrees.first { $0.id == panel.worktreeId }
            Menu {
                WorktreePicker(panel: panel, worktrees: worktrees).pickerStyle(.inline)
            } label: {
                Label(current?.label ?? "Worktree", systemImage: "arrow.triangle.branch")
            }
            .accessibilityLabel("Worktree: \(current?.label ?? "none")")
        }
    }
}
