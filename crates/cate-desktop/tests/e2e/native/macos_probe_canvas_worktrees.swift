import AppKit
import ApplicationServices
import Foundation

struct CanvasWorktreesEvidence: Encodable {
    let worktreeRows: [String]
    let primaryMarked: Bool
    let tabsBefore: Int
    let tabsAfter: Int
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
        for name in ["fixture-integrate", "fixture-conflict"] {
            let label = "New Terminal in \(name)"
            _ = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            rows.append(label)
        }
        // The workspace folder is listed first as the primary checkout
        // (legacy `WorktreeToolbarMenu`), without a worktree record.
        let primaryLabel = "New Terminal in \(workspace.lastPathComponent) (primary)"
        let primaryMarked = try focusedWindow(app, pid: pid).flatMap {
            try unique(in: $0, pid: pid, role: kAXMenuItemRole, label: primaryLabel, nodeBudget: 8192)
        } != nil
        trace("canvas worktree rows \(rows); primary row present: \(primaryMarked)")
        guard primaryMarked else {
            throw ProbeError("the worktree menu has no \"\(primaryLabel)\" row")
        }
        rows.insert(primaryLabel, at: 0)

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
        let windowID = ownedWindowIDs(pid: pid).first
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("native-canvas-worktrees.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(6))), desktop: true,
            expectedLabels: [], windowID: windowID
        )
        try MacOSWindowProbe.printJSON(CanvasWorktreesEvidence(
            worktreeRows: rows, primaryMarked: primaryMarked, tabsBefore: before, tabsAfter: after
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
