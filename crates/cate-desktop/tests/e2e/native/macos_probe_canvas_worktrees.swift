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
        let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_WORKTREE_TOOLBAR_CASE"]
        let fromPalette = mode == "palette-selection"
        try boundMessaging(app)
        func pressControl(_ label: String, activate: Bool = false) async throws {
            try await pressDesktopControl(label, app: app, pid: pid, until: deadline, activate: activate)
        }
        try await pressControl("Repository", activate: true)
        try await pressControl("Worktrees")
        try await selectRepositoryWorktree("fixture-integrate", app: app, pid: pid, until: deadline)
        if mode != "toolbar-selection" && !fromPalette {
            try await pressControl("Worktrees")
            try await selectRepositoryWorktree("fixture-conflict", app: app, pid: pid, until: deadline)
        }
        // The worktree button is on the canvas toolbar; adopting leaves the
        // Repository overlay shown.
        try await pressControl("Hide Repository")

        if !fromPalette {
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
        }
        if mode == "toolbar-selection" {
            try await verifyWorktreeToolbarSelection(app: app, pid: pid, workspace: workspace, report: report,
                                                     until: deadline)
            return
        }
        let ready = try JSONDecoder().decode(WorktreeToolbarFixture.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent()
            .appendingPathComponent("document.json")
        func snapshot() throws -> WorktreeToolbarFixture.Document {
            try JSONDecoder().decode(WorktreeToolbarFixture.self, from: Data(contentsOf: documentURL)).document
        }
        let beforeDocument = try snapshot()
        let before = try tabCount(app: app, pid: pid)
        let label = "New Terminal in fixture-integrate"
        let rows: [String]
        if fromPalette {
            try await pressShortcut(try layoutKeyCode(for: "k"), app: app, pid: pid, until: deadline)
            _ = try await desktopControl("Command palette", role: kAXWindowRole, app: app, pid: pid, until: deadline)
            for letter in label.lowercased() {
                let key: CGKeyCode = letter == " " ? 49 : try layoutKeyCode(for: letter)
                try await pressShortcut(key, flags: [], app: app, pid: pid, until: deadline)
            }
            let _: AXUIElement = try await waitFor(until: deadline, failure: "the palette did not select the linked checkout command") {
                guard let window = focusedWindow(app, pid: pid),
                      let row = try unique(in: window, pid: pid, role: kAXStaticTextRole, label: label),
                      attribute(row, kAXSelectedAttribute) as? Bool == true else { return nil }
                return row
            }
            rows = [label]
            try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        } else {
            rows = try await worktreeMenuRows(app: app, pid: pid, workspace: workspace, until: deadline)
            let pick = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            try press(pick.element, until: deadline, name: label)
        }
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
        let checkoutPath = workspace.deletingLastPathComponent().appendingPathComponent(checkout).path
        let opened = try await waitFor(until: deadline, failure: "the worktree menu did not durably bind exactly one new terminal on this Canvas") {
            let afterDocument = try snapshot()
            let new = afterDocument.panels.filter { beforeDocument.panels[$0.key] == nil }
            guard new.count == 1, let panel = new.first, panel.value.kind == "terminal",
                  let id = panel.value.worktree, let target = afterDocument.worktrees[id],
                  target.path == checkoutPath,
                  afterDocument.canvases.values.contains(where: { $0.contains(panel.key) }) else { return nil as String? }
            return panel.key
        }
        trace("the \(fromPalette ? "palette" : "worktree menu") durably bound terminal \(opened) to \(checkout) on this Canvas")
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
        } else if mode == "tab-switch" || mode == "tab-switch-hover-focus" {
            let worktreeSwitch: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(3))),
                failure: "the mounted worktree-bound Terminal tab did not expose a Worktree switch"
            ) {
                guard let window = focusedWindow(app, pid: pid) else {
                    throw ProbeError("the worktree-bound Terminal lost its native window")
                }
                guard let worktree = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Worktree") else {
                    return nil
                }
                var parent = ownedElement(worktree, kAXParentAttribute, pid: pid)
                for _ in 0..<12 {
                    guard let node = parent, !CFEqual(node, window) else { break }
                    if attribute(node, kAXRoleAttribute) as? String == kAXRadioButtonRole { return worktree }
                    parent = ownedElement(node, kAXParentAttribute, pid: pid)
                }
                return nil
            }
            if mode == "tab-switch-hover-focus" {
                try await verifyWorktreeTabSwitchHoverAndFocus(worktreeSwitch: worktreeSwitch, checkout: checkout, app: app,
                                                         pid: pid, report: report, until: deadline)
            } else {
                try press(worktreeSwitch, until: deadline, name: "Worktree")
                let pick = try await desktopControl("fixture-conflict", role: kAXMenuItemRole,
                                                    app: app, pid: pid, until: deadline)
                try press(pick.element, until: deadline, name: "Switch to fixture-conflict")
                let _: Bool = try await waitFor(until: deadline, failure: "the Worktree tab switch did not switch the same terminal's checkout") {
                    let document = try snapshot()
                    guard document.panels.count == beforeDocument.panels.count + 1,
                          let id = document.panels[opened]?.worktree, let target = document.worktrees[id],
                          URL(fileURLWithPath: target.path).lastPathComponent == "fixture-conflict" else { return nil }
                    return true
                }
            }
        }
        let windowID = ownedWindowIDs(pid: pid).first
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("native-canvas-worktrees.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(6))), desktop: true,
            expectedLabels: [], windowID: windowID
        )
        try MacOSWindowProbe.printJSON(CanvasWorktreesEvidence(
            worktreeRows: rows, primaryMarked: !fromPalette, tabsBefore: before, tabsAfter: after,
            terminalPanel: opened, terminalCheckout: checkout
        ))
    }

    private static func worktreeMenuRows(app: AXUIElement, pid: Int32, workspace: URL,
                                         until deadline: ContinuousClock.Instant) async throws -> [String] {
        let linkedLabels = ["New Terminal in fixture-integrate", "New Terminal in fixture-conflict"]
        var linkedRows: [AXUIElement] = []
        for label in linkedLabels {
            let row = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            linkedRows.append(row.element)
        }
        let primaryLabel = "New Terminal in \(workspace.lastPathComponent) (primary)"
        guard let window = focusedWindow(app, pid: pid),
              let primary = try unique(in: window, pid: pid, role: kAXMenuItemRole, label: primaryLabel, nodeBudget: 8192),
              let primaryBounds = screenBounds(primary),
              linkedRows.allSatisfy({ (screenBounds($0)?.minY ?? 0) > primaryBounds.minY }) else {
            throw ProbeError("the primary checkout did not precede the linked worktrees in the mounted menu")
        }
        return [primaryLabel] + linkedLabels
    }

    private static func verifyWorktreeToolbarSelection(app: AXUIElement, pid: Int32, workspace: URL, report: URL,
                                                       until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        let initialTabs = try tabCount(app: app, pid: pid)
        typealias Rows = (menu: AXUIElement, primary: AXUIElement, linked: AXUIElement)
        func descendants(_ root: AXUIElement) throws -> [AXUIElement] {
            var pending = [root]
            var nodes: [AXUIElement] = []
            while let element = pending.popLast() {
                guard owns(element, pid: pid), !nodes.contains(where: { CFEqual($0, element) }) else { continue }
                let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
                guard nodes.count + pending.count + children.count < 1024 else {
                    throw ProbeError("the Worktrees menu exceeded its Accessibility node budget")
                }
                nodes.append(element)
                pending.append(contentsOf: children)
            }
            return nodes
        }
        func rows() throws -> Rows? {
            guard let window = focusedWindow(app, pid: pid),
                  let menu = try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees") else { return nil }
            let selectable = try descendants(menu).filter { attribute($0, kAXSelectedAttribute) is Bool }
            let primary = selectable.filter {
                hasLabel($0, "fixture-main") || hasLabel($0, "\(workspace.lastPathComponent) (primary)")
            }
            let linked = selectable.filter { hasLabel($0, "fixture-integrate") }
            guard primary.count == 1, linked.count == 1 else { return nil }
            return (menu, primary[0], linked[0])
        }
        func expectSelection(_ primary: Bool, _ linked: Bool, failure: String) async throws -> Rows {
            try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: failure) {
                guard let rows = try rows(),
                      attribute(rows.primary, kAXSelectedAttribute) as? Bool == primary,
                      attribute(rows.linked, kAXSelectedAttribute) as? Bool == linked else { return nil }
                return rows
            }
        }
        func click(_ row: AXUIElement, flags: CGEventFlags = []) async throws {
            try DisplayState().requireInputSession()
            guard let bounds = screenBounds(row), CGPreflightPostEventAccess() else {
                throw ProbeError("the Worktrees row was unavailable for physical input")
            }
            let point = CGPoint(x: bounds.minX + bounds.width / 4, y: bounds.midY)
            let rowElements = try descendants(row)
            for kind in [CGEventType.leftMouseDown, .leftMouseUp] {
                var hit: AXUIElement?
                let front = NSWorkspace.shared.frontmostApplication
                guard front?.processIdentifier == pid else {
                    throw ProbeError("the Worktrees row lost the pointer to \(front?.localizedName ?? "no frontmost app")")
                }
                guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                      let hit, CFEqual(hit, row) || (
                          attribute(hit, kAXRoleAttribute) as? String == kAXStaticTextRole &&
                          rowElements.contains(where: { CFEqual($0, hit) })
                      ),
                      let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                          mouseCursorPosition: point, mouseButton: .left) else {
                    let role = hit.flatMap { attribute($0, kAXRoleAttribute) as? String } ?? "nothing"
                    let label = hit.flatMap { attribute($0, kAXDescriptionAttribute) as? String } ?? ""
                    throw ProbeError("the Worktrees row was no longer the owned pointer target: hit \(role) \(label)")
                }
                event.flags = flags
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.post(tap: .cghidEventTap)
                try await clock.sleep(for: .milliseconds(50))
            }
        }

        let initial = try await expectSelection(false, false,
            failure: "the mounted Worktrees menu did not expose unselected primary and linked checkout rows")
        try await click(initial.primary)
        let anchored = try await expectSelection(true, false,
            failure: "an ordinary click did not select only the primary checkout")
        try await click(anchored.linked, flags: .maskShift)
        let extended = try await expectSelection(true, true,
            failure: "Shift-click did not extend the mounted Worktrees row selection")

        let controls = try descendants(extended.menu)
        let enabledActions = controls.filter {
            let role = attribute($0, kAXRoleAttribute) as? String
            return (role == kAXButtonRole || role == kAXMenuItemRole) &&
                attribute($0, kAXEnabledAttribute) as? Bool != false
        }
        let actions = enabledActions.filter { hasLabel($0, "More actions") }
        guard actions.count == 2,
              try [extended.primary, extended.linked].allSatisfy({ row in
                  try descendants(row).contains { action in actions.contains(where: { CFEqual($0, action) }) }
              }),
              enabledActions.contains(where: { hasLabel($0, "Create new worktree…") }),
              !controls.contains(where: { element in
                  hasLabel(element, "Cancel") || attribute(element, kAXRoleAttribute) as? String == kAXCheckBoxRole
              }) else {
            throw ProbeError("Shift selection did not preserve the two row actions and creation without a checkbox or Cancel")
        }
        try await click(extended.linked)
        let replaced = try await expectSelection(false, true,
            failure: "an ordinary click did not replace the Worktrees selection with the linked checkout")
        try await click(replaced.linked)
        _ = try await expectSelection(false, false,
            failure: "a second ordinary click did not clear the linked checkout selection")
        guard try tabCount(app: app, pid: pid) == initialTabs else {
            throw ProbeError("selecting a Worktrees row changed the number of open panels")
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("native-worktree-toolbar-selection.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(5))), desktop: true,
            expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first
        )
    }

    private static func verifyWorktreeTabSwitchHoverAndFocus(worktreeSwitch: AXUIElement, checkout: String,
                                                       app: AXUIElement, pid: Int32, report: URL,
                                                       until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        guard let original = CGEvent(source: nil)?.location else {
            throw ProbeError("the Worktree tab-switch probe could not read the initial pointer location")
        }
        var lastPosition = original
        defer {
            if let current = CGEvent(source: nil)?.location,
               hypot(current.x - lastPosition.x, current.y - lastPosition.y) < 3 {
                _ = CGWarpMouseCursorPosition(original)
            }
        }
        func hover(_ element: AXUIElement) throws {
            try DisplayState().requireInputSession()
            guard let bounds = screenBounds(element) else {
                throw ProbeError("the Worktree tab-switch probe pointer target had no screen bounds")
            }
            let point = CGPoint(x: bounds.midX, y: bounds.midY)
            var hit: AXUIElement?
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  let hit, CFEqual(hit, element), CGPreflightPostEventAccess(),
                  CGWarpMouseCursorPosition(point) == .success,
                  let event = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                      mouseCursorPosition: point, mouseButton: .left) else {
                throw ProbeError("the Worktree tab-switch probe pointer target was not the owned visible control")
            }
            event.post(tap: .cghidEventTap)
            lastPosition = point
        }
        // A sidebar control away from the canvas parks the pointer.
        let canvas = try await desktopControl("Usage", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline)
        guard let switchBounds = screenBounds(worktreeSwitch), let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the Worktree tab-switch probe lost the mounted switch geometry")
        }
        // The highlight is on the terminal's node edge. Locate the body beneath
        // the switch so neither its own hover paint nor the live PTY is sampled.
        let body = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                     failure: "the Worktree switch had no terminal body beneath it") {
            var pending = [canvas.window]
            var candidates: [CGRect] = []
            var visited = 0
            while let element = pending.popLast() {
                visited += 1
                guard visited < 8192 else { throw ProbeError("the Canvas Accessibility tree exceeded its node budget") }
                guard owns(element, pid: pid) else { continue }
                if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                   hasLabel(element, "Focus terminal"), let bounds = screenBounds(element),
                   bounds.minX <= switchBounds.midX, bounds.maxX >= switchBounds.midX,
                   bounds.minY >= switchBounds.midY, bounds.minY - switchBounds.midY < 64 {
                    candidates.append(bounds)
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return candidates.min(by: { $0.minY < $1.minY })
        }
        var baseline: [SIMD3<Double>] = []
        func captureEdge(_ state: String, highlighted: Bool? = nil) async throws {
            trace("checking the Worktree switch terminal edge while \(state)")
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("native-worktree-tab-switch-\(state).png"),
                emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(5))),
                desktop: true, expectedLabels: [], windowID: windowID, pixelWitness: { image, frame in
                    let bitmap = NSBitmapImageRep(cgImage: image)
                    let scale = CGFloat(image.width) / frame.width
                    var samples: [SIMD3<Double>] = []
                    for y in [body.midY - 24, body.midY, body.midY + 24] {
                        for offset in 0...8 {
                            let x = Int((body.minX - CGFloat(offset) - frame.minX) * scale)
                            let row = Int((y - frame.minY) * scale)
                            guard x >= 0, x < image.width, row >= 0, row < image.height,
                                  let color = bitmap.colorAt(x: x, y: row)?.usingColorSpace(.deviceRGB) else {
                                throw ProbeError("the Worktree switch terminal edge was outside the owned window")
                            }
                            samples.append(SIMD3(Double(color.redComponent), Double(color.greenComponent),
                                                 Double(color.blueComponent)))
                        }
                    }
                    guard let highlighted else {
                        baseline = samples
                        return true
                    }
                    let changed = zip(baseline, samples).filter { before, after in
                        let delta = after - before
                        return max(abs(delta.x), abs(delta.y), abs(delta.z)) > 0.06
                    }.count
                    return highlighted ? changed >= 3 : changed == 0
                }
            )
        }

        try hover(canvas.element)
        try await captureEdge("idle")
        try hover(worktreeSwitch)
        try await captureEdge("hovered", highlighted: true)
        try await pressDesktopControl("Worktree", app: app, pid: pid, until: deadline)
        let focusLabel = "Focus “\(checkout)” on canvas"
        let focus = try await desktopControl(focusLabel, role: kAXMenuItemRole, app: app, pid: pid,
                                             until: deadline)
        try press(focus.element, until: deadline, name: focusLabel)
        try hover(canvas.element)
        try await captureEdge("focused", highlighted: true)
        try await pressDesktopControl("Worktree", app: app, pid: pid, until: deadline)
        let clear = try await desktopControl("Clear focus", role: kAXMenuItemRole, app: app, pid: pid,
                                             until: deadline)
        try press(clear.element, until: deadline, name: "Clear focus")
        try await captureEdge("cleared", highlighted: false)
        let currentSwitch = try await desktopControl("Worktree", role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline)
        try hover(currentSwitch.element)
        try await captureEdge("rehovered", highlighted: true)
        try hover(canvas.element)
        try await captureEdge("left", highlighted: false)
        trace("mounted Worktree switch highlighted \(checkout), focused it, and retired hover when the pointer left")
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
