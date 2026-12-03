import AppKit
import ApplicationServices
import Foundation

struct CanvasWorktreesEvidence: Encodable {
    let worktreeRows: [String]
    let primaryMarked: Bool
    let tabsBefore: Int
    let tabsAfter: Int
    let terminalPanel: String
    let terminalCheckout: String
}

private struct WorktreeToolbarFixture: Decodable {
    struct Engine: Decodable { let socket: String }
    struct Panel: Decodable { let kind: String; let worktree: String? }
    struct Checkout: Decodable { let path: String }
    struct Dock: Decodable {
        let panels: [String]?
        let children: [Dock]?
        func contains(_ panel: String) -> Bool {
            panels?.contains(panel) == true || children?.contains(where: { $0.contains(panel) }) == true
        }
    }
    struct Canvas: Decodable {
        struct Node: Decodable { let dock: Dock }
        let nodes: [String: Node]
        func contains(_ panel: String) -> Bool {
            nodes.values.contains { $0.dock.contains(panel) }
        }
    }
    struct Document: Decodable {
        let panels: [String: Panel]
        let worktrees: [String: Checkout]
        let canvases: [String: Canvas]
    }
    let document: Document
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// With two adopted worktrees, the canvas toolbar's worktree button
    /// lists the primary checkout and the ready worktrees (legacy
    /// `WorktreeToolbarMenu`); picking one
    /// opens a new terminal on the canvas in that checkout.
    static func verifyCanvasWorktrees(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(50))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        func pressControl(_ label: String, activate: Bool = false) async throws {
            try await pressDesktopControl(label, app: app, pid: pid, until: deadline, activate: activate)
        }
        try await pressControl("Repository", activate: true)
        try await pressControl("Worktrees")
        try await pressControl("Adopt Worktree fixture-integrate")
        try await pressControl("Adopt Worktree fixture-conflict")
        // The worktree button is on the canvas toolbar; adopting leaves the
        // Repository view shown.
        try await pressControl("Show Canvas")

        do {
            try await pressControl("New Terminal in Worktree", activate: true)
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("native-canvas-worktrees-missing.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: [],
                windowID: ownedWindowIDs(pid: pid).first
            )
            throw error
        }
        var rows: [String] = []
        var linkedRows: [AXUIElement] = []
        for name in ["fixture-integrate", "fixture-conflict"] {
            let label = "New Terminal in \(name)"
            let row = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            linkedRows.append(row.element)
            rows.append(label)
        }
        // The workspace folder is listed first as the primary checkout
        // (legacy `WorktreeToolbarMenu`), without a worktree record.
        let primaryLabel = "New Terminal in \(workspace.lastPathComponent) (primary)"
        let primaryRow = try focusedWindow(app, pid: pid).flatMap {
            try unique(in: $0, pid: pid, role: kAXMenuItemRole, label: primaryLabel, nodeBudget: 8192)
        }
        let primaryMarked = primaryRow != nil
        trace("canvas worktree rows \(rows); primary row present: \(primaryMarked)")
        guard primaryMarked else {
            throw ProbeError("the worktree menu has no \"\(primaryLabel)\" row")
        }
        guard let primaryRow, let primaryBounds = screenBounds(primaryRow),
              linkedRows.allSatisfy({ (screenBounds($0)?.minY ?? 0) > primaryBounds.minY }) else {
            throw ProbeError("the primary checkout did not precede the linked worktrees in the mounted menu")
        }
        rows.insert(primaryLabel, at: 0)

        let ready = try JSONDecoder().decode(WorktreeToolbarFixture.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent()
            .appendingPathComponent("document.json")
        func snapshot() throws -> WorktreeToolbarFixture.Document {
            try JSONDecoder().decode(WorktreeToolbarFixture.self, from: Data(contentsOf: documentURL)).document
        }
        let beforeDocument = try snapshot()
        let before = try tabCount(app: app, pid: pid)
        let pick = try await desktopControl("New Terminal in fixture-integrate", role: kAXMenuItemRole,
                                            app: app, pid: pid, until: deadline)
        try press(pick.element, until: deadline, name: "New Terminal in fixture-integrate")
        // A canvas with nodes asks where the terminal goes.
        if let spot = try? await desktopControl("Create new terminal at position 1", role: kAXButtonRole,
                                                app: app, pid: pid, until: deadline,
                                                maximumWait: .seconds(3)) {
            try press(spot.element, until: deadline, name: "Create new terminal at position 1")
        }
        let after: Int = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                                           failure: "the worktree pick did not add a terminal tab") {
            let count = try tabCount(app: app, pid: pid)
            return count == before + 1 ? count : nil
        }
        trace("the worktree pick added a terminal tab (\(before) -> \(after))")
        let checkout = "fixture-integrate"
        let opened = try await waitFor(until: deadline, failure: "the worktree menu did not durably bind exactly one new terminal on this Canvas") {
            let afterDocument = try snapshot()
            let new = afterDocument.panels.filter { beforeDocument.panels[$0.key] == nil }
            guard new.count == 1, let panel = new.first, panel.value.kind == "terminal",
                  let id = panel.value.worktree, let target = afterDocument.worktrees[id],
                  URL(fileURLWithPath: target.path).lastPathComponent == checkout,
                  afterDocument.canvases.values.contains(where: { $0.contains(panel.key) }) else { return nil as String? }
            return panel.key
        }
        trace("the worktree menu durably bound terminal \(opened) to \(checkout) on this Canvas")
        let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_WORKTREE_TOOLBAR_CASE"]
        if mode == "toolbar-count" {
            try await pressControl("New Terminal in Worktree")
            let label = "New Terminal in fixture-integrate (1 open panel)"
            let _: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(3))),
                failure: "the mounted Worktrees menu did not display the linked checkout's open panel count"
            ) {
                guard let window = focusedWindow(app, pid: pid) else {
                    throw ProbeError("the Worktrees menu lost its native window")
                }
                return try unique(in: window, pid: pid, role: kAXMenuItemRole, label: label)
            }
        } else if mode == "pill-switch" {
            let pill: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(3))),
                failure: "the mounted worktree-bound Terminal did not expose a Worktree pill"
            ) {
                guard let window = focusedWindow(app, pid: pid) else {
                    throw ProbeError("the worktree-bound Terminal lost its native window")
                }
                return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Worktree")
            }
            try press(pill, until: deadline, name: "Worktree")
            let pick = try await desktopControl("fixture-conflict", role: kAXMenuItemRole,
                                                app: app, pid: pid, until: deadline)
            try press(pick.element, until: deadline, name: "Switch to fixture-conflict")
            let _: Bool = try await waitFor(until: deadline, failure: "the Worktree pill did not switch the same terminal's checkout") {
                let document = try snapshot()
                guard document.panels.count == beforeDocument.panels.count + 1,
                      let id = document.panels[opened]?.worktree, let target = document.worktrees[id],
                      URL(fileURLWithPath: target.path).lastPathComponent == "fixture-conflict" else { return nil }
                return true
            }
        }
        let windowID = ownedWindowIDs(pid: pid).first
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("native-canvas-worktrees.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(6))), desktop: true,
            expectedLabels: [], windowID: windowID
        )
        try MacOSWindowProbe.printJSON(CanvasWorktreesEvidence(
            worktreeRows: rows, primaryMarked: primaryMarked, tabsBefore: before, tabsAfter: after,
            terminalPanel: opened, terminalCheckout: checkout
        ))
    }

    /// Tabs (radio buttons) in the focused Cate window.
    private static func tabCount(app: AXUIElement, pid: Int32) throws -> Int {
        guard let window = focusedWindow(app, pid: pid) else { return -1 }
        var pending = [window]
        var visited = 0
        var count = 0
        while let element = pending.popLast() {
            visited += 1
            guard visited < 8192 else { throw ProbeError("the canvas Accessibility tree exceeded its node budget") }
            if attribute(element, kAXRoleAttribute) as? String == kAXRadioButtonRole { count += 1 }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return count
    }
}
