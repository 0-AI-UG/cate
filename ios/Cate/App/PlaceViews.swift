// A canvas as a map of its panels where they sit, with their connections
// drawn between them. UIKit pans and pinches the map natively (`MapScroll`),
// and only an edge swipe goes back from it; the SwiftUI map is laid out
// again at the new scale when a pinch ends, so it stays sharp. Each panel is
// a tile, a place on the map rather than the panel: its kind as a badge (an
// agent's logo while one stands in for it), its title (shimmering while its
// agent works) and where it is, all drawn at the map's scale so a tile is the
// same at every zoom. A tile in a checkout while the workspace has parallel
// worktrees shows its name, outlined in its color. Tap a tile to zoom into the
// panel, long-press it to lift and move it, drag its `+` handle onto another to connect them; its `…`
// moves it to another worktree, sets when it sends context, or closes it.
// Connections are neutral dashed lines with a handle at their middle that
// removes them. A new panel, note, area or agent is placed on the map itself:
// it zooms out to the spots the core plans as on every client, and a tap on
// one puts it there, or anywhere when asked; a full area grows for its spot,
// and the area suggested around it can be taken. Areas are raised floors behind the tiles, with a header above that
// counts their agents; long-press the header or the floor to move the area
// with what it holds. Notes and skills are small cards between the areas and the tiles: a tap edits
// one, a long press moves it. Their `…` menus do the rest.

import SwiftUI
import UIKit

// MARK: Card actions

/// What a card asks of the screen it is on.
struct CardActions {
    let zoom: Namespace.ID
    let open: (Panel) -> Void
    /// Sets when a panel's prompts take its connections' context.
    let contextMode: (String, String) -> Void
    let close: (String) -> Void
}

/// Hosts a map: opens what its cards ask for (a panel zooms out of its card).
struct PlaceHost<Content: View>: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.navigate) private var navigate
    let workspaceId: String
    @ViewBuilder let content: (CardActions) -> Content
    @Namespace private var zoom

    var body: some View {
        let actions = CardActions(
            zoom: zoom,
            open: { panel in
                navigate(CanvasPanelRoute(panel: PanelRoute(workspaceId: workspaceId, panelId: panel.id), zoom: zoom))
            },
            contextMode: { panelId, mode in
                Task { _ = try? await core.call("relations.setContextMode", ["workspaceId": workspaceId, "panelId": panelId, "mode": mode], as: Bool.self) }
            },
            close: { panelId in Task { await core.removePanel(workspaceId, panelId: panelId) } }
        )
        content(actions)
            .worktreeSwitching(workspaceId)
    }
}

struct CanvasPanelRoute: Hashable {
    let panel: PanelRoute
    let zoom: Namespace.ID
}

// MARK: Tiles

/// A tile's sizes in canvas units. Drawn at the map's scale, a tile is the
/// same drawing at every zoom, only smaller or larger.
enum TileMetrics {
    static let badge: CGFloat = 132
    static let glyph: CGFloat = 60
    static let title: CGFloat = 38
    static let text: CGFloat = 28
    static let spacing: CGFloat = 14
    /// The room the badge and words take, which a smaller tile shrinks to.
    static let composition = CGSize(width: 420, height: 320)
    static let padding: CGFloat = 18
    static let menu: CGFloat = 76
    static let handle: CGFloat = 76
    /// Concentric with the round menu and handle, inset `padding / 2` in
    /// their corners.
    static let corner: CGFloat = menu / 2 + padding / 2
    /// A connection's dash and gap, as the desktop's.
    static let dash: [CGFloat] = [8, 6]
    /// An area's header strip, above its frame by `headerGap`.
    static let header: CGFloat = 64
    static let headerGap: CGFloat = 8
    /// A note's `…` button.
    static let noteMenu: CGFloat = 56
    /// A skill's `…` button and, left of it, its handle; its card is low.
    static let skillMenu: CGFloat = 36
}

/// The round `…` a tile, a note, a skill or an area header opens its menu with; the
/// caller sizes it.
private struct MenuDots: View {
    @Environment(\.palette) private var palette
    /// The dots' point size.
    let glyph: CGFloat

    var body: some View {
        Image(systemName: "ellipsis")
            .font(.system(size: glyph, weight: .bold))
            .foregroundStyle(palette.textSecondary)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(palette.raised, in: .circle)
            .contentShape(.rect)
    }
}

/// A panel on the map as a tile, a place on the map rather than the panel
/// itself: its kind as a badge (an agent's logo while one stands in for it),
/// its title, shimmering while its agent works, and where it is (its
/// worktree, a folder, a host, an agent's changed lines). Every size is the
/// map's scale times `TileMetrics`.
struct PanelTile<Menu: View>: View {
    @Environment(\.palette) private var palette
    let panel: Panel
    let agent: Agent?
    /// The checkout it runs in, while the workspace has parallel
    /// worktrees: its name and outline.
    let worktree: Worktree?
    /// The tabs of its canvas node; 1 for a panel alone.
    let tabs: Int
    let size: CGSize
    /// Map points per canvas unit.
    let scale: CGFloat
    @ViewBuilder let menu: () -> Menu

    var body: some View {
        // The badge and words shrink, never jump, in a tile smaller than
        // their room; the frame, menu and handle keep the map's scale.
        let s = scale * min(1, size.width / scale / TileMetrics.composition.width, size.height / scale / TileMetrics.composition.height)
        let shape = RoundedRectangle(cornerRadius: TileMetrics.corner * scale)
        let color = worktree?.tint
        VStack(spacing: TileMetrics.spacing * s) {
            PanelGlyph(icon: panel.icon, logo: agent?.logo)
                .foregroundStyle(palette.textPrimary)
                .frame(width: TileMetrics.glyph * 1.2 * s, height: TileMetrics.glyph * 1.2 * s)
                .frame(width: TileMetrics.badge * s, height: TileMetrics.badge * s)
                .background(palette.raised, in: .rect(cornerRadius: TileMetrics.badge * 0.28 * s))
                .overlay(alignment: .topTrailing) {
                    if tabs > 1 {
                        Text("\(tabs)")
                            .font(.system(size: TileMetrics.text * s, weight: .bold))
                            .foregroundStyle(palette.textPrimary)
                            .padding(.horizontal, 7 * s)
                            .frame(minWidth: 30 * s, minHeight: 30 * s)
                            .background(palette.elevated, in: .capsule)
                            .offset(x: 8 * s, y: -4 * s)
                    }
                }
            Text(agent?.title ?? panel.title)
                .font(.system(size: TileMetrics.title * s, weight: .semibold))
                .foregroundStyle(palette.textPrimary)
                .multilineTextAlignment(.center)
                .lineLimit(2)
                .shimmering(agent?.working == true)
                .accessibilityValue(agent?.working == true ? "Agent running" : "")
            if let place = place {
                Text(place)
                    .font(.system(size: TileMetrics.text * s))
                    .foregroundStyle(palette.textMuted)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .padding(TileMetrics.padding * s)
        .frame(width: size.width, height: size.height)
        .background(palette.surface, in: shape)
        .overlay {
            if let color {
                shape.strokeBorder(color.opacity(0.28), lineWidth: 1.5)
            } else {
                shape.strokeBorder(palette.border, lineWidth: 0.5)
            }
        }
        .overlay(alignment: .topTrailing) {
            menu()
                .frame(width: TileMetrics.menu * scale, height: TileMetrics.menu * scale)
                .padding(TileMetrics.padding * scale / 2)
        }
    }

    /// Where the panel is, in a few words: its worktree, then its folder or
    /// host, then an agent's changed lines.
    private var place: String? {
        var parts = [worktree?.label, folder].compactMap { $0 }
        if let lines = agent?.changedLines, lines.additions + lines.deletions > 0 {
            parts.append("+\(lines.additions) −\(lines.deletions)")
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// A terminal's folder, an editor file's folder, a browser's host, a
    /// canvas's panels.
    private var folder: String? {
        if let canvas = panel.canvas {
            let count = canvas.nodes.reduce(0) { $0 + $1.panels.count }
            return count == 1 ? "1 panel" : "\(count) panels"
        }
        guard let detail = panel.detail else { return nil }
        if let url = URL(string: detail), let host = url.host() { return host }
        var parts = detail.split(separator: "/").map(String.init)
        if panel.type == "editor" { parts = parts.dropLast() }
        guard let last = parts.last else { return nil }
        let home = parts.count == 2 && (parts[0] == "Users" || parts[0] == "home")
        return home ? "~" : last
    }
}

/// A tile on the map. The map's own gestures tap it open, lift it on a long
/// press and drag out its connections (`MapScroll`), so it takes no touches
/// itself but its menu; a lifted tile follows the finger without laying the
/// map out again.
private struct MapCard: View {
    @Environment(CoreHost.self) private var core
    let node: CanvasModel.Node
    let layout: MapLayout
    let touch: MapTouch
    let panel: Panel
    /// The other tabs of its node.
    let others: [Panel]
    let agent: Agent?
    let actions: CardActions
    let linkable: Bool
    let worktrees: [Worktree]

    var body: some View {
        let frame = layout.frame(node)
        let s = layout.scale
        let lifted = touch.moving == node.id
        // SwiftUI draws no text, symbol or glass below a few points: a small
        // tile is drawn at `draw` and shrunk whole, so it keeps its
        // proportions all the way down.
        let draw = max(s, 0.5)
        let shrink = s / draw
        let worktree = worktrees.first { $0.id == panel.worktreeId }
        PanelTile(panel: panel, agent: agent, worktree: worktree, tabs: others.count + 1, size: CGSize(width: frame.width / shrink, height: frame.height / shrink), scale: draw) { menu(draw) }
            .overlay(alignment: .bottomTrailing) {
                if linkable { ConnectHandle(size: TileMetrics.handle * draw).padding(TileMetrics.padding * draw / 2) }
            }
            .scaleEffect(shrink, anchor: .topLeading)
            .frame(width: frame.width, height: frame.height, alignment: .topLeading)
            .accessibilityElement(children: .contain)
            .accessibilityLabel(panel.title)
            .accessibilityValue(panel.typeLabel)
            .accessibilityAction { actions.open(panel) }
            .matchedTransitionSource(id: panel.id, in: actions.zoom)
            .overlay {
                if touch.hovered == .panel(panel.id) {
                    RoundedRectangle(cornerRadius: TileMetrics.corner * s).strokeBorder(.tint, lineWidth: max(1.5, 4 * s))
                }
            }
            .scaleEffect(lifted ? 1.04 : 1)
            .shadow(color: .black.opacity(lifted ? 0.22 : 0), radius: lifted ? 18 : 0, y: lifted ? 8 : 0)
            .animation(.snappy(duration: 0.2), value: lifted)
            .frame(width: frame.width, height: frame.height)
            .offset(touch.offset(of: node.id))
            .position(x: frame.midX, y: frame.midY)
            .zIndex(lifted ? 1 : 0)
    }

    private func menu(_ scale: CGFloat) -> some View {
        Menu {
            ForEach(others) { other in
                Button(other.title, systemImage: PanelIcon.symbol(other.icon)) { actions.open(other) }
            }
            WorktreePicker(panel: panel, worktrees: worktrees).pickerStyle(.menu)
            if panel.execution {
                Picker(selection: Binding(get: { panel.contextMode }, set: { mode in actions.contextMode(panel.id, mode) })) {
                    ForEach(core.contextModes, id: \.mode) { Text($0.label).tag($0.mode) }
                } label: {
                    Label("Send Context", systemImage: "paperplane")
                }
                .pickerStyle(.menu)
            }
            Button("Close", systemImage: "xmark", role: .destructive) { actions.close(panel.id) }
        } label: {
            MenuDots(glyph: TileMetrics.menu * 0.4 * scale)
        }
        .accessibilityLabel("\(panel.title) Actions")
    }
}

/// The handle in a tile's corner a connection is dragged out of, at the
/// map's scale; the map's gesture drags it (`MapScroll`).
private struct ConnectHandle: View {
    let size: CGFloat

    var body: some View {
        Image(systemName: "plus")
            .font(.system(size: size * 0.42, weight: .bold))
            .foregroundStyle(.tint)
            .frame(width: size, height: size)
            .glassEffect(.regular, in: .circle)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

/// An area's two ports, where context flows in (left) and out (right); the
/// map's gesture drags a connection out of them (`MapScroll`).
private struct AreaPorts: View {
    @Environment(\.palette) private var palette
    let area: CanvasModel.Area
    let layout: MapLayout
    let touch: MapTouch

    var body: some View {
        let area = touch.shown(area)
        ForEach(MapLayout.ports, id: \.self) { port in
            let end = RelationEnd.area(area.id, port: port)
            let at = layout.port(area, port)
            Circle()
                .fill(touch.hovered == end ? palette.accent : palette.raised)
                .strokeBorder(touch.hovered == end ? palette.accent : palette.borderStrong, lineWidth: 1.5)
                .frame(width: 16, height: 16)
                .offset(touch.offset(of: area.id))
                .position(at)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }
}

// MARK: Areas, notes and skills

extension CanvasModel.Area {
    /// `color` as a color; nil for the plain floor.
    var tint: Color? { color.flatMap(Color.init(hex:)) }
}

/// The marks on an area's lower corners that a finger drags to size it.
private struct AreaGrips: Shape {
    let corners: [CanvasModel.AreaCorner]
    let radius: CGFloat

    func path(in rect: CGRect) -> Path {
        var path = Path()
        // At least long enough to see on a small map.
        let arm = max(radius, 12)
        for corner in corners {
            let x = corner == .left ? rect.minX : rect.maxX
            let inward: CGFloat = corner == .left ? 1 : -1
            path.move(to: CGPoint(x: x, y: rect.maxY - arm))
            path.addArc(tangent1End: CGPoint(x: x, y: rect.maxY), tangent2End: CGPoint(x: x + inward * arm, y: rect.maxY), radius: radius)
            path.addLine(to: CGPoint(x: x + inward * arm, y: rect.maxY))
        }
        return path
    }
}

/// An area on the map: a raised floor behind the tiles, lightly tinted with
/// its color, and above it a header with its title, its worktree and how many of its
/// agents work or wait. The map's long press on the header or the floor moves
/// it (`MapScroll`); the header takes no touches itself but its menu.
private struct MapArea<Actions: View>: View {
    @Environment(\.palette) private var palette
    let area: CanvasModel.Area
    let layout: MapLayout
    let touch: MapTouch
    let worktree: Worktree?
    let working: Int
    let waiting: Int
    @ViewBuilder let menu: () -> Actions

    var body: some View {
        let s = layout.scale
        let area = touch.shown(area)
        let frame = layout.frame(canvas: area.rect.rect)
        let header = layout.header(area)
        let offset = touch.offset(of: area.id)
        // As a tile: drawn at `draw` and shrunk whole when small.
        let draw = max(s, 0.5)
        let shrink = s / draw
        RoundedRectangle(cornerRadius: TileMetrics.corner * s)
            .fill(area.tint?.opacity(0.2) ?? .white.opacity(palette.colorScheme == .light ? 0.14 : 0.025))
            .strokeBorder(area.tint?.opacity(0.6) ?? palette.border, lineWidth: 1)
            .overlay {
                AreaGrips(corners: layout.corners(area), radius: TileMetrics.corner * s)
                    .stroke(touch.sizing?.id == area.id ? palette.accent : area.tint ?? palette.textMuted, style: StrokeStyle(lineWidth: 3, lineCap: .round))
            }
            .frame(width: frame.width, height: frame.height)
            .offset(offset)
            .position(x: frame.midX, y: frame.midY)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        HStack(spacing: TileMetrics.spacing * draw) {
            Text(area.title)
                .font(.system(size: TileMetrics.title * draw, weight: .semibold))
                .foregroundStyle(palette.textPrimary)
                .lineLimit(1)
            if worktree != nil {
                Image(systemName: "arrow.triangle.branch")
                    .font(.system(size: TileMetrics.text * draw))
                    .foregroundStyle(area.tint ?? palette.textMuted)
            }
            if let summary {
                Text(summary)
                    .font(.system(size: TileMetrics.text * draw))
                    .foregroundStyle(palette.textMuted)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            Menu(content: menu) {
                MenuDots(glyph: TileMetrics.noteMenu * 0.4 * draw)
            }
            .frame(width: TileMetrics.noteMenu * draw, height: TileMetrics.noteMenu * draw)
            .accessibilityLabel("\(area.title) Actions")
        }
        .frame(width: header.width / shrink, height: header.height / shrink)
        .scaleEffect(shrink, anchor: .topLeading)
        .frame(width: header.width, height: header.height, alignment: .topLeading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(area.title)
        .accessibilityValue(summary ?? "")
        .offset(offset)
        .position(x: header.midX, y: header.midY)
    }

    /// Its worktree, then its agents working and waiting.
    private var summary: String? {
        let parts = [
            worktree?.label,
            working > 0 ? "\(working) working" : nil,
            waiting > 0 ? "\(waiting) waiting" : nil,
        ].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// A note on the map, under the tiles: its author, its text cut to the card
/// and its menu. The map's tap edits it and its long press
/// moves it (`MapScroll`).
private struct MapNote<Actions: View>: View {
    @Environment(\.palette) private var palette
    let note: CanvasModel.Note
    let layout: MapLayout
    let touch: MapTouch
    let linkable: Bool
    let edit: () -> Void
    @ViewBuilder let menu: () -> Actions

    var body: some View {
        let s = layout.scale
        let frame = layout.frame(canvas: note.rect.rect)
        let draw = max(s, 0.5)
        let shrink = s / draw
        let lifted = touch.moving == note.id
        let shape = RoundedRectangle(cornerRadius: TileMetrics.corner / 2 * draw)
        VStack(alignment: .leading, spacing: TileMetrics.spacing / 2 * draw) {
            HStack(alignment: .top) {
                Text(note.author ?? "")
                    .font(.system(size: TileMetrics.text * 0.8 * draw, weight: .medium))
                    .foregroundStyle(palette.textMuted)
                    .lineLimit(1)
                Spacer(minLength: 0)
                Menu(content: menu) {
                    MenuDots(glyph: TileMetrics.noteMenu * 0.4 * draw)
                }
                .frame(width: TileMetrics.noteMenu * draw, height: TileMetrics.noteMenu * draw)
                .accessibilityLabel("Note Actions")
            }
            Text(note.text.isEmpty ? "Empty note" : note.text)
                .font(.system(size: TileMetrics.text * draw))
                .foregroundStyle(note.text.isEmpty ? palette.textMuted : palette.textPrimary)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .padding(TileMetrics.padding / 2 * draw)
        .frame(width: frame.width / shrink, height: frame.height / shrink)
        .background(palette.surface, in: shape)
        .overlay { shape.strokeBorder(touch.hovered == .note(note.id) ? palette.accent : palette.border, lineWidth: touch.hovered == .note(note.id) ? 2 : 1) }
        .overlay(alignment: .bottomTrailing) {
            if linkable { ConnectHandle(size: TileMetrics.noteMenu * draw).padding(TileMetrics.padding * draw / 2) }
        }
        .scaleEffect(shrink, anchor: .topLeading)
        .frame(width: frame.width, height: frame.height, alignment: .topLeading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Note")
        .accessibilityValue(note.text)
        .accessibilityAction(named: "Edit", edit)
        .scaleEffect(lifted ? 1.04 : 1)
        .shadow(color: .black.opacity(lifted ? 0.22 : 0.1), radius: lifted ? 18 : 2, y: lifted ? 8 : 1)
        .animation(.snappy(duration: 0.2), value: lifted)
        .offset(touch.offset(of: note.id))
        .position(x: frame.midX, y: frame.midY)
    }
}

/// A skill on the map, or a list of them, under the tiles: the names and one
/// menu.
/// The map's long press moves it (`MapScroll`).
private struct MapSkill<Actions: View>: View {
    @Environment(\.palette) private var palette
    let skill: CanvasModel.Skill
    let layout: MapLayout
    let touch: MapTouch
    let linkable: Bool
    @ViewBuilder let menu: () -> Actions

    var body: some View {
        let s = layout.scale
        let frame = layout.frame(canvas: skill.rect.rect)
        let draw = max(s, 0.5)
        let shrink = s / draw
        let lifted = touch.moving == skill.id
        let shape = RoundedRectangle(cornerRadius: TileMetrics.corner / 2 * draw)
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: TileMetrics.spacing * draw) {
                ForEach(skill.names, id: \.self) { Label($0, systemImage: "puzzlepiece.extension").lineLimit(1) }
            }
                .font(.system(size: TileMetrics.text * draw))
                .foregroundStyle(palette.textPrimary)
                .padding(.leading, TileMetrics.padding / 2 * draw)
            Spacer(minLength: 0)
            if linkable { ConnectHandle(size: TileMetrics.skillMenu * draw) }
            Menu(content: menu) {
                MenuDots(glyph: TileMetrics.skillMenu * 0.4 * draw)
            }
            .frame(width: TileMetrics.skillMenu * draw, height: TileMetrics.skillMenu * draw)
            .accessibilityLabel("Skill Actions")
        }
        .frame(width: frame.width / shrink, height: frame.height / shrink)
        .background(palette.surface, in: shape)
        .overlay { shape.strokeBorder(palette.border, lineWidth: 1) }
        .scaleEffect(shrink, anchor: .topLeading)
        .frame(width: frame.width, height: frame.height, alignment: .topLeading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Skill")
        .accessibilityValue(skill.names.joined(separator: ", "))
        .scaleEffect(lifted ? 1.04 : 1)
        .shadow(color: .black.opacity(lifted ? 0.22 : 0.1), radius: lifted ? 18 : 2, y: lifted ? 8 : 1)
        .animation(.snappy(duration: 0.2), value: lifted)
        .offset(touch.offset(of: skill.id))
        .position(x: frame.midX, y: frame.midY)
    }
}

/// A note's text, edited in a sheet.
private struct NoteEditor: View {
    @Environment(\.dismiss) private var dismiss
    @State private var text: String
    @FocusState private var focused: Bool
    let save: (String) -> Void

    init(text: String, save: @escaping (String) -> Void) {
        _text = State(initialValue: text)
        self.save = save
    }

    var body: some View {
        NavigationStack {
            TextField("Write a note. Connect it to a terminal to give it to the agent.", text: $text, axis: .vertical)
                .focused($focused)
                .padding()
                .frame(maxHeight: .infinity, alignment: .top)
                .navigationTitle("Note")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel", role: .cancel) { dismiss() }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") {
                            save(text)
                            dismiss()
                        }
                        .disabled(text.utf16.count > CanvasModel.Note.maxText)
                    }
                }
        }
        .presentationDetents([.medium, .large])
        .onAppear { focused = true }
    }
}

// MARK: Canvas

/// A canvas as a map. `center` follows the canvas point in the middle of the
/// screen once it settles, where new panels go.
struct CanvasPlace: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    @Environment(\.switchWorktree) private var switchWorktree
    @Environment(\.navigate) private var navigate
    let workspaceId: String
    let canvasPanel: Panel
    let actions: CardActions
    @Binding var center: CGPoint?
    /// What is new, while it waits for its spot.
    @Binding var placing: Placing?
    /// The note whose text is being edited.
    @Binding var editingNote: String?
    /// The area being renamed, and its new title.
    @State private var renaming: CanvasModel.Area?
    /// The area being asked about before it goes.
    @State private var removing: CanvasModel.Area?
    @State private var title = ""
    @AppStorage(MapGrid.key) private var grid = MapGrid.lines
    @State private var touch = MapTouch()
    /// The part of the canvas on screen, in canvas units.
    @State private var visible: CGRect?
    /// The spots what is placed can take, best first.
    @State private var spots: [Spot] = []
    /// A tap anywhere places, instead of on a spot.
    @State private var anywhere = false
    /// Put the suggested area around it.
    @State private var takeArea = false
    /// Where the map zooms to show the spots.
    @State private var fit: MapFit?

    var body: some View {
        let workspace = core.workspace(workspaceId)
        let panels = Dictionary((workspace?.panels ?? []).map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let agents = Dictionary((workspace?.agents ?? []).map { ($0.panelId, $0) }, uniquingKeysWith: { first, _ in first })
        // The relations drawn on this canvas.
        let relations = (workspace?.relations ?? []).filter { $0.curve?.canvasId == canvasPanel.canvas?.id }
        let worktrees = workspace?.worktrees ?? []
        let nodes = canvasPanel.canvas?.nodes ?? []
        let areas = canvasPanel.canvas?.areas ?? []
        let notes = canvasPanel.canvas?.notes ?? []
        let skills = canvasPanel.canvas?.skills ?? []
        // The panels of the cards in view, which a tap opens.
        let inView = nodes
            .filter { node in visible.map { $0.intersects(CGRect(x: node.rect.x, y: node.rect.y, width: node.rect.width, height: node.rect.height)) } ?? true }
            .compactMap { $0.panels.first }
            .filter { panels[$0].map { $0.type != "canvas" } == true }
        Group {
        if nodes.isEmpty, areas.isEmpty, notes.isEmpty, skills.isEmpty {
            ContentUnavailableView("Empty canvas", systemImage: "square.grid.3x3", description: Text("Add a panel with +, or start an agent here."))
        } else {
            let linkable = { (end: RelationEnd) -> Bool in
                end.kind != "panel" || panels[end.id]?.relatable == true
            }
            MapScroll(
                nodes: nodes,
                areas: areas,
                notes: notes,
                skills: skills,
                grid: grid,
                gridColor: UIColor(palette.gridDot),
                spots: spots.map(\.rect.rect),
                placing: placing != nil,
                fit: fit,
                touch: touch,
                linkable: linkable,
                tapped: { point, layout in
                    if placing != nil {
                        if anywhere {
                            placeFreely(at: layout.canvasPoint(point))
                        } else if let spot = spots.first(where: { layout.frame(canvas: $0.rect.rect).contains(point) }) {
                            place(at: spot)
                        } else {
                            cancelPlacing()
                        }
                    } else {
                        switch layout.item(at: point) {
                        case .node(let node): if let panel = node.panels.first.flatMap({ panels[$0] }) { actions.open(panel) }
                        case .note(let note): editingNote = note.id
                        case .skill, .area, nil: break
                        }
                    }
                },
                moved: { item, by, layout in move(item, by: by, scale: layout.scale) },
                sized: { area, rect in resize(area, to: rect) },
                linked: { a, b in call("relations.connect", ["a": a.params, "b": b.params]) },
                settled: { rect in
                    visible = rect
                    center = CGPoint(x: rect.midX, y: rect.midY)
                }
            ) { layout in
                ZStack(alignment: .topLeading) {
                    Group {
                        ForEach(areas) { area in
                            MapArea(
                                area: area,
                                layout: layout,
                                touch: touch,
                                worktree: worktrees.first { $0.id == area.worktreeId },
                                working: area.panels.filter { agents[$0]?.working == true }.count,
                                waiting: area.panels.filter { agents[$0]?.waiting == true }.count
                            ) { areaMenu(area, worktrees: worktrees) }
                        }
                        ForEach(notes) { note in
                            MapNote(note: note, layout: layout, touch: touch, linkable: true, edit: { editingNote = note.id }) {
                                noteMenu(note, panels: panels, agents: agents)
                            }
                        }
                        ForEach(skills) { skill in
                            MapSkill(skill: skill, layout: layout, touch: touch, linkable: true) { skillMenu(skill) }
                        }
                    }
                    .allowsHitTesting(placing == nil)
                    ForEach(relations) { relation in
                        RelationLine(layout: layout, relation: relation, touch: touch)
                    }
                    ForEach(areas) { area in AreaPorts(area: area, layout: layout, touch: touch) }
                    DraftLine(layout: layout, touch: touch)
                    Group {
                    // Handles sit with the lines, under the cards; their menus
                    // are system popovers over everything.
                    ForEach(relations) { relation in
                        RelationHandle(layout: layout, relation: relation, touch: touch) {
                            call("relations.remove", ["relationId": relation.id])
                        }
                    }
                    ForEach(nodes) { node in
                        let tabs = node.panels.compactMap { panels[$0] }
                        if let panel = tabs.first {
                            MapCard(
                                node: node,
                                layout: layout,
                                touch: touch,
                                panel: panel,
                                others: Array(tabs.dropFirst()),
                                agent: agents[panel.id],
                                actions: actions,
                                linkable: linkable(.panel(panel.id)),
                                worktrees: worktrees
                            )
                        }
                    }
                    }
                    // While placing, a tap is for the spots alone.
                    .allowsHitTesting(placing == nil)
                    if let placing {
                        // How far full areas grow for a spot in them.
                        ForEach(Array(Set(spots.flatMap { $0.grows?.grown ?? [] })), id: \.debugDescription) { rect in
                            SuggestedRect(frame: layout.frame(canvas: rect), taken: false)
                        }
                        if let area = spots.first?.area?.rect {
                            SuggestedRect(frame: layout.frame(canvas: area), taken: takeArea)
                        }
                        ForEach(Array(spots.enumerated()), id: \.element) { index, spot in
                            SpotView(choice: placing, number: index + 1, extends: spot.grows != nil, frame: layout.frame(canvas: spot.rect.rect))
                                .opacity(anywhere ? 0.35 : 1)
                                .transition(.scale(scale: 0.9).combined(with: .opacity))
                        }
                    }
                }
                .frame(width: layout.size.width, height: layout.size.height, alignment: .topLeading)
                .animation(.snappy(duration: 0.25), value: spots)
                // The map's own hosting controller takes none of this
                // screen's environment; read here, a change redraws it.
                .environment(core)
                .environment(\.palette, palette)
                .environment(\.switchWorktree, switchWorktree)
                .tint(palette.accent)
            }
            // The grid and map continue behind the floating bars.
            .ignoresSafeArea()
            .overlay(alignment: .bottom) {
                if let placing {
                    PlacingBar(
                        choice: placing,
                        ready: !spots.isEmpty,
                        anywhere: $anywhere,
                        takeArea: spots.first?.area == nil ? nil : $takeArea
                    ) { cancelPlacing() }
                        .transition(.move(edge: .bottom).combined(with: .opacity))
                }
            }
            .animation(.snappy(duration: 0.25), value: placing)
            // The moved node, note, skill or area now sits where the document has
            // it.
            .onChange(of: canvasPanel.canvas) { old, new in
                guard let id = touch.moving ?? touch.sizing?.id else { return }
                if Self.rect(of: id, in: old) != Self.rect(of: id, in: new) { touch.endMove() }
            }
            // Their sessions open ahead of the tap (`panel.warm`), renewed
            // while the map shows them.
            .task(id: inView) {
                while !Task.isCancelled {
                    await core.call("panel.warm", ["workspaceId": workspaceId, "panelIds": inView])
                    try? await Task.sleep(for: .seconds(25))
                }
            }
        }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background {
            palette.canvas.ignoresSafeArea()
        }
        // On the empty canvas too, which places the panel straight away.
        .onChange(of: placing, initial: true) { suggest() }
        // A link's spots wait for the map, which ranks them by what it shows.
        .onChange(of: visible == nil) { if case .link = placing { suggest() } }
        .sheet(isPresented: Binding(get: { editingNote != nil }, set: { if !$0 { editingNote = nil } })) {
            if let id = editingNote {
                let text = notes.first { $0.id == id }?.text ?? ""
                NoteEditor(text: text) { edited in
                    if edited != text { item("canvas.updateNote", ["noteId": id, "text": edited]) }
                }
            }
        }
        .alert("Rename Area", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } }), presenting: renaming) { area in
            TextField("Title", text: $title)
            Button("Cancel", role: .cancel) {}
            Button("Rename") {
                let next = String(title.trimmingCharacters(in: .whitespacesAndNewlines).prefix(CanvasModel.Area.maxTitle))
                if !next.isEmpty, next != area.title { item("canvas.updateArea", ["areaId": area.id, "title": next]) }
            }
        }
        .alert("Delete \(removing?.title ?? "")?", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }), presenting: removing) { area in
            Button("Delete Area Only") { remove(area, contents: false) }
            Button("Delete Area and Everything in It", role: .destructive) { remove(area, contents: true) }
            Button("Cancel", role: .cancel) {}
        }
    }

    /// A note's menu: edit it, send it to an agent it can go to, or
    /// delete it.
    @ViewBuilder private func noteMenu(_ note: CanvasModel.Note, panels: [String: Panel], agents: [String: Agent]) -> some View {
        Button("Edit", systemImage: "pencil") { editingNote = note.id }
        let targets = note.sendTo.filter { agents[$0] != nil }
        if !targets.isEmpty {
            Menu {
                ForEach(targets, id: \.self) { panelId in
                    Button(panels[panelId]?.title ?? agents[panelId]?.title ?? "Agent") {
                        item("canvas.sendNote", ["noteId": note.id, "panelId": panelId])
                    }
                }
            } label: {
                Label("Send to Agent", systemImage: "paperplane")
            }
            .disabled(note.text.isEmpty)
        }
        Button("Delete", systemImage: "trash", role: .destructive) { item("canvas.removeNote", ["noteId": note.id]) }
    }

    /// A skill's menu: take it off the canvas.
    @ViewBuilder private func skillMenu(_ skill: CanvasModel.Skill) -> some View {
        Button("Remove from Canvas", systemImage: "trash", role: .destructive) { item("canvas.removeSkill", ["skillId": skill.id]) }
    }

    /// An area's header menu: rename it, bind it to a worktree,
    /// review its changes or remove it.
    @ViewBuilder private func areaMenu(_ area: CanvasModel.Area, worktrees: [Worktree]) -> some View {
        Button("Rename", systemImage: "pencil") {
            title = area.title
            renaming = area
        }
        // Offered while bound too, so the last worktree can be taken off.
        if !worktrees.isEmpty || area.worktreeId != nil {
            Picker(selection: Binding(
                get: { area.worktreeId ?? "" },
                set: { id in if id != (area.worktreeId ?? "") { item("canvas.updateArea", ["areaId": area.id, "worktreeId": id.isEmpty ? NSNull() : id as Any]) } }
            )) {
                Text("None").tag("")
                ForEach(worktrees) { Text($0.label).tag($0.id) }
                // The last worktree left is not in the list.
                if let bound = area.worktreeId, !worktrees.contains(where: { $0.id == bound }) {
                    Text("Current worktree").tag(bound)
                }
            } label: {
                Label("Worktree", systemImage: "arrow.triangle.branch")
            }
            .pickerStyle(.menu)
        }
        Button("Review Changes", systemImage: "doc.text.magnifyingglass") { review(area) }
            .disabled(area.panels.isEmpty && area.worktreeId == nil)
        Button("Delete Area…", systemImage: "trash", role: .destructive) {
            if area.holds.isEmpty { remove(area, contents: false) } else { removing = area }
        }
    }

    /// Removes an area, with `contents` everything in it too.
    private func remove(_ area: CanvasModel.Area, contents: Bool) {
        item("canvas.removeArea", ["areaId": area.id, "contents": contents])
    }

    /// Opens the area's recorded edits in a new review panel.
    private func review(_ area: CanvasModel.Area) {
        Task {
            let id = (try? await core.call("canvas.reviewArea", ["workspaceId": workspaceId, "areaId": area.id], as: String?.self)) ?? nil
            if let id { navigate(PanelRoute(workspaceId: workspaceId, panelId: id)) }
        }
    }

    /// Where a node, note, skill or area sits on `canvas`, in canvas units.
    private static func rect(of id: String, in canvas: CanvasModel?) -> CGRect? {
        guard let canvas else { return nil }
        if let node = canvas.nodes.first(where: { $0.id == id }) { return node.rect.rect }
        if let note = canvas.notes.first(where: { $0.id == id }) { return note.rect.rect }
        if let skill = canvas.skills.first(where: { $0.id == id }) { return skill.rect.rect }
        return canvas.areas.first { $0.id == id }?.rect.rect
    }

    /// The core's plan for what is placed (the same on every client): its
    /// spots and the map zoomed out to show them, or straight to its one spot
    /// (an empty canvas).
    private func suggest() {
        anywhere = false
        takeArea = false
        spots = []
        guard let placing else { return }
        if case .link = placing, visible == nil { return }
        // An empty canvas draws no map, so nothing is on screen.
        let shown = visible ?? .zero
        Task {
            var params: [String: Any] = [
                "workspaceId": workspaceId, "canvasPanelId": canvasPanel.id, "subject": placing.subject,
                "visible": ["x": shown.minX, "y": shown.minY, "width": shown.width, "height": shown.height],
            ]
            if let source = placing.sourcePanelId { params["sourcePanelId"] = source }
            let plan = try? await core.call("canvas.plan", params, as: PlacementPlan?.self)
            guard self.placing == placing else { return }
            if let pick = plan?.pick, !pick.isEmpty {
                spots = pick
                fit = MapFit(rect: pick.map(\.rect.rect).reduce(shown) { $0.union($1) }.insetBy(dx: -40, dy: -40))
            } else if let spot = plan?.place {
                place(at: spot)
            } else {
                cancelPlacing()
            }
        }
    }

    /// Gives up placing; whoever asked for the spot hears of it.
    private func cancelPlacing() {
        if case .link(let request) = placing { core.answerSpot(request.id, nil) }
        placing = nil
    }

    /// Places it where the person pointed, anywhere on the canvas.
    private func placeFreely(at point: CGPoint) {
        guard let placing else { return }
        Task {
            var params: [String: Any] = [
                "workspaceId": workspaceId, "canvasPanelId": canvasPanel.id, "subject": placing.subject,
                "point": ["x": point.x, "y": point.y],
            ]
            if let source = placing.sourcePanelId { params["sourcePanelId"] = source }
            let spot = (try? await core.call("canvas.freeSpot", params, as: Spot?.self)) ?? nil
            guard self.placing == placing, let spot else { return }
            place(at: spot)
        }
    }

    private func place(at spot: Spot) {
        guard let placing else { return }
        let placement = Placement(canvasPanelId: canvasPanel.id, spot: spot, takeArea: takeArea)
        self.placing = nil
        switch placing {
        case .panel(let choice):
            Task { _ = await core.createPanel(workspaceId, type: choice.type, at: placement) }
        case .note:
            Task {
                let params: [String: Any] = ["workspaceId": workspaceId, "placement": placement.params, "text": ""]
                editingNote = (try? await core.call("canvas.addNote", params, as: String?.self)) ?? nil
            }
        case .area:
            Task { _ = try? await core.call("canvas.addArea", ["workspaceId": workspaceId, "placement": placement.params], as: String?.self) }
        case .agent:
            navigate(NewAgentRoute(workspaceId: workspaceId, placement: placement))
        case .link(let request):
            // Whoever tapped the link creates the panel there.
            core.answerSpot(request.id, spot)
        }
    }

    /// Moves a node, a note, a skill or an area (with what it holds) by `translation`
    /// map points: one op when the drag ends.
    private func move(_ moved: MapItem, by translation: CGSize, scale: CGFloat) {
        guard let canvasId = canvasPanel.canvas?.id else { return touch.endMove() }
        let origin = ["x": (moved.rect.minX + translation.width / scale).rounded(), "y": (moved.rect.minY + translation.height / scale).rounded()]
        let (method, key) = switch moved {
        case .node: ("canvas.moveNode", "nodeId")
        case .note: ("canvas.updateNote", "noteId")
        case .skill: ("canvas.updateSkill", "skillId")
        case .area: ("canvas.moveArea", "areaId")
        }
        Task {
            let done = (try? await core.call(method, ["workspaceId": workspaceId, "canvasId": canvasId, key: moved.id, "origin": origin], as: Bool.self)) ?? false
            if !done, touch.moving == moved.id { touch.endMove() }
        }
    }

    /// Sizes an area; what lies in it stays where it is.
    private func resize(_ area: CanvasModel.Area, to rect: CanvasRect) {
        guard let canvasId = canvasPanel.canvas?.id else { return touch.endMove() }
        Task {
            let done = (try? await core.call("canvas.updateArea", [
                "workspaceId": workspaceId, "canvasId": canvasId, "areaId": area.id,
                "rect": ["x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height],
            ], as: Bool.self)) ?? false
            if !done, touch.sizing?.id == area.id { touch.endMove() }
        }
    }

    private func call(_ method: String, _ params: [String: Any]) {
        var params = params
        params["workspaceId"] = workspaceId
        Task { _ = try? await core.call(method, params, as: Bool.self) }
    }

    /// An op of a canvas item on this canvas.
    private func item(_ method: String, _ params: [String: Any]) {
        guard let canvasId = canvasPanel.canvas?.id else { return }
        var params = params
        params["canvasId"] = canvasId
        call(method, params)
    }
}

/// A canvas rect the map zooms out (or in) to show; a new one each time.
struct MapFit: Equatable {
    let id = UUID()
    /// In canvas units.
    let rect: CGRect
}

/// A spot a new panel can take: numbered, the best first, with the panel's
/// kind. The map's tap picks it (`MapScroll`).
private struct SpotView: View {
    @Environment(\.palette) private var palette
    let choice: Placing
    let number: Int
    /// A full area grows for it.
    let extends: Bool
    let frame: CGRect

    var body: some View {
        let best = number == 1
        let roomy = frame.width >= 110 && frame.height >= 70
        RoundedRectangle(cornerRadius: 18)
            .fill(palette.accent.opacity(best ? 0.18 : 0.08))
            .strokeBorder(palette.accent.opacity(best ? 0.9 : 0.5), style: StrokeStyle(lineWidth: best ? 2.5 : 1.5, dash: [7, 5]))
            .overlay {
                VStack(spacing: 6) {
                    Text("\(number)")
                        .font(.headline.monospacedDigit())
                        .foregroundStyle(best ? palette.background : palette.accent)
                        .frame(width: 30, height: 30)
                        .background(Circle().fill(best ? palette.accent : palette.accent.opacity(0.15)))
                    if roomy {
                        Label(extends ? "Extend area" : choice.label, systemImage: choice.symbol)
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.tint)
                    }
                }
            }
            .frame(width: frame.width, height: frame.height)
            .position(x: frame.midX, y: frame.midY)
            .allowsHitTesting(false)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Spot \(number) for the new \(choice.label)")
    }
}

/// An area Cate would add or grow around a spot.
private struct SuggestedRect: View {
    @Environment(\.palette) private var palette
    let frame: CGRect
    let taken: Bool

    var body: some View {
        RoundedRectangle(cornerRadius: 22)
            .fill(palette.accent.opacity(taken ? 0.08 : 0))
            .strokeBorder(palette.accent.opacity(taken ? 0.8 : 0.35), style: StrokeStyle(lineWidth: 1.5, dash: [5, 5]))
            .frame(width: frame.width, height: frame.height)
            .position(x: frame.midX, y: frame.midY)
            .allowsHitTesting(false)
    }
}

/// While something new waits for its spot: what to do, placing anywhere, the
/// suggested area, and Cancel.
private struct PlacingBar: View {
    let choice: Placing
    /// The spots are on the map.
    let ready: Bool
    @Binding var anywhere: Bool
    /// Whether to add the suggested area; nil when none is suggested.
    let takeArea: Binding<Bool>?
    let cancel: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            if ready {
                Image(systemName: choice.symbol).foregroundStyle(.tint)
            } else {
                ProgressView()
            }
            Text(!ready ? "Finding spots" : anywhere ? "Tap anywhere" : "Tap a spot for the new \(choice.label)")
                .font(.subheadline.weight(.medium))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
            if ready {
                Toggle("Place anywhere", systemImage: "hand.point.up.left", isOn: $anywhere)
                    .toggleStyle(.button)
                    .labelStyle(.iconOnly)
                if let takeArea {
                    Toggle("Area around it", systemImage: "rectangle.dashed", isOn: takeArea)
                        .toggleStyle(.button)
                        .labelStyle(.iconOnly)
                }
            }
            Button("Cancel", role: .cancel, action: cancel)
                .buttonStyle(.glass)
        }
        .padding(.leading, 16)
        .padding(.trailing, 6)
        .padding(.vertical, 6)
        .glassEffect(.regular, in: .capsule)
        .padding(.bottom, 12)
        .padding(.horizontal)
    }
}

/// What a finger is doing on the map. Each view reads only what it shows, so
/// a drag redraws the moved card and its lines, not the map.
@MainActor
@Observable
final class MapTouch {
    /// The node, note, skill or area being moved.
    private(set) var moving: String?
    /// What moves with it: an area's nodes, notes, skills and areas.
    private(set) var carried: Set<String> = []
    /// How far, in map points.
    private(set) var movedBy = CGSize.zero
    /// The area being sized and the size it has under the finger.
    private(set) var sizing: Sizing?
    /// A connection being dragged out of a handle or a port.
    var linking: Linking?
    /// What a dragged connection is over.
    var hovered: RelationEnd?

    struct Sizing: Equatable {
        let id: String
        var rect: CanvasRect
    }

    func size(_ id: String, to rect: CanvasRect) {
        sizing = Sizing(id: id, rect: rect)
    }

    /// An area as the finger has it.
    func shown(_ area: CanvasModel.Area) -> CanvasModel.Area {
        guard let sizing, sizing.id == area.id else { return area }
        var area = area
        area.rect = sizing.rect
        return area
    }

    struct Linking: Equatable {
        let from: RelationEnd
        /// The finger, in map points.
        let point: CGPoint
    }

    func lift(_ id: String, carrying: Set<String> = []) {
        sizing = nil
        moving = id
        carried = carrying
        movedBy = .zero
    }

    func move(by translation: CGSize) {
        movedBy = translation
    }

    func endMove() {
        moving = nil
        carried = []
        movedBy = .zero
        sizing = nil
    }

    /// How far a node, note, skill or area is moved; asking about one not moving
    /// does not follow the drag.
    func offset(of id: String) -> CGSize {
        moving == id || carried.contains(id) ? movedBy : .zero
    }
}

/// The map's scroll view. UIKit pans, decelerates, pinches and bounces it;
/// when a pinch ends the map is laid out again at the new scale (sharp, and
/// with cards' text at its size) with the same canvas point in the middle. A
/// long press on a card lifts it to move it; a touch on a `+` handle or an
/// area's port drags out a connection.
/// The map's background grid, as on the desktop canvas (`canvasGridStyle`).
enum MapGrid: String, CaseIterable {
    case lines, dots, off

    static let key = "canvas.grid"
    /// Canvas units between lines (`CANVAS_GRID_SIZE`).
    static let size: CGFloat = 20
    /// Zoomed out, the spacing doubles until a step is this many points.
    static let minStep: CGFloat = 16

    var title: String {
        switch self {
        case .lines: "Lines"
        case .dots: "Dots"
        case .off: "None"
        }
    }
}

struct MapScroll<Content: View>: UIViewControllerRepresentable {
    let nodes: [CanvasModel.Node]
    let areas: [CanvasModel.Area]
    let notes: [CanvasModel.Note]
    let skills: [CanvasModel.Skill]
    let grid: MapGrid
    /// The theme's grid color (`grid-dot`).
    let gridColor: UIColor
    /// Spots a new panel can take, in canvas units: the map reaches them.
    let spots: [CGRect]
    /// A new panel waits for its spot: a tap is all the map takes.
    let placing: Bool
    /// Where to zoom, once per new value.
    let fit: MapFit?
    let touch: MapTouch
    /// What a connection can be dragged out of and onto.
    let linkable: (RelationEnd) -> Bool
    /// A tap at a map point.
    let tapped: (CGPoint, MapLayout) -> Void
    /// A node, note, skill or area dropped `by` map points away.
    let moved: (MapItem, CGSize, MapLayout) -> Void
    /// An area's corner dropped, and the size it gives.
    let sized: (CanvasModel.Area, CanvasRect) -> Void
    /// A connection dragged from one end onto another.
    let linked: (RelationEnd, RelationEnd) -> Void
    /// The part of the canvas on screen, once scrolling stops.
    let settled: (CGRect) -> Void
    @ViewBuilder let content: (MapLayout) -> Content

    func makeUIViewController(context: Context) -> MapScrollController {
        MapScrollController(touch: touch)
    }

    func updateUIViewController(_ controller: MapScrollController, context: Context) {
        controller.nodes = nodes
        controller.areas = areas
        controller.notes = notes
        controller.skills = skills
        controller.grid = grid
        controller.gridColor = gridColor
        controller.spots = spots
        controller.placing = placing
        controller.fit = fit
        controller.linkable = linkable
        controller.tapped = tapped
        controller.moved = moved
        controller.sized = sized
        controller.linked = linked
        controller.settled = settled
        controller.content = { AnyView(content($0)) }
        controller.render()
    }
}

final class MapScrollController: UIViewController, UIScrollViewDelegate, UIGestureRecognizerDelegate {
    /// Zoomed in no further than the canvas's own size.
    static let maxScale: CGFloat = 1

    let touch: MapTouch
    var nodes: [CanvasModel.Node] = []
    var areas: [CanvasModel.Area] = []
    var notes: [CanvasModel.Note] = []
    var skills: [CanvasModel.Skill] = []
    var grid = MapGrid.lines {
        didSet { if grid != oldValue { drawGrid() } }
    }
    var gridColor = UIColor.tertiaryLabel {
        didSet { if gridColor != oldValue { drawGrid() } }
    }
    var spots: [CGRect] = []
    var placing = false
    var fit: MapFit?
    var linkable: (RelationEnd) -> Bool = { _ in false }
    var tapped: (CGPoint, MapLayout) -> Void = { _, _ in }
    var moved: (MapItem, CGSize, MapLayout) -> Void = { _, _, _ in }
    var sized: (CanvasModel.Area, CanvasRect) -> Void = { _, _ in }
    var linked: (RelationEnd, RelationEnd) -> Void = { _, _ in }
    var settled: (CGRect) -> Void = { _ in }
    var content: (MapLayout) -> AnyView = { _ in AnyView(EmptyView()) }

    private let scrollView = UIScrollView()
    /// The grid behind the map, in screen space: its colour, masked by a
    /// tiled pattern that slides with the pan.
    private let gridView = UIView()
    private let gridPattern = UIView()
    /// The style and step the pattern's tile was drawn for.
    private var gridTile: (grid: MapGrid, step: CGFloat)?
    private let host = UIHostingController(rootView: AnyView(EmptyView()))
    private let tap = UITapGestureRecognizer()
    private let press = UILongPressGestureRecognizer()
    private let link = UILongPressGestureRecognizer()
    private let lift = UIImpactFeedbackGenerator(style: .medium)
    private let tick = UISelectionFeedbackGenerator()
    /// Map points per canvas unit; nil until fitted to the screen.
    private var scale: CGFloat?
    private var layout: MapLayout?
    /// The node, note, skill or area being moved and where the finger lifted it.
    private var grabbed: (item: MapItem, start: CGPoint)?
    /// What a connection is dragged out of.
    private var linkFrom: RelationEnd?
    /// The area corner being dragged and where the finger took it.
    private var cornerFrom: (area: CanvasModel.Area, corner: CanvasModel.AreaCorner, start: CGPoint)?
    /// The last fit zoomed to.
    private var fitted: UUID?

    init(touch: MapTouch) {
        self.touch = touch
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .clear
        gridView.frame = view.bounds
        gridView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        gridView.isUserInteractionEnabled = false
        gridView.mask = gridPattern
        view.addSubview(gridView)
        scrollView.frame = view.bounds
        scrollView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        scrollView.delegate = self
        scrollView.contentInsetAdjustmentBehavior = .never
        scrollView.topEdgeEffect.isHidden = true
        scrollView.alwaysBounceHorizontal = true
        scrollView.alwaysBounceVertical = true
        scrollView.bouncesZoom = true
        scrollView.showsHorizontalScrollIndicator = false
        scrollView.showsVerticalScrollIndicator = false
        scrollView.backgroundColor = .clear
        view.addSubview(scrollView)

        addChild(host)
        host.sizingOptions = []
        host.safeAreaRegions = []
        host.view.backgroundColor = .clear
        scrollView.addSubview(host.view)
        host.didMove(toParent: self)

        tap.addTarget(self, action: #selector(tapped(_:)))
        tap.delegate = self
        // A tap is a press let go before it lifts the card.
        tap.require(toFail: press)
        scrollView.addGestureRecognizer(tap)
        press.addTarget(self, action: #selector(pressed(_:)))
        press.minimumPressDuration = 0.3
        press.delegate = self
        scrollView.addGestureRecognizer(press)
        link.addTarget(self, action: #selector(linkDragged(_:)))
        link.minimumPressDuration = 0
        link.allowableMovement = .greatestFiniteMagnitude
        link.delegate = self
        scrollView.addGestureRecognizer(link)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if layout?.viewport != scrollView.bounds.size { render() }
    }

    override func viewSafeAreaInsetsDidChange() {
        super.viewSafeAreaInsetsDidChange()
        if layout?.safe != view.safeAreaInsets { render() }
    }

    /// The part of the scroll view no bar covers, in its own coordinates.
    private var open: CGRect { scrollView.bounds.inset(by: view.safeAreaInsets) }

    /// On the map a swipe pans, pinches or drags; only a swipe from the
    /// screen's edge goes back, and not one that starts on a card's handle.
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        navigationController?.interactiveContentPopGestureRecognizer?.isEnabled = false
        navigationController?.interactivePopGestureRecognizer?.require(toFail: link)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        navigationController?.interactiveContentPopGestureRecognizer?.isEnabled = true
    }

    /// Lays the map out at the current scale, keeping the canvas point at the
    /// screen's corner where it was. Waits while a pinch is under way.
    func render() {
        guard isViewLoaded, scrollView.bounds.width > 0, scrollView.zoomScale == 1 else { return }
        let viewport = scrollView.bounds.size
        let safe = view.safeAreaInsets
        // Within the zoom range the nodes, spots and screen allow now: the
        // range moves when they change, and a scale outside it would put 1
        // outside the scroll view's zoom range.
        let open = MapLayout.open(viewport, safe)
        let scale = min(Self.maxScale, max(minScale(open), self.scale ?? fit(open)))
        self.scale = scale
        let previous = layout
        let next = MapLayout(nodes: nodes, areas: areas, notes: notes, skills: skills, spots: spots, scale: scale, viewport: viewport, safe: safe)
        layout = next
        host.rootView = content(next)
        if host.view.frame.size != next.size {
            host.view.frame = CGRect(origin: .zero, size: next.size)
            scrollView.contentSize = next.size
        }
        scrollView.minimumZoomScale = minScale(open) / scale
        scrollView.maximumZoomScale = Self.maxScale / scale
        if let previous {
            if !previous.maps(like: next) {
                scrollView.contentOffset = clamped(next.viewPoint(previous.canvasPoint(scrollView.contentOffset)))
            }
        } else {
            // Not from within SwiftUI's update.
            DispatchQueue.main.async { [weak self] in self?.report() }
        }
        if let fit, fit.id != fitted {
            fitted = fit.id
            DispatchQueue.main.async { [weak self] in self?.zoom(to: fit.rect) }
        }
        drawGrid()
    }

    /// Lays the grid's pattern so its lines fall on the canvas's, at the
    /// scale on screen (mid-pinch too).
    private func drawGrid() {
        guard isViewLoaded, let layout, grid != .off else {
            gridView.isHidden = true
            return
        }
        gridView.isHidden = false
        // Lines take less of the color than dots, as on the desktop.
        gridView.backgroundColor = grid == .lines ? gridColor.withAlphaComponent(gridColor.cgColor.alpha * 0.6) : gridColor
        let zoom = layout.scale * scrollView.zoomScale
        var units = MapGrid.size
        while units * zoom < MapGrid.minStep { units *= 2 }
        let step = units * zoom
        if gridTile?.grid != grid || abs((gridTile?.step ?? 0) - step) > 0.01 {
            gridTile = (grid, step)
            gridPattern.backgroundColor = UIColor(patternImage: Self.tile(grid, step: step))
        }
        let origin = host.view.convert(layout.viewPoint(.zero), to: gridView)
        // On whole device pixels, so the hairlines stay sharp.
        let pixel = traitCollection.displayScale
        let phase = { (value: CGFloat) -> CGFloat in
            let rest = value.truncatingRemainder(dividingBy: step)
            return ((rest > 0 ? rest - step : rest) * pixel).rounded() / pixel
        }
        gridPattern.frame = CGRect(x: phase(origin.x), y: phase(origin.y), width: gridView.bounds.width + step * 2, height: gridView.bounds.height + step * 2)
    }

    /// One step of the grid, opaque where it draws: a line along the top and
    /// left edges, or a dot in the middle.
    private static func tile(_ grid: MapGrid, step: CGFloat) -> UIImage {
        let format = UIGraphicsImageRendererFormat.preferred()
        format.opaque = false
        // Lines one device pixel wide.
        let hairline = 1 / format.scale
        return UIGraphicsImageRenderer(size: CGSize(width: step, height: step), format: format).image { context in
            UIColor.black.setFill()
            switch grid {
            case .lines:
                context.fill(CGRect(x: 0, y: 0, width: step, height: hairline))
                context.fill(CGRect(x: 0, y: 0, width: hairline, height: step))
            case .dots:
                context.cgContext.fillEllipse(in: CGRect(x: step / 2 - 1, y: step / 2 - 1, width: 2, height: 2))
            case .off:
                break
            }
        }
    }

    /// Zoomed out no further than the whole canvas (and the spots a new
    /// panel can take) on the open screen.
    private func minScale(_ viewport: CGSize) -> CGFloat {
        let extent = MapLayout.extent(nodes, areas, notes, skills, spots)
        let whole = min(
            (viewport.width - MapLayout.padding * 2) / max(extent.width, 1),
            (viewport.height - MapLayout.padding * 2) / max(extent.height, 1)
        )
        return min(Self.maxScale, max(0.01, whole))
    }

    private func fit(_ viewport: CGSize) -> CGFloat {
        let width = MapLayout.extent(nodes, areas, notes, skills, spots).width
        return min(Self.maxScale, max(minScale(viewport), (viewport.width - MapLayout.padding * 2) / max(width, 1)))
    }

    private func clamped(_ offset: CGPoint) -> CGPoint {
        CGPoint(
            x: min(max(0, offset.x), max(0, scrollView.contentSize.width - scrollView.bounds.width)),
            y: min(max(0, offset.y), max(0, scrollView.contentSize.height - scrollView.bounds.height))
        )
    }

    /// The part of the canvas on screen.
    private func report() {
        guard let layout else { return }
        let a = layout.canvasPoint(scrollView.convert(CGPoint(x: open.minX, y: open.minY), to: host.view))
        let b = layout.canvasPoint(scrollView.convert(CGPoint(x: open.maxX, y: open.maxY), to: host.view))
        settled(CGRect(x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y))
    }

    /// Glides to show `rect` (canvas units) whole, then lays the map out at
    /// the scale it reached.
    private func zoom(to rect: CGRect) {
        guard let layout, scrollView.zoomScale == 1, rect.width > 0, rect.height > 0 else { return }
        let bounds = scrollView.bounds.size
        let open = self.open
        let zoom = min(scrollView.maximumZoomScale, max(scrollView.minimumZoomScale,
            min(open.width / (rect.width * layout.scale), open.height / (rect.height * layout.scale))))
        let middle = layout.viewPoint(CGPoint(x: rect.midX, y: rect.midY))
        // From the open screen's middle to the scroll view's.
        let shift = CGPoint(x: open.midX - scrollView.bounds.midX, y: open.midY - scrollView.bounds.midY)
        UIView.animate(withDuration: 0.5, delay: 0, usingSpringWithDamping: 1, initialSpringVelocity: 0) {
            self.scrollView.zoomScale = zoom
            let size = self.scrollView.contentSize
            let inset = self.scrollView.contentInset
            self.scrollView.contentOffset = CGPoint(
                x: min(max(-inset.left, middle.x * zoom - bounds.width / 2 - shift.x), max(-inset.left, size.width - bounds.width)),
                y: min(max(-inset.top, middle.y * zoom - bounds.height / 2 - shift.y), max(-inset.top, size.height - bounds.height))
            )
        } completion: { _ in
            self.commitZoom()
        }
    }

    // MARK: Zoom

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { host.view }

    func scrollViewDidScroll(_ scrollView: UIScrollView) { drawGrid() }

    /// A map smaller than the screen stays centred while pinched.
    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        guard scrollView.zoomScale != 1 else { return }
        let size = scrollView.contentSize
        scrollView.contentInset = UIEdgeInsets(
            top: max(0, (scrollView.bounds.height - size.height) / 2),
            left: max(0, (scrollView.bounds.width - size.width) / 2),
            bottom: 0,
            right: 0
        )
        drawGrid()
    }

    func scrollViewDidEndZooming(_ scrollView: UIScrollView, with view: UIView?, atScale zoom: CGFloat) {
        commitZoom()
    }

    /// Lays the map out at the scale a zoom reached, with the same canvas
    /// point in the middle.
    private func commitZoom() {
        let zoom = scrollView.zoomScale
        guard zoom != 1, let layout, let scale else { return }
        let middle = scrollView.convert(CGPoint(x: open.midX, y: open.midY), to: host.view)
        let anchor = layout.canvasPoint(middle)
        UIView.performWithoutAnimation {
            // The scroll view clamps the zoom to its range: with 1 outside
            // it the map would stay zoomed, and render and every touch wait
            // for a zoom of 1.
            scrollView.minimumZoomScale = min(scrollView.minimumZoomScale, 1)
            scrollView.maximumZoomScale = max(scrollView.maximumZoomScale, 1)
            scrollView.zoomScale = 1
            scrollView.contentInset = .zero
            self.scale = min(Self.maxScale, max(minScale(MapLayout.open(scrollView.bounds.size, view.safeAreaInsets)), scale * zoom))
            render()
            host.view.layoutIfNeeded()
            if let next = self.layout {
                let point = next.viewPoint(anchor)
                let safe = view.safeAreaInsets
                let open = MapLayout.open(scrollView.bounds.size, safe)
                scrollView.contentOffset = clamped(CGPoint(x: point.x - safe.left - open.width / 2, y: point.y - safe.top - open.height / 2))
            }
        }
        report()
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) { report() }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
        if !decelerate { report() }
    }

    // MARK: Moving and connecting

    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive event: UITouch) -> Bool {
        guard let layout, scrollView.zoomScale == 1 else { return false }
        let point = event.location(in: host.view)
        if placing { return recognizer === tap }
        let onHandle = handle(at: point, in: layout) != nil || layout.corner(at: point) != nil
        if recognizer === link { return onHandle }
        // Tap and press: a card, a canvas item or an area, but not a
        // handle or a menu.
        guard !onHandle, let item = layout.item(at: point) else { return false }
        return !layout.menu(item).contains(point)
    }

    /// SwiftUI's recognizers in the map never hold a card's gestures back;
    /// the scroll view's own stay exclusive (`takeOver`).
    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        other.view !== scrollView
    }

    private func handle(at point: CGPoint, in layout: MapLayout) -> RelationEnd? {
        layout.handle(at: point).flatMap { linkable($0) ? $0 : nil }
    }

    /// What a connection from `from` would end at.
    private func target(at point: CGPoint, from: RelationEnd, in layout: MapLayout) -> RelationEnd? {
        layout.end(at: point).flatMap { $0 != from && linkable($0) ? $0 : nil }
    }

    /// The finger now belongs to the card: the map stops scrolling.
    private func takeOver() {
        scrollView.panGestureRecognizer.isEnabled = false
        scrollView.panGestureRecognizer.isEnabled = true
    }

    @objc private func tapped(_ recognizer: UITapGestureRecognizer) {
        guard let layout else { return }
        tapped(recognizer.location(in: host.view), layout)
    }

    @objc private func pressed(_ recognizer: UILongPressGestureRecognizer) {
        guard let layout else { return }
        let point = recognizer.location(in: host.view)
        switch recognizer.state {
        case .began:
            guard let item = layout.item(at: point) else { return }
            grabbed = (item, point)
            takeOver()
            lift.impactOccurred()
            if case .area(let area) = item {
                touch.lift(area.id, carrying: layout.held(by: area))
            } else {
                touch.lift(item.id)
            }
        case .changed:
            guard let grabbed else { return }
            touch.move(by: CGSize(width: point.x - grabbed.start.x, height: point.y - grabbed.start.y))
        case .ended:
            guard let grabbed else { return }
            self.grabbed = nil
            let by = CGSize(width: point.x - grabbed.start.x, height: point.y - grabbed.start.y)
            if hypot(by.width, by.height) < 1 {
                touch.endMove()
            } else {
                moved(grabbed.item, by, layout)
            }
        default:
            grabbed = nil
            touch.endMove()
        }
    }

    @objc private func linkDragged(_ recognizer: UILongPressGestureRecognizer) {
        guard let layout else { return }
        let point = recognizer.location(in: host.view)
        switch recognizer.state {
        case .began:
            guard let end = handle(at: point, in: layout) else {
                guard let (area, corner) = layout.corner(at: point) else { return }
                cornerFrom = (area, corner, point)
                takeOver()
                lift.impactOccurred(intensity: 0.6)
                touch.size(area.id, to: area.rect)
                return
            }
            linkFrom = end
            takeOver()
            lift.impactOccurred(intensity: 0.6)
            touch.linking = MapTouch.Linking(from: end, point: point)
        case .changed:
            if let next = cornerRect(at: point, in: layout) { return touch.size(next.area.id, to: next.rect) }
            guard let from = linkFrom else { return }
            touch.linking = MapTouch.Linking(from: from, point: point)
            let over = target(at: point, from: from, in: layout)
            if over != touch.hovered {
                touch.hovered = over
                if over != nil { tick.selectionChanged() }
            }
        case .ended:
            if let next = cornerRect(at: point, in: layout) {
                cornerFrom = nil
                if next.rect == next.area.rect { return touch.endMove() }
                touch.size(next.area.id, to: next.rect)
                return sized(next.area, next.rect)
            }
            let from = linkFrom
            endLink()
            if let from, let to = target(at: point, from: from, in: layout) { linked(from, to) }
        default:
            if cornerFrom != nil {
                cornerFrom = nil
                touch.endMove()
            }
            endLink()
        }
    }

    /// The area whose corner is dragged, with the size a finger at a map
    /// point gives it.
    private func cornerRect(at point: CGPoint, in layout: MapLayout) -> (area: CanvasModel.Area, rect: CanvasRect)? {
        guard let from = cornerFrom else { return nil }
        let by = CGSize(width: (point.x - from.start.x) / layout.scale, height: (point.y - from.start.y) / layout.scale)
        return (from.area, from.area.rect.dragging(from.corner, by: by))
    }

    private func endLink() {
        linkFrom = nil
        touch.linking = nil
        touch.hovered = nil
    }
}

/// What a finger can take on the map: a tile, a note, a skill or an area.
enum MapItem {
    case node(CanvasModel.Node)
    case note(CanvasModel.Note)
    case skill(CanvasModel.Skill)
    case area(CanvasModel.Area)

    var id: String {
        switch self {
        case .node(let node): node.id
        case .note(let note): note.id
        case .skill(let skill): skill.id
        case .area(let area): area.id
        }
    }

    /// Where it sits, in canvas units.
    var rect: CGRect {
        switch self {
        case .node(let node): node.rect.rect
        case .note(let note): note.rect.rect
        case .skill(let skill): skill.rect.rect
        case .area(let area): area.rect.rect
        }
    }
}

/// Canvas units to map points: the nodes' extent scaled, padded and, when
/// smaller than the screen, centred on it.
struct MapLayout {
    static let padding: CGFloat = 32

    let nodes: [CanvasModel.Node]
    let areas: [CanvasModel.Area]
    let notes: [CanvasModel.Note]
    let skills: [CanvasModel.Skill]
    let scale: CGFloat
    let viewport: CGSize
    /// The bars over the map's edges: the map runs under them, and its
    /// edges scroll clear of them.
    let safe: UIEdgeInsets
    let bounds: CGRect
    let inset: CGPoint
    let size: CGSize

    /// The areas (their headers too), notes and `spots`, in canvas units,
    /// are reached by the map too.
    init(nodes: [CanvasModel.Node], areas: [CanvasModel.Area] = [], notes: [CanvasModel.Note] = [], skills: [CanvasModel.Skill] = [], spots: [CGRect] = [], scale: CGFloat, viewport: CGSize, safe: UIEdgeInsets = .zero) {
        self.nodes = nodes
        self.areas = areas
        self.notes = notes
        self.skills = skills
        self.scale = scale
        self.viewport = viewport
        self.safe = safe
        bounds = Self.extent(nodes, areas, notes, skills, spots)
        let open = Self.open(viewport, safe)
        let padding = Self.padding
        let width = bounds.width * scale + padding * 2
        let height = bounds.height * scale + padding * 2
        inset = CGPoint(x: safe.left + padding + max(0, (open.width - width) / 2), y: safe.top + padding + max(0, (open.height - height) / 2))
        size = CGSize(width: max(width, open.width) + safe.left + safe.right, height: max(height, open.height) + safe.top + safe.bottom)
    }

    /// The part of the screen no bar covers.
    static func open(_ viewport: CGSize, _ safe: UIEdgeInsets) -> CGSize {
        CGSize(width: max(1, viewport.width - safe.left - safe.right), height: max(1, viewport.height - safe.top - safe.bottom))
    }

    static func extent(_ nodes: [CanvasModel.Node], _ areas: [CanvasModel.Area] = [], _ notes: [CanvasModel.Note] = [], _ skills: [CanvasModel.Skill] = [], _ spots: [CGRect] = []) -> CGRect {
        let above = TileMetrics.header + TileMetrics.headerGap
        let rects = spots
            + nodes.map(\.rect.rect)
            + areas.map { $0.rect.rect.inset(by: UIEdgeInsets(top: -above, left: 0, bottom: 0, right: 0)) }
            + notes.map(\.rect.rect)
            + skills.map(\.rect.rect)
        let union = rects.reduce(CGRect.null) { $0.union($1) }
        return union.isNull ? CGRect(x: 0, y: 0, width: 1, height: 1) : union
    }

    /// Both put every canvas point at the same map point.
    func maps(like other: MapLayout) -> Bool {
        scale == other.scale && inset == other.inset && bounds.origin == other.bounds.origin
    }

    func viewPoint(_ point: CGPoint) -> CGPoint {
        CGPoint(x: inset.x + (point.x - bounds.minX) * scale, y: inset.y + (point.y - bounds.minY) * scale)
    }

    func canvasPoint(_ point: CGPoint) -> CGPoint {
        CGPoint(x: bounds.minX + (point.x - inset.x) / scale, y: bounds.minY + (point.y - inset.y) / scale)
    }

    func frame(_ node: CanvasModel.Node) -> CGRect {
        frame(canvas: node.rect.rect)
    }

    /// An area's header strip, above its frame, in map points.
    func header(_ area: CanvasModel.Area) -> CGRect {
        let frame = frame(canvas: area.rect.rect)
        let height = TileMetrics.header * scale
        return CGRect(x: frame.minX, y: frame.minY - (TileMetrics.header + TileMetrics.headerGap) * scale, width: frame.width, height: height)
    }

    /// A canvas rect in map points.
    func frame(canvas rect: CGRect) -> CGRect {
        let origin = viewPoint(rect.origin)
        return CGRect(x: origin.x, y: origin.y, width: rect.width * scale, height: rect.height * scale)
    }

    /// An area's ports: context flows in by its left edge, out by its right.
    static let ports = ["in", "out"]

    func port(_ area: CanvasModel.Area, _ port: String) -> CGPoint {
        let frame = frame(canvas: area.rect.rect)
        return CGPoint(x: port == "in" ? frame.minX : frame.maxX, y: frame.midY)
    }

    /// The port a finger at a map point means.
    private func port(at point: CGPoint) -> RelationEnd? {
        for area in areas.reversed() {
            for name in Self.ports {
                let at = port(area, name)
                if hypot(at.x - point.x, at.y - point.y) <= 22 { return .area(area.id, port: name) }
            }
        }
        return nil
    }

    /// What a finger at a map point drags a connection out of: the `+`
    /// handle of a tile or a note (with the inset around it, at the map's
    /// scale), or a port no tile covers.
    func handle(at point: CGPoint) -> RelationEnd? {
        let holds = { (frame: CGRect, size: CGFloat) -> Bool in
            let side = (size + TileMetrics.padding) * scale
            return CGRect(x: frame.maxX - side, y: frame.maxY - side, width: side, height: side).contains(point)
        }
        if let node = node(at: point) {
            return holds(frame(node), TileMetrics.handle) ? node.panels.first.map { .panel($0) } : nil
        }
        if let port = port(at: point) { return port }
        // A skill's handle is left of its menu, over the height of its card.
        if let skill = skills.last(where: { frame(canvas: $0.rect.rect).contains(point) }) {
            let frame = frame(canvas: skill.rect.rect)
            let side = TileMetrics.skillMenu * scale
            return (frame.maxX - 2 * side..<frame.maxX - side).contains(point.x) ? .skill(skill.id) : nil
        }
        return notes.last { holds(frame(canvas: $0.rect.rect), TileMetrics.noteMenu) }.map { .note($0.id) }
    }

    /// The corners a finger can size an area by: one, while both would lie
    /// under the same finger.
    func corners(_ area: CanvasModel.Area) -> [CanvasModel.AreaCorner] {
        area.rect.width * scale >= 88 ? CanvasModel.AreaCorner.allCases : [.right]
    }

    /// The area corner a finger at a map point means, where no card is.
    func corner(at point: CGPoint) -> (CanvasModel.Area, CanvasModel.AreaCorner)? {
        guard node(at: point) == nil,
              !notes.contains(where: { frame(canvas: $0.rect.rect).contains(point) }),
              !skills.contains(where: { frame(canvas: $0.rect.rect).contains(point) }) else { return nil }
        for area in areas.reversed() {
            let frame = frame(canvas: area.rect.rect)
            for corner in corners(area) where hypot((corner == .left ? frame.minX : frame.maxX) - point.x, frame.maxY - point.y) <= 22 {
                return (area, corner)
            }
        }
        return nil
    }

    /// What a connection dropped at a map point ends at: a port before the
    /// tile or note there.
    func end(at point: CGPoint) -> RelationEnd? {
        if let port = port(at: point) { return port }
        return switch item(at: point) {
        case .node(let node): node.panels.first.map { .panel($0) }
        case .note(let note): .note(note.id)
        case .skill(let skill): .skill(skill.id)
        case .area, nil: nil
        }
    }

    /// Where an end sits, in map points; a port as an empty rect.
    func frame(_ end: RelationEnd) -> CGRect? {
        switch end.kind {
        case "note": return notes.first { $0.id == end.id }.map { frame(canvas: $0.rect.rect) }
        case "skill": return skills.first { $0.id == end.id }.map { frame(canvas: $0.rect.rect) }
        case "area": return areas.first { $0.id == end.id }.map { CGRect(origin: port($0, end.port ?? ""), size: .zero) }
        default: return nodes.first { $0.panels.first == end.id }.map { frame($0) }
        }
    }

    /// Where a tile's or a note's `…` button sits, in its top corner, or an
    /// area's, at the end of its header.
    func menu(_ item: MapItem) -> CGRect {
        let (frame, side): (CGRect, CGFloat) = switch item {
        case .node(let node): (frame(node), TileMetrics.menu + TileMetrics.padding)
        case .note(let note): (frame(canvas: note.rect.rect), TileMetrics.noteMenu + TileMetrics.padding)
        case .skill(let skill): (frame(canvas: skill.rect.rect), TileMetrics.skillMenu)
        case .area(let area): (header(area), TileMetrics.header)
        }
        return CGRect(x: frame.maxX - side * scale, y: frame.minY, width: side * scale, height: side * scale)
    }

    /// The topmost node under a map point.
    func node(at point: CGPoint) -> CanvasModel.Node? {
        nodes.last { frame($0).contains(point) }
    }

    /// What a finger takes at a map point: a tile over a note over an area, by
    /// its header or its floor, a nested one over the one around it.
    func item(at point: CGPoint) -> MapItem? {
        if let node = node(at: point) { return .node(node) }
        if let note = notes.last(where: { frame(canvas: $0.rect.rect).contains(point) }) { return .note(note) }
        if let skill = skills.last(where: { frame(canvas: $0.rect.rect).contains(point) }) { return .skill(skill) }
        return areas.last { header($0).contains(point) || frame(canvas: $0.rect.rect).contains(point) }.map { .area($0) }
    }

    /// What moving an area takes along, as the core decides it
    /// (`areaHoldings`): its nodes, notes, skills and nested areas.
    func held(by area: CanvasModel.Area) -> Set<String> {
        Set(area.holds.nodes + area.holds.notes + area.holds.skills + area.holds.areas)
    }

    /// A relation's curve in map points, as the core sends it; an end being
    /// moved bends it along, its own side most, until the document has the
    /// new place. Nil without a curve.
    @MainActor func line(_ relation: Relation, touch: MapTouch) -> MapCurve? {
        guard let curve = relation.curve else { return nil }
        let from = touch.offset(of: curve.fromId)
        let to = touch.offset(of: curve.toId)
        // `along`: 0 at the start, 1 at the end.
        let place = { (point: CanvasPoint, along: CGFloat) -> CGPoint in
            let at = viewPoint(point.point)
            return CGPoint(x: at.x + from.width * (1 - along) + to.width * along, y: at.y + from.height * (1 - along) + to.height * along)
        }
        let count = CGFloat(curve.segments.count)
        return MapCurve(
            start: place(curve.start, 0),
            segments: curve.segments.enumerated().map { index, segment in
                let i = CGFloat(index)
                return MapCurve.Segment(
                    c1: place(segment.c1, (i + 1 / 3) / count),
                    c2: place(segment.c2, (i + 2 / 3) / count),
                    end: place(segment.end, (i + 1) / count)
                )
            },
            middle: place(curve.midpoint, 0.5),
            arrow: curve.arrow.map { place($0, 1) }
        )
    }

    /// Where the line from the rect's centre to `point` leaves the rect.
    func edge(of rect: CGRect, toward point: CGPoint) -> CGPoint {
        let dx = point.x - rect.midX
        let dy = point.y - rect.midY
        guard dx != 0 || dy != 0 else { return CGPoint(x: rect.midX, y: rect.midY) }
        let t = min(dx == 0 ? .infinity : rect.width / 2 / abs(dx), dy == 0 ? .infinity : rect.height / 2 / abs(dy))
        return CGPoint(x: rect.midX + dx * t, y: rect.midY + dy * t)
    }
}

// MARK: Connections

/// A connection's curve in map points: from `start` through cubic segments.
struct MapCurve {
    let start: CGPoint
    let segments: [Segment]
    /// Where the handle sits.
    let middle: CGPoint
    /// The arrowhead at the end: tip, then the back corners.
    let arrow: [CGPoint]

    struct Segment {
        let c1: CGPoint
        let c2: CGPoint
        let end: CGPoint
    }

    var points: [CGPoint] { [start] + segments.flatMap { [$0.c1, $0.c2, $0.end] } + arrow }

    var arrowPath: Path {
        var path = Path()
        path.addLines(arrow)
        path.closeSubpath()
        return path
    }

    var path: Path {
        var path = Path()
        path.move(to: start)
        for segment in segments { path.addCurve(to: segment.end, control1: segment.c1, control2: segment.c2) }
        return path
    }
}

/// A connection curve in a small drawing box: neutral and dashed, the dash
/// in canvas units at the map's scale (kept visible zoomed far out).
private struct RelationLine: View {
    @Environment(\.palette) private var palette
    let layout: MapLayout
    let relation: Relation
    let touch: MapTouch

    var body: some View {
        if let line = layout.line(relation, touch: touch) {
            let unit = max(layout.scale, 0.5)
            MapStroke(points: line.points) { context in
                context.stroke(line.path, with: .color(palette.textMuted), style: StrokeStyle(lineWidth: 1.5, lineCap: .butt, dash: TileMetrics.dash.map { $0 * unit }))
                context.fill(line.arrowPath, with: .color(palette.textMuted))
            }
        }
    }
}

/// A connection being dragged out of a handle or a port.
private struct DraftLine: View {
    @Environment(\.palette) private var palette
    let layout: MapLayout
    let touch: MapTouch

    var body: some View {
        if let link = touch.linking, let frame = layout.frame(link.from) {
            let from = layout.edge(of: frame, toward: link.point)
            let to = link.point
            MapStroke(points: [from, to]) { context in
                var path = Path()
                path.move(to: from)
                path.addLine(to: to)
                context.stroke(path, with: .color(palette.accent), style: StrokeStyle(lineWidth: 2.5, lineCap: .round, dash: [4, 5]))
                context.fill(Path(ellipseIn: CGRect(x: to.x - 6, y: to.y - 6, width: 12, height: 12)), with: .color(palette.accent))
            }
        }
    }
}

/// Draws in map points, in a box just around `points` (a curve's controls
/// included).
private struct MapStroke: View {
    let points: [CGPoint]
    let draw: (inout GraphicsContext) -> Void

    var body: some View {
        let box = points.reduce(CGRect.null) { $0.union(CGRect(origin: $1, size: .zero)) }.insetBy(dx: -12, dy: -12)
        Canvas { context, _ in
            context.translateBy(x: -box.minX, y: -box.minY)
            draw(&context)
        }
        .frame(width: box.width, height: box.height)
        .position(x: box.midX, y: box.midY)
        .allowsHitTesting(false)
    }
}

/// A connection's small handle at its middle, whose menu removes it.
private struct RelationHandle: View {
    @Environment(\.palette) private var palette
    let layout: MapLayout
    let relation: Relation
    let touch: MapTouch
    let remove: () -> Void

    var body: some View {
        if let line = layout.line(relation, touch: touch) {
            Menu {
                Button("Remove Connection", systemImage: "trash", role: .destructive, action: remove)
            } label: {
                Circle()
                    .fill(palette.raised)
                    .strokeBorder(palette.borderStrong, lineWidth: 1)
                    .frame(width: 13, height: 13)
                    .frame(width: 36, height: 36)
                    .contentShape(.circle)
            }
            .accessibilityLabel("Connection options")
            .position(line.middle)
        }
    }
}

// MARK: Panels

/// A canvas panel opened on its own (a canvas on a canvas, an agent's or a
/// notification's): its map.
struct CanvasPanelView: View {
    let workspaceId: String
    let panel: Panel
    @State private var center: CGPoint?
    @State private var placing: Placing?
    @State private var editingNote: String?

    var body: some View {
        PlaceHost(workspaceId: workspaceId) { actions in
            CanvasPlace(workspaceId: workspaceId, canvasPanel: panel, actions: actions, center: $center, placing: $placing, editingNote: $editingNote)
        }
        .navigationTitle(panel.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                NewPanelMenu(workspaceId: workspaceId, placement: Placement(canvasPanelId: panel.id, point: center), pick: { placing = $0 })
            }
        }
    }
}

/// What is new on a canvas while the person picks its spot.
enum Placing: Equatable {
    case panel(PanelChoice)
    case note, area
    /// A new agent: its spot first, then its chat.
    case agent
    /// A panel another one opens, which waits for the spot.
    case link(SpotRequest)

    var sourcePanelId: String? {
        if case .link(let request) = self { request.sourcePanelId } else { nil }
    }

    var label: String {
        switch self {
        case .panel(let choice): choice.label
        case .note: "note"
        case .area: "area"
        case .agent: "agent"
        case .link(let request): request.label
        }
    }

    var symbol: String {
        switch self {
        case .panel(let choice): PanelIcon.symbol(choice.icon)
        case .note: "note.text"
        case .area: "rectangle.dashed"
        case .agent: "square.and.pencil"
        case .link(let request): PanelIcon.symbol(request.icon)
        }
    }

    /// The core's `PlacementSubject`; an agent runs in a terminal.
    var subject: [String: String] {
        switch self {
        case .panel(let choice): ["kind": "panel", "type": choice.type]
        case .note: ["kind": "note"]
        case .area: ["kind": "area"]
        case .agent: ["kind": "panel", "type": "terminal"]
        case .link(let request): ["kind": "panel", "type": request.panelType]
        }
    }
}

/// The canvas's map over the screen a link was tapped on, to pick the new
/// panel's spot.
struct SpotRequestSheet: View {
    @Environment(CoreHost.self) private var core
    let request: SpotRequest
    @State private var center: CGPoint?
    @State private var placing: Placing?
    @State private var editingNote: String?

    init(request: SpotRequest) {
        self.request = request
        _placing = State(initialValue: .link(request))
    }

    var body: some View {
        NavigationStack {
            if let panel = core.workspace(request.workspaceId)?.panels?.first(where: { $0.id == request.canvasPanelId }) {
                PlaceHost(workspaceId: request.workspaceId) { actions in
                    CanvasPlace(workspaceId: request.workspaceId, canvasPanel: panel, actions: actions, center: $center, placing: $placing, editingNote: $editingNote)
                }
                .navigationTitle(panel.title)
                .navigationBarTitleDisplayMode(.inline)
            }
        }
    }
}

/// `+`: a new panel in the place on screen. On a canvas, `pick` places it,
/// a note or an area there; otherwise it opens once made, or goes to
/// `opened`. On a canvas it also adds a skill in the middle of the screen.
struct NewPanelMenu: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.navigate) private var navigate
    let workspaceId: String
    /// The canvas spot it goes to; nil for the dock.
    let placement: Placement?
    /// Shows a new panel in place of opening it.
    var opened: ((String) -> Void)?
    /// Places a picked type on the canvas, in place of making it here.
    var pick: ((Placing) -> Void)?
    @State private var choices: [PanelChoice] = []
    @State private var pickingSkill = false

    var body: some View {
        Menu {
            ForEach(choices.filter { placement == nil || $0.canvas }) { choice in
                Button(choice.label, systemImage: PanelIcon.symbol(choice.icon)) {
                    if let pick { pick(.panel(choice)) } else { add(choice) }
                }
            }
            if let placement, let canvasId = canvasId(placement) {
                Section {
                    Button("New Note", systemImage: "note.text") { pick?(.note) }
                    Button("New Area", systemImage: "rectangle.dashed") { pick?(.area) }
                    Button("Add Skill", systemImage: "puzzlepiece.extension") { pickingSkill = true }
                }
            }
        } label: {
            Label("New Panel", systemImage: "plus")
        }
        .task { choices = await core.panelChoices("panel.creatable", ["workspaceId": workspaceId]) }
        .sheet(isPresented: $pickingSkill) {
            if let placement, let canvasId = canvasId(placement) {
                SkillPicker(workspaceId: workspaceId, target: .canvas(id: canvasId, center: placement.point ?? .zero))
            }
        }
    }

    /// The canvas the placement's canvas panel shows.
    private func canvasId(_ placement: Placement) -> String? {
        core.workspace(workspaceId)?.panels?.first { $0.id == placement.canvasPanelId }?.canvas?.id
    }

    private func add(_ choice: PanelChoice) {
        Task {
            guard let id = await core.createPanel(workspaceId, type: choice.type, at: placement) else { return }
            if let opened {
                opened(id)
            } else {
                navigate(PanelRoute(workspaceId: workspaceId, panelId: id))
            }
        }
    }
}

extension CoreHost {
    /// Creates a panel of `type` at `placement` (the dock without one); its
    /// id, or nil.
    func createPanel(_ workspaceId: String, type: String, at placement: Placement?) async -> String? {
        var params: [String: Any] = ["workspaceId": workspaceId, "type": type]
        if let placement { params["placement"] = placement.params }
        return (try? await call("panel.create", params, as: String?.self)) ?? nil
    }
}
