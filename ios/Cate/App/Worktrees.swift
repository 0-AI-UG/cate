// A workspace's parallel checkouts on this phone: a panel that runs in one
// can move to another (`WorktreePicker`, in its screen's toolbar and its
// card's menu). A canvas map marks a tile's checkout on the tile itself
// (`PanelTile`). Areas and notes are colored with the same palette keys
// (`PaletteColorPicker`).

import SwiftUI
import UIKit

// MARK: Switching

extension EnvironmentValues {
    /// Moves a panel to a checkout: `(panelId, worktreeId)`. Set by
    /// `worktreeSwitching(_:)`.
    @Entry var switchWorktree: ((String, String) -> Void)?
}

extension View {
    /// Lets the pickers inside move panels of `workspaceId`. The core asks
    /// before a switch that stops what runs in the panel.
    func worktreeSwitching(_ workspaceId: String) -> some View {
        modifier(WorktreeSwitching(workspaceId: workspaceId))
    }
}

private struct WorktreeSwitching: ViewModifier {
    @Environment(CoreHost.self) private var core
    let workspaceId: String
    @State private var failure: OpFailure?

    func body(content: Content) -> some View {
        content
            .environment(\.switchWorktree) { panelId, worktreeId in send(panelId, worktreeId) }
            .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    private func send(_ panelId: String, _ worktreeId: String) {
        Task {
            let params: [String: Any] = ["workspaceId": workspaceId, "panelId": panelId, "worktreeId": worktreeId]
            let result = await core.action("panel.setWorktree", params)
            if !result.ok {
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

// MARK: Colors

/// The palette keys a worktree, an area or a note is colored with
/// (`WORKTREE_COLORS`), each a color of the theme's terminal palette.
enum PaletteKeys {
    static let worktree = [
        "green", "cyan", "magenta", "yellow",
        "brightGreen", "brightCyan", "brightMagenta", "brightYellow",
        "blue", "brightBlue",
        "red", "brightRed",
    ]
    /// `TERMINAL_ANSI_KEYS`, the order of `Palette.ansi`.
    static let ansi = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
        "brightBlack", "brightRed", "brightGreen", "brightYellow",
        "brightBlue", "brightMagenta", "brightCyan", "brightWhite",
    ]

    /// The recolor choices (`worktreePalette`): each key with its color,
    /// dropping keys the theme renders the same as an earlier one.
    static func choices(_ palette: Palette) -> [(key: String, color: Color)] {
        var out: [(key: String, color: Color)] = []
        for key in worktree {
            guard let index = ansi.firstIndex(of: key), index < palette.ansi.count else { continue }
            let color = palette.ansi[index]
            if !out.contains(where: { $0.color == color }) { out.append((key, color)) }
        }
        return out
    }

    /// `brightGreen` as `Bright Green`.
    static func name(_ key: String) -> String {
        key.reduce(into: "") { name, character in
            if character.isUppercase { name.append(" ") }
            name.append(character)
        }.capitalized
    }
}

/// Picks the palette key of an area or a note, or Default (nil). In a menu.
struct PaletteColorPicker: View {
    @Environment(\.palette) private var palette
    let selection: String?
    let pick: (String?) -> Void

    var body: some View {
        Picker(selection: Binding(get: { selection ?? "" }, set: { key in if key != (selection ?? "") { pick(key.isEmpty ? nil : key) } })) {
            Text("Default").tag("")
            ForEach(PaletteKeys.choices(palette), id: \.key) { choice in
                Label {
                    Text(PaletteKeys.name(choice.key))
                } icon: {
                    // A menu draws its images as templates unless they are
                    // their own colors.
                    if let swatch = UIImage(systemName: "circle.fill")?.withTintColor(UIColor(choice.color), renderingMode: .alwaysOriginal) {
                        Image(uiImage: swatch)
                    }
                }
                .tag(choice.key)
            }
        } label: {
            Label("Color", systemImage: "paintpalette")
        }
        .pickerStyle(.menu)
    }
}
