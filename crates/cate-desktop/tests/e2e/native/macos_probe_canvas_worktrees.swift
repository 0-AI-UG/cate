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
    struct Checkout: Decodable { let path: String; let status: String? }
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
        let app = AXUIElementCreateApplication(pid)
        let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_WORKTREE_TOOLBAR_CASE"]
        let deadline = clock.now.advanced(by: .seconds(mode == "repository-worktree-discard-work" ? 100 : 50))
        if let mode, mode.hasPrefix("repository-") {
            try await verifyRound6Repository(mode, app: app, pid: pid, report: report,
                                             workspace: workspace, until: deadline)
            return
        }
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
        } else if mode == "tab-switch" || mode == "tab-switch-hover-focus" || mode == "toolbar-row-focus" {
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
            if mode == "tab-switch-hover-focus" || mode == "toolbar-row-focus" {
                try await verifyWorktreeTabSwitchHoverAndFocus(
                    worktreeSwitch: worktreeSwitch, checkout: checkout, app: app, pid: pid, report: report,
                    until: deadline, viaToolbarRow: mode == "toolbar-row-focus")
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
                                                       until deadline: ContinuousClock.Instant,
                                                       viaToolbarRow: Bool) async throws {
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
        if viaToolbarRow {
            try await pressDesktopControl("New Terminal in Worktree", app: app, pid: pid, until: deadline)
            let row = try await desktopControl(checkout, role: kAXGroupRole, app: app, pid: pid, until: deadline)
            try clickRepositoryFixture(row.element, pid: pid, horizontalFraction: 0.25)
            try hover(canvas.element)
            try await captureEdge("toolbar-row-focused", highlighted: true)
            try await pressDesktopControl("Worktree", app: app, pid: pid, until: deadline)
            let clear = try await desktopControl("Clear focus", role: kAXMenuItemRole, app: app, pid: pid,
                                                 until: deadline)
            try press(clear.element, until: deadline, name: "Clear row focus")
            try await captureEdge("toolbar-row-cleared", highlighted: false)
            return
        }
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

@available(macOS 14.0, *)
extension MacOSProbeInput {
    private static func clickRepositoryFixture(_ element: AXUIElement, pid: Int32,
                                               horizontalFraction: CGFloat = 0.5) throws {
        try DisplayState().requireInputSession()
        guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let bounds = screenBounds(element), !bounds.isEmpty else {
            throw ProbeError("the repository fixture did not own the pointer target")
        }
        let point = CGPoint(x: bounds.minX + bounds.width * horizontalFraction, y: bounds.midY)
        guard let window = windowAt(point), ownedWindowIDs(pid: pid).contains(window) else {
            throw ProbeError("the repository pointer was outside its owned window")
        }
        var hit: AXUIElement?
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(point.x), Float(point.y),
                                               &hit) == .success, let hit else {
            throw ProbeError("the repository pointer had no Accessibility target")
        }
        var owner: AXUIElement? = hit
        for _ in 0..<12 {
            if let current = owner, CFEqual(current, element) {
                for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
                    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                          windowAt(point) == window,
                          let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                              mouseCursorPosition: point, mouseButton: .left) else {
                        throw ProbeError("could not create fixture mouse input")
                    }
                    event.setIntegerValueField(.mouseEventClickState, value: 1)
                    event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(window))
                    event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(window))
                    event.post(tap: .cghidEventTap)
                }
                return
            }
            owner = owner.flatMap { ownedElement($0, kAXParentAttribute, pid: pid) }
        }
        throw ProbeError("the repository pointer was outside its intended control")
    }

    private static func verifyRound6Repository(
        _ mode: String, app: AXUIElement, pid: Int32, report: URL, workspace: URL,
        until deadline: ContinuousClock.Instant
    ) async throws {
        try boundMessaging(app)
        let root = workspace.deletingLastPathComponent()
        let files = FileManager.default
        let ready = try JSONDecoder().decode(WorktreeToolbarFixture.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent()
            .appendingPathComponent("document.json")

        func snapshot() throws -> WorktreeToolbarFixture.Document {
            try JSONDecoder().decode(WorktreeToolbarFixture.self, from: Data(contentsOf: documentURL)).document
        }
        func button(_ label: String, activate: Bool = false) async throws {
            try await pressDesktopControl(label, app: app, pid: pid, until: deadline, activate: activate)
        }
        func git(_ args: [String], in checkout: URL? = nil) async throws -> Data {
            try await indexOutput(args, checkout: checkout ?? workspace, until: deadline)
        }
        func awaitGit(_ failure: String, _ match: () async throws -> Bool) async throws {
            let clock = ContinuousClock()
            while clock.now < deadline {
                if try await match() { return }
                try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(100))))
            }
            throw ProbeError(failure)
        }
        func choose(_ label: String, role: String, keyboard: Bool) async throws {
            let item = try await desktopControl(label, role: role, app: app, pid: pid, until: deadline, activate: true)
            if !keyboard {
                try clickRepositoryFixture(item.element, pid: pid)
                return
            }
            func liveFocus() throws -> (element: AXUIElement?, atTarget: Bool)? {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, item.window),
                      let menu = try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees"),
                      let target = try unique(in: menu, pid: pid, role: role, label: label) else { return nil }
                let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                return (focused, focused.map { CFEqual($0, target) } == true
                    || attribute(target, kAXFocusedAttribute) as? Bool == true)
            }
            func describe(_ element: AXUIElement?) -> String {
                guard let element else { return "none" }
                let role = attribute(element, kAXRoleAttribute) as? String ?? "unknown role"
                let label = [kAXTitleAttribute, kAXDescriptionAttribute]
                    .compactMap { attribute(element, $0) as? String }.first { !$0.isEmpty } ?? "unlabeled"
                return "\(role) \(label)"
            }
            // Create follows the checkout rows and precedes only missing-checkout cleanup.
            let modifiers: CGEventFlags = label == "Create new worktree…" ? .maskShift : []
            let clock = ContinuousClock()
            let limit = min(deadline, clock.now.advanced(by: .seconds(6)))
            var visited: [AXUIElement] = []
            var observed: [String] = []
            guard var focus = try liveFocus() else { throw ProbeError("Worktrees closed before focusing \(label)") }
            while clock.now < limit {
                observed.append(describe(focus.element))
                if focus.atTarget {
                    try await pressShortcut(49, flags: [], app: app, pid: pid, until: deadline)
                    return
                }
                if let element = focus.element {
                    if visited.contains(where: { CFEqual($0, element) }) { break }
                    visited.append(element)
                }
                let previous = focus.element
                try await pressShortcut(48, flags: modifiers, app: app, pid: pid, until: limit)
                do {
                    focus = try await waitFor(
                        until: min(limit, clock.now.advanced(by: .milliseconds(750))),
                        failure: "keyboard focus did not move within Worktrees while looking for \(label)"
                    ) {
                        guard let next = try liveFocus() else { throw ProbeError("Worktrees closed while looking for \(label)") }
                        if next.atTarget { return next }
                        guard let element = next.element, previous.map({ !CFEqual($0, element) }) ?? true else { return nil }
                        return next
                    }
                } catch {
                    trace("Worktrees focus while looking for \(label): \(observed.joined(separator: " → "))")
                    throw error
                }
            }
            trace("Worktrees focus while looking for \(label): \(observed.joined(separator: " → "))")
            throw ProbeError("keyboard navigation could not focus \(label)")
        }
        func type(_ text: String) async throws {
            for char in text {
                let key = try layoutKeyCode(for: char)
                try await pressShortcut(key, flags: [], app: app, pid: pid, until: deadline)
            }
        }
        func openWorktrees(keyboard: Bool = false) async throws {
            if let window = focusedWindow(app, pid: pid),
               try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees") != nil { return }
            if keyboard {
                try await pressShortcut(try layoutKeyCode(for: "w"), flags: [.maskCommand, .maskAlternate],
                                        app: app, pid: pid, until: deadline)
            } else {
                try await choose("New Terminal in Worktree", role: kAXButtonRole, keyboard: false)
            }
        }
        func closeWorktrees() async throws {
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees") != nil else { return }
            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "the probe did not close the old Worktrees menu") {
                guard let current = focusedWindow(app, pid: pid), CFEqual(current, window),
                      try unique(in: current, pid: pid, role: kAXMenuRole, label: "Worktrees") == nil else { return nil }
                return true
            }
        }
        func create(pull: Bool, keyboard: Bool, name: String) async throws -> String {
            try await openWorktrees(keyboard: keyboard)
            try await choose("Create new worktree…", role: kAXButtonRole, keyboard: keyboard)
            if !pull {
                let field = try await desktopControl("What are you working on?", role: kAXTextFieldRole,
                                                     app: app, pid: pid, until: deadline)
                if keyboard {
                    guard let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                          CFEqual(focused, field.element) else {
                        throw ProbeError("the Worktrees name field did not have initial keyboard focus")
                    }
                    try await type(name)
                } else {
                    try await replaceDesktopText("What are you working on?", role: kAXTextFieldRole,
                                                 from: "", to: name, app: app, pid: pid, until: deadline)
                }
                do {
                    _ = try await desktopControl("What are you working on?", role: kAXTextFieldRole,
                                                 app: app, pid: pid, until: deadline, expectedValue: name)
                } catch {
                    let value = attribute(field.element, kAXValueAttribute) as? String ?? "unavailable"
                    trace("Worktrees name after typing: \(String(reflecting: value))")
                    throw error
                }
            }
            try await choose("based on fixture-main", role: kAXButtonRole, keyboard: keyboard)
            let label = pull ? "#42 Fixture pull request" : "fixture-topic"
            let filter = try await desktopControl("Filter branches and pull requests", role: kAXTextFieldRole,
                                                   app: app, pid: pid, until: deadline)
            if keyboard {
                guard let actual = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                      CFEqual(actual, filter.element) else {
                    throw ProbeError("keyboard opening did not focus the worktree filter")
                }
                try await type(pull ? "fixture pull" : "fixture-topic")
                _ = try await desktopControl(label, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
                try await pressShortcut(125, flags: [], app: app, pid: pid, until: deadline)
                try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
            } else {
                try await choose(label, role: kAXStaticTextRole, keyboard: false)
            }
            _ = try await desktopControl(pull ? "reviewing #42 fixture-pr" : "based on fixture-topic",
                                         role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try await choose(pull ? "Check out pull request" : "Start", role: kAXButtonRole, keyboard: keyboard)
            let expected = pull ? "pr-42-fixture-pr" : name
            let key: String = try await waitFor(until: deadline, failure: "no persisted checkout for \(expected)") {
                if let window = focusedWindow(app, pid: pid),
                   let dialog = messageDialog(in: window, pid: pid, offering: ["OK"]) {
                    let title = attribute(dialog, kAXTitleAttribute) as? String ?? "untitled"
                    throw ProbeError("checkout creation opened an in-app error dialog: \(title)")
                }
                return try snapshot().worktrees.first {
                    URL(fileURLWithPath: $0.value.path).lastPathComponent == expected
                        && files.fileExists(atPath: $0.value.path + "/topic.txt")
                }?.key
            }
            guard let checkout = try snapshot().worktrees[key],
                  try Data(contentsOf: URL(fileURLWithPath: checkout.path).appendingPathComponent("topic.txt"))
                    == Data("TOPIC\n".utf8) else {
                throw ProbeError("the checkout did not start at the requested fixture base")
            }
            let head = try await git(["rev-parse", "HEAD"], in: URL(fileURLWithPath: checkout.path))
            let base = try await git(["rev-parse", "fixture-topic"])
            guard head == base else { throw ProbeError("the chosen base produced the wrong commit") }
            return key
        }
        func worktreeRow(_ label: String) async throws -> AXUIElement {
            try await desktopControl(label, role: kAXGroupRole, app: app, pid: pid, until: deadline).element
        }
        func more(_ label: String) async throws {
            let row = try await worktreeRow(label)
            guard let control = try unique(in: row, pid: pid, role: kAXButtonRole, label: "More actions") else {
                throw ProbeError("the fixture worktree row did not expose More actions")
            }
            try clickRepositoryFixture(control, pid: pid)
        }

        trace("Round 6 repository fixture: \(mode)")
        switch mode {
        case "repository-hook-responsiveness":
            let clock = ContinuousClock()
            let worktree = "fixture-hook"
            let exclude = workspace.appendingPathComponent(".git/info/exclude")
            try files.createDirectory(at: exclude.deletingLastPathComponent(), withIntermediateDirectories: true)
            let existingExcludes = (try? Data(contentsOf: exclude)) ?? Data()
            try (existingExcludes + Data("\n/.cate/\n".utf8)).write(to: exclude)
            _ = try await create(pull: false, keyboard: false, name: worktree)
            let primary = try await git(["rev-parse", "HEAD"])
            let topic = try await git(["rev-parse", worktree])
            let release = root.appendingPathComponent("release-merge-hook")
            defer { try? Data().write(to: release) }
            let hookPID = root.appendingPathComponent("merge-hook.pid")
            let hook = root.appendingPathComponent("fixture-hooks/pre-merge-commit")
            try files.createDirectory(at: hook.deletingLastPathComponent(), withIntermediateDirectories: true)
            _ = try await git(["config", "--local", "core.hooksPath", hook.deletingLastPathComponent().path])
            func shellPath(_ path: URL) -> String {
                "'" + path.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
            }
            try Data("""
                #!/bin/sh
                printf '%s\\n' "$$" > \(shellPath(hookPID))
                for step in $(/usr/bin/jot 600); do
                  [ ! -f \(shellPath(release)) ] || exit 0
                  /bin/sleep 0.1
                done
                exit 1
                """.utf8).write(to: hook, options: .withoutOverwriting)
            try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: hook.path)
            for command in ["hookready", "hookfirst"] {
                let script = root.appendingPathComponent("fixture-bin/\(command)")
                try Data("#!/bin/sh\nprintf '%s\\n' \"$PPID\" > \"$HOME/\(command).pid\"\n".utf8)
                    .write(to: script, options: .withoutOverwriting)
                try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)
            }
            func receipt(_ name: String, at file: URL) async throws -> Int32 {
                try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                  failure: "no live PID receipt for \(name)") {
                    guard let text = try? String(contentsOf: file, encoding: .utf8),
                          let process = Int32(text.trimmingCharacters(in: .whitespacesAndNewlines)),
                          process > 1, kill(process, 0) == 0 else { return nil }
                    return process
                }
            }
            func terminalCommand(_ name: String) async throws -> Int32 {
                try await type(name)
                try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
                return try await receipt(name, at: root.appendingPathComponent("\(name).pid"))
            }
            func addPrimaryPanel(_ label: String, kind: String) async throws {
                if let window = focusedWindow(app, pid: pid),
                   try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees") != nil {
                    try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
                }
                try await button(label)
                if let primary = try? await desktopControl("fixture-main (primary)", role: kAXMenuItemRole,
                                                           app: app, pid: pid, until: deadline,
                                                           maximumWait: .seconds(2)) {
                    try clickRepositoryFixture(primary.element, pid: pid)
                }
                if let placement = try? await desktopControl("Create new \(kind) at position 1", role: kAXButtonRole,
                                                             app: app, pid: pid, until: deadline,
                                                             maximumWait: .seconds(2)) {
                    try press(placement.element, until: deadline, name: "Place \(kind) in the primary workspace")
                }
            }
            func addTerminal() async throws {
                let before = try snapshot().panels
                try await addPrimaryPanel("Add Terminal", kind: "terminal")
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                                failure: "the workspace did not add a Terminal") {
                    try snapshot().panels.contains { id, panel in
                        before[id] == nil && panel.kind == "terminal" && panel.worktree == nil
                    } ? true : nil
                }
            }
            try await addTerminal()
            try await button("Focus terminal")
            let first = try await terminalCommand("hookready")
            guard try await git(["status", "--porcelain"]).isEmpty else {
                throw ProbeError("the primary fixture was dirty before requesting Merge")
            }
            try await openWorktrees()
            try await more(worktree)
            let merge: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the linked worktree's actions did not expose a Merge destination"
            ) {
                guard let window = focusedWindow(app, pid: pid),
                      let menu = try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktree Actions")
                else { return nil }
                return elements(menu, kAXChildrenAttribute).first { item in
                    owns(item, pid: pid) && attribute(item, kAXRoleAttribute) as? String == kAXMenuItemRole
                        && [kAXTitleAttribute, kAXDescriptionAttribute].contains {
                            (attribute(item, $0) as? String)?.hasPrefix("Merge into ") == true
                        }
                }
            }
            try clickRepositoryFixture(merge, pid: pid)
            let confirm: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "Merge did not ask for confirmation"
            ) {
                guard let window = focusedWindow(app, pid: pid),
                      let menu = try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees")
                else { return nil }
                return try unique(in: menu, pid: pid, role: kAXButtonRole, label: "Merge")
            }
            try press(confirm, until: deadline, name: "Confirm the fixture merge")
            let waitingHook: Int32
            do {
                waitingHook = try await receipt("the merge hook", at: hookPID)
            } catch {
                let head = (try? await git(["rev-parse", "HEAD"])).map { String(decoding: $0, as: UTF8.self) }
                let status = (try? await git(["status", "--short"])).map { String(decoding: $0, as: UTF8.self) }
                trace("merge hook did not wait. Current HEAD \(head ?? "unreadable"), "
                      + "expected original \(String(decoding: primary, as: UTF8.self)), status \(status ?? "unreadable").")
                try? await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("merge-hook-start.png"), emitSummary: false,
                    until: min(deadline, clock.now.advanced(by: .seconds(3))), desktop: true,
                    expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first
                )
                throw error
            }
            trace("the Worktrees menu started the pre-merge-commit hook, PID \(waitingHook)")

            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
            let firstFocus = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try press(firstFocus.element, until: deadline, name: "Focus the original Terminal")
            guard try await terminalCommand("hookfirst") == first else {
                throw ProbeError("terminal input did not reach the shell that was already open")
            }
            trace("the existing shell received input while the merge hook waited")
            try await addTerminal()
            trace("the workspace opened a second Terminal while the merge hook waited")

            try await addPrimaryPanel("Add Files Panel", kind: "files")
            try await button("shared.txt")
            let edited = "SAVED WHILE THE MERGE HOOK WAITED\n"
            try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: "PRIMARY\n", to: edited,
                                         app: app, pid: pid, until: deadline)
            try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
            try await pressShortcut(try layoutKeyCode(for: "s"), app: app, pid: pid, until: deadline)
            let file = workspace.appendingPathComponent("shared.txt")
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                            failure: "Command-S did not save while the hook was waiting") {
                (try? Data(contentsOf: file)) == Data(edited.utf8) ? true : nil
            }
            guard kill(waitingHook, 0) == 0, try await git(["rev-parse", "HEAD"]) == primary else {
                throw ProbeError("the merge hook must still be waiting after both terminals and the save")
            }
            trace("Command-S wrote the exact text while the original merge hook still waited")
            try Data().write(to: release, options: .withoutOverwriting)
            try await awaitGit("the released merge did not finish with both expected parents") {
                guard try await git(["rev-parse", "HEAD"]) != primary else { return false }
                return try await git(["rev-parse", "HEAD^1", "HEAD^2"]) == primary + topic
            }
            guard try Data(contentsOf: file) == Data(edited.utf8) else {
                throw ProbeError("the completed merge overwrote the Editor save")
            }
            trace("the released merge recorded both parents and kept the Editor save")
        case "repository-conflict":
            let parent = try await git(["rev-parse", "HEAD"])
            let other = try await git(["rev-parse", "fixture-conflicting"])
            try await button("Repository", activate: true)
            try await button("Branches")
            try await button("Pull")
            let file = workspace.appendingPathComponent("shared.txt")
            let mergeHead = workspace.appendingPathComponent(".git/MERGE_HEAD")
            let _: Bool = try await waitFor(until: deadline, failure: "Pull did not reach a real merge conflict") {
                guard (try? Data(contentsOf: mergeHead)) == other,
                      (try? String(contentsOf: file, encoding: .utf8))?.contains("<<<<<<<") == true else { return nil }
                return true
            }
            guard try await git(["ls-files", "-u", "--", "shared.txt"]).isEmpty == false else {
                throw ProbeError("the conflict had no unresolved index entries")
            }
            try await button("Working Tree")
            _ = try await desktopControl("Conflict", role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
            let resolution = Data("RESOLVED THROUGH SOURCE CONTROL\n".utf8)
            try resolution.write(to: file)
            try await button("shared.txt")
            try await button("Stage shared.txt")
            try await awaitGit("Stage did not clear the merge index entries") {
                guard try await git(["ls-files", "-u", "--", "shared.txt"]).isEmpty else { return false }
                return try await git(["show", ":shared.txt"]) == resolution
            }
            try await button("Staged")
            let message = "Resolve fixture merge"
            try await replaceDesktopText("Commit message", role: kAXTextAreaRole, from: "", to: message,
                                         app: app, pid: pid, until: deadline)
            try await button("Commit")
            let _: Bool = try await waitFor(until: deadline, failure: "Commit did not finish the merge") {
                files.fileExists(atPath: mergeHead.path) ? nil : true
            }
            guard try await git(["rev-parse", "HEAD^1"]) == parent,
                  try await git(["rev-parse", "HEAD^2"]) == other,
                  try await git(["show", "HEAD:shared.txt"]) == resolution,
                  try await git(["log", "-1", "--format=%s"]) == Data((message + "\n").utf8) else {
                throw ProbeError("the merge commit did not record both parents and the exact resolution")
            }
        case "repository-discard":
            try await button("Repository", activate: true)
            try await button("Working Tree")
            let baseline = try await git(["show", "HEAD:shared.txt"])
            let index = try await git(["ls-files", "--stage"])
            for name in ["shared.txt", "untracked.txt"] {
                try await button(name)
                try await button("Discard \(name)")
                try await button("Confirm Discard \(name)")
                let _: Bool = try await waitFor(until: deadline, failure: "Discard did not apply to \(name)") {
                    let file = workspace.appendingPathComponent(name)
                    return (name == "shared.txt" ? (try? Data(contentsOf: file)) == baseline
                                                : !files.fileExists(atPath: file.path)) ? true : nil
                }
            }
            let trash = root.appendingPathComponent(".Trash/untracked.txt")
            let _: Bool = try await waitFor(until: deadline, failure: "the untracked file did not reach fixture trash") {
                (try? Data(contentsOf: trash)) == Data("DISCARD UNTRACKED\n".utf8) ? true : nil
            }
            guard try await git(["ls-files", "--stage"]) == index else {
                throw ProbeError("Discard changed the index or the untracked file did not reach the injected trash")
            }
        case "repository-create-form-ax":
            try await openWorktrees(keyboard: true)
            try await choose("Create new worktree…", role: kAXButtonRole, keyboard: true)
            let name = try await desktopControl("What are you working on?", role: kAXTextFieldRole,
                                                app: app, pid: pid, until: deadline)
            let clock = ContinuousClock()
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the application's AXFocusedUIElement did not identify the Worktrees name field"
            ) {
                ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                    .map { CFEqual($0, name.element) } == true ? true : nil
            }
            try await pressShortcut(48, flags: [], app: app, pid: pid, until: deadline)
            var seenRole = "none"
            var seenLabel = "none"
            do {
                let next: String = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    failure: "Tab did not move the application's AXFocusedUIElement to a Worktrees form button"
                ) {
                    let actual = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                    seenRole = actual.flatMap { attribute($0, kAXRoleAttribute) as? String } ?? "none"
                    seenLabel = actual.flatMap { element in
                        [kAXTitleAttribute, kAXDescriptionAttribute]
                            .compactMap { attribute(element, $0) as? String }.first { !$0.isEmpty }
                    } ?? "none"
                    guard let actual, let window = focusedWindow(app, pid: pid), CFEqual(window, name.window),
                          let form = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Create new worktree")
                    else { return nil }
                    for label in ["Cancel", "Start", "based on fixture-main", "based on HEAD"] {
                        if let button = try unique(in: form, pid: pid, role: kAXButtonRole, label: label),
                           attribute(button, kAXEnabledAttribute) as? Bool == true, CFEqual(actual, button) {
                            return label
                        }
                    }
                    return nil
                }
                trace("Worktrees form AXFocusedUIElement after Tab: AXButton \(next)")
            } catch {
                trace("Worktrees form AXFocusedUIElement after Tab: \(seenRole), \(seenLabel)")
                throw error
            }
        case "repository-branch-mouse", "repository-branch-keys", "repository-pr-mouse", "repository-pr-keys":
            _ = try await create(pull: mode.hasPrefix("repository-pr-"), keyboard: mode.hasSuffix("-keys"),
                                 name: "fixture-start")
        case "repository-init":
            guard !files.fileExists(atPath: workspace.appendingPathComponent(".git").path) else {
                throw ProbeError("Initialize Git fixture already has a repository")
            }
            try await openWorktrees()
            try await button("Initialize git repository")
            try await awaitGit("Initialize Git did not create a repository") {
                (try? await git(["rev-parse", "--is-inside-work-tree"])) == Data("true\n".utf8)
            }
        case "repository-worktree-actions", "repository-worktree-discard", "repository-missing", "repository-files":
            let id = try await create(pull: false, keyboard: false, name: "fixture-managed")
            guard let record = try snapshot().worktrees[id] else { throw ProbeError("the managed checkout disappeared") }
            let checkout = URL(fileURLWithPath: record.path)
            if mode == "repository-missing" {
                try await closeWorktrees()
                let moved = root.appendingPathComponent("moved-fixture-checkout")
                try files.moveItem(at: checkout, to: moved)
                _ = try await git(["worktree", "prune", "--expire=now"])
                let listing = try await git(["worktree", "list", "--porcelain"])
                guard !String(decoding: listing, as: UTF8.self).contains(checkout.path) else {
                    throw ProbeError("Git still listed the moved fixture checkout")
                }
                try await openWorktrees()
                try await button("Remove missing worktrees")
                let _: Bool = try await waitFor(until: deadline, failure: "missing worktree record was not removed") {
                    try snapshot().worktrees[id] == nil ? true : nil
                }
                guard try Data(contentsOf: moved.appendingPathComponent("topic.txt")) == Data("TOPIC\n".utf8),
                      try await !git(["branch", "--list", "fixture-managed"]).isEmpty else {
                    throw ProbeError("missing-worktree cleanup changed the moved checkout or its branch")
                }
            } else if mode == "repository-files" {
                if let window = focusedWindow(app, pid: pid),
                   try unique(in: window, pid: pid, role: kAXMenuRole, label: "Worktrees") != nil {
                    try await button("New Terminal in Worktree")
                }
                let original = try snapshot().panels
                try await button("Add Files Panel", activate: true)
                if let primary = try? await desktopControl("fixture-main (primary)", role: kAXMenuItemRole,
                                                           app: app, pid: pid, until: deadline,
                                                           maximumWait: .seconds(2)) {
                    try clickRepositoryFixture(primary.element, pid: pid)
                }
                if let placement = try? await desktopControl("Create new files at position 1", role: kAXButtonRole,
                                                             app: app, pid: pid, until: deadline,
                                                             maximumWait: .seconds(2)) {
                    try press(placement.element, until: deadline, name: "Place Files")
                }
                let panel: String = try await waitFor(until: deadline, failure: "Files panel was not created") {
                    try snapshot().panels.first { $0.value.kind == "editor" && original[$0.key] == nil }?.key
                }
                try await button("shared.txt")
                _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                             until: deadline, expectedValue: "PRIMARY\n")
                let panels = try snapshot().panels
                guard panels[panel]?.worktree == nil,
                      panels.values.filter({ ["editor", "terminal", "review"].contains($0.kind) }).count == 1 else {
                    throw ProbeError("the Files fixture did not have one switchable panel in the primary checkout")
                }
                let switcher = try await desktopControl("Worktree", role: kAXButtonRole, app: app, pid: pid,
                                                        until: deadline)
                try press(switcher.element, until: deadline, name: "Open the Files tab Worktree control")
                let row = try await desktopControl("fixture-managed", role: kAXMenuItemRole,
                                                   app: app, pid: pid, until: deadline)
                try press(row.element, until: deadline, name: "Switch Files to fixture-managed")
                let _: Bool = try await waitFor(until: deadline, failure: "Files tab did not switch in place") {
                    let document = try snapshot()
                    return document.panels[panel]?.worktree == id && document.panels.count == panels.count ? true : nil
                }
                _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                             until: deadline, expectedValue: "BASE\n")
            } else if mode == "repository-worktree-actions" {
                try Data("fixture change\n".utf8).write(to: checkout.appendingPathComponent("changed.txt"))
                try await closeWorktrees()
                try await openWorktrees()
                let clock = ContinuousClock()
                let expected = ["1 unsaved change", "#42 open"]
                try await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("worktree-row-report.png"), emitSummary: false,
                    until: min(deadline, clock.now.advanced(by: .seconds(10))), desktop: true,
                    expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first,
                    pixelWitness: { image, frame in
                        guard let window = focusedWindow(app, pid: pid),
                              let row = try unique(in: window, pid: pid, role: kAXGroupRole, label: "fixture-managed"),
                              let bounds = screenBounds(row), frame.contains(bounds) else { return false }
                        let scale = CGFloat(image.width) / frame.width
                        let region = CGRect(x: (bounds.minX - frame.minX) * scale, y: (bounds.minY - frame.minY) * scale,
                                            width: bounds.width * scale, height: bounds.height * scale)
                        guard let raster = image.cropping(to: region.integral) else { return false }
                        return try Set(MacOSWindowProbe.desktopLabels(in: raster, expected: expected,
                                                                     matchWords: false, textRegion: nil)) == Set(expected)
                    }
                )
                try await more("fixture-managed")
                let publish = try await desktopControl("Publish branch", role: kAXMenuItemRole,
                                                       app: app, pid: pid, until: deadline)
                try clickRepositoryFixture(publish.element, pid: pid)
                let head = try await git(["rev-parse", "HEAD"], in: checkout)
                try await awaitGit("Publish did not update the private bare remote") {
                    let remote = root.appendingPathComponent("fixture-origin.git")
                    return (try? await git(["rev-parse", "refs/heads/fixture-managed"], in: remote)) == head
                }
            } else {
                try await openWorktrees()
                let createTerminal = try await desktopControl("New Terminal in fixture-managed", role: kAXMenuItemRole,
                                                               app: app, pid: pid, until: deadline)
                try clickRepositoryFixture(createTerminal.element, pid: pid)
                if let placement = try? await desktopControl("Create new terminal at position 1", role: kAXButtonRole,
                                                             app: app, pid: pid, until: deadline,
                                                             maximumWait: .seconds(2)) {
                    try press(placement.element, until: deadline, name: "Place worktree Terminal")
                }
                let panel: String = try await waitFor(until: deadline, failure: "no Terminal was bound before discard") {
                    try snapshot().panels.first { $0.value.kind == "terminal" && $0.value.worktree == id }?.key
                }
                try await openWorktrees()
                try await more("fixture-managed")
                let discard = try await desktopControl("Discard this work…", role: kAXMenuItemRole,
                                                       app: app, pid: pid, until: deadline)
                try clickRepositoryFixture(discard.element, pid: pid)
                try await button("Discard")
                let _: Bool = try await waitFor(until: deadline, failure: "discard left its worktree directory or record") {
                    let document = try snapshot()
                    return document.worktrees[id] == nil && document.panels[panel] == nil
                        && !files.fileExists(atPath: checkout.path) ? true : nil
                }
            }
        case "repository-worktree-discard-work":
            try await verifyDiscardWithWork(app: app, pid: pid, workspace: workspace, report: report, until: deadline,
                                            snapshot: snapshot, openWorktrees: { try await openWorktrees() },
                                            more: more, type: type)
        default:
            throw ProbeError("unknown Round 6 repository fixture \(mode)")
        }
        try MacOSWindowProbe.printJSON(["round6RepositoryCase": mode, "passed": "true"])
    }
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyReviewInExistingTerminal(
        app: AXUIElement, pid: Int32, workspace: URL, report: URL, until deadline: ContinuousClock.Instant
    ) async throws {
        let ready = try JSONDecoder().decode(WorktreeToolbarFixture.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent()
            .appendingPathComponent("document.json")
        func snapshot() throws -> WorktreeToolbarFixture.Document {
            try JSONDecoder().decode(WorktreeToolbarFixture.self, from: Data(contentsOf: documentURL)).document
        }
        let clock = ContinuousClock()
        func clickReviewControl(_ label: String, role: String) async throws -> AXUIElement {
            let control = try await desktopControl(label, role: role, app: app, pid: pid, until: deadline)
            try DisplayState().requireInputSession()
            try auditInputFocus("find pointer target for \(label)", pid: pid, expectedWindow: control.window)
            guard CGPreflightPostEventAccess(), let bounds = screenBounds(control.element), !bounds.isEmpty else {
                throw ProbeError("Review had no pointer target for \(label)")
            }
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            let fractions: [CGFloat] = [0.5, 0.25, 0.75]
            var misses: Set<String> = []
            for y in fractions {
                for x in fractions {
                    let point = CGPoint(x: bounds.minX + bounds.width * x, y: bounds.minY + bounds.height * y)
                    guard let nativeWindow = windowAt(point), ownedWindowIDs(pid: pid).contains(nativeWindow) else { continue }
                    var hit: AXUIElement?
                    guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                          let hit else { continue }
                    var candidate: AXUIElement? = hit
                    for _ in 0..<12 {
                        guard let current = candidate else { break }
                        if CFEqual(current, control.element) {
                            trace("Review pointer target \(label) at \(point) in \(bounds)")
                            for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
                                try auditInputFocus("post \(kind) for \(label)", pid: pid, expectedWindow: control.window)
                                guard windowAt(point) == nativeWindow,
                                      let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                                          mouseCursorPosition: point, mouseButton: .left) else {
                                    throw ProbeError("Review lost the native pointer target for \(label)")
                                }
                                event.setIntegerValueField(.mouseEventClickState, value: 1)
                                event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(nativeWindow))
                                event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(nativeWindow))
                                event.post(tap: .cghidEventTap)
                            }
                            return control.window
                        }
                        candidate = ownedElement(current, kAXParentAttribute, pid: pid)
                    }
                    let role = attribute(hit, kAXRoleAttribute) as? String ?? "unknown"
                    let name = attribute(hit, kAXTitleAttribute) as? String
                        ?? attribute(hit, kAXDescriptionAttribute) as? String ?? ""
                    misses.insert("\(role) \(name)")
                }
            }
            trace("Review pointer misses for \(label) in \(bounds): \(misses.sorted())")
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("existing-review-pointer.png"), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(3))), desktop: true,
                expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first
            )
            throw ProbeError("the Review probe could not hit-test \(label)")
        }
        let original = try snapshot()
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        if let position = try? await desktopControl("Create new terminal at position 1", role: kAXButtonRole,
                                                   app: app, pid: pid, until: deadline, maximumWait: .seconds(2)) {
            try press(position.element, until: deadline, name: "Place fixture Terminal")
        }
        let target: String = try await waitFor(until: deadline, failure: "the existing Review target was not mounted") {
            try snapshot().panels.first { $0.value.kind == "terminal" && original.panels[$0.key] == nil }?.key
        }
        try await pressDesktopControl("Add Review Panel", app: app, pid: pid, until: deadline)
        if let spot = try? await desktopControl("Create new review at position 1", role: kAXButtonRole,
                                               app: app, pid: pid, until: deadline, maximumWait: .seconds(2)) {
            try press(spot.element, until: deadline, name: "Place fixture Review")
        }
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        _ = try await desktopControl("one.txt", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let before = try snapshot()
        // The dropdown wrapper opens on mouse-down rather than the trigger's AXPress.
        _ = try await clickReviewControl("Review with…", role: kAXButtonRole)
        _ = try await clickReviewControl("Review with Codex", role: kAXMenuItemRole)
        // The placement button supplies AXPress even when GPUI hit testing
        // returns the underlying terminal or the window.
        let placement = try await desktopControl("Use Terminal", role: kAXButtonRole, app: app, pid: pid,
                                                  until: deadline)
        try auditInputFocus("choose the existing Review Terminal", pid: pid, expectedWindow: placement.window)
        try press(placement.element, until: deadline, name: "Use Terminal")
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                        failure: "the existing Terminal choice did not dismiss the Review placement picker") {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, placement.window) else { return nil }
            return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Use Terminal") == nil ? true : nil
        }
        trace("Review placement accepted the existing Terminal choice")
        let receipt = workspace.appendingPathComponent("existing-review-prompt.received")
        let text: String
        do {
            text = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(24))),
                                     failure: "fixture Codex did not finish receiving the Review prompt") {
                if let window = focusedWindow(app, pid: pid),
                   let dialog = messageDialog(in: window, pid: pid, offering: ["OK"]) {
                    let message = attribute(dialog, kAXTitleAttribute) as? String ?? "unlabeled error"
                    throw ProbeError("Review launch showed an error dialog: \(message)")
                }
                return try? String(contentsOf: receipt, encoding: .utf8)
            }
        } catch {
            let pending = workspace.appendingPathComponent("existing-review-prompt.pending")
            if let bytes = try? Data(contentsOf: pending) {
                try? bytes.write(to: report.appendingPathComponent("existing-review-prompt.pending"))
            }
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("existing-review-launch.png"), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(3))), desktop: true,
                expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first
            )
            throw error
        }
        try Data(text.utf8).write(to: report.appendingPathComponent("existing-review-prompt.txt"))
        guard text.contains("Review only the recorded agent edits below"), text.contains("one.txt"),
              text.contains("Report actionable findings in your response") else {
            throw ProbeError("fixture Codex received an unexpected Review prompt")
        }
        let after = try snapshot()
        guard Set(after.panels.keys) == Set(before.panels.keys), after.panels[target]?.kind == "terminal" else {
            throw ProbeError("Review replaced the target panel or added a second Terminal")
        }
        try MacOSWindowProbe.printJSON(["reviewReusedTerminal": target])
    }
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// A worktree whose panels hold a running program and unsaved text.
    /// Discard asks about both. Agreeing to the first question and cancelling
    /// the second keeps everything; agreeing to both removes it, and Undo
    /// brings nothing back.
    private static func verifyDiscardWithWork(
        app: AXUIElement, pid: Int32, workspace: URL, report: URL, until deadline: ContinuousClock.Instant,
        snapshot: () throws -> WorktreeToolbarFixture.Document, openWorktrees: () async throws -> Void,
        more: (String) async throws -> Void, type: (String) async throws -> Void
    ) async throws {
        let clock = ContinuousClock()
        let files = FileManager.default
        let root = workspace.deletingLastPathComponent()
        let name = "fixture-work"
        let draft = "UNSAVED FIXTURE DRAFT\n"
        let program = ["Close", "Cancel"]
        let unsaved = ["Save", "Don't Save", "Cancel"]

        // The program notes its process, so the same one can be found again.
        let hold = root.appendingPathComponent("fixture-bin/hold")
        let note = root.appendingPathComponent("hold.pid")
        try Data("#!/bin/sh\necho $$ > \"$HOME/hold.pid\"\nexec /bin/sleep 600\n".utf8)
            .write(to: hold, options: .withoutOverwriting)
        try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: hold.path)

        func branch() async throws -> Data {
            try await indexOutput(["branch", "--list", name], checkout: workspace, until: deadline)
        }
        func launch(_ panel: String, placing spot: String, kind: String, in id: String) async throws -> String {
            try await openWorktrees()
            let item = try await desktopControl("New \(panel) in \(name)", role: kAXMenuItemRole,
                                                app: app, pid: pid, until: deadline)
            try clickRepositoryFixture(item.element, pid: pid)
            if let placement = try? await desktopControl("Create new \(spot) at position 1", role: kAXButtonRole,
                                                         app: app, pid: pid, until: deadline,
                                                         maximumWait: .seconds(2)) {
                try press(placement.element, until: deadline, name: "Place \(panel)")
            }
            return try await waitFor(until: deadline, failure: "no \(panel) panel was bound to the worktree") {
                try snapshot().panels.first { $0.value.kind == kind && $0.value.worktree == id }?.key
            }
        }
        func discard() async throws {
            try await openWorktrees()
            try await more(name)
            let item = try await desktopControl("Discard this work…", role: kAXMenuItemRole,
                                                app: app, pid: pid, until: deadline)
            try clickRepositoryFixture(item.element, pid: pid)
            try await pressDesktopControl("Discard", app: app, pid: pid, until: deadline)
        }
        /// Answers the question that is shown and says which one it was.
        func answer(agree: Bool, except asked: Bool? = nil) async throws -> Bool {
            let (button, label, isProgram): (AXUIElement, String, Bool) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(10))),
                failure: asked == nil ? "Discard did not ask about the panels' work"
                                      : "Discard did not ask its second question"
            ) {
                guard let window = focusedWindow(app, pid: pid) else { return nil }
                for (offered, isProgram) in [(unsaved, false), (program, true)] where isProgram != asked {
                    let label = agree ? (isProgram ? "Close" : "Don't Save") : "Cancel"
                    guard let dialog = messageDialog(in: window, pid: pid, offering: offered),
                          let button = try unique(in: dialog, pid: pid, role: kAXButtonRole, label: label)
                    else { continue }
                    return (button, label, isProgram)
                }
                return nil
            }
            try press(button, until: deadline, name: label)
            return isProgram
        }

        try await openWorktrees()
        try await pressDesktopControl("Create new worktree…", app: app, pid: pid, until: deadline)
        let subject = "What are you working on?"
        try await replaceDesktopText(subject, role: kAXTextFieldRole, from: "", to: name,
                                     app: app, pid: pid, until: deadline)
        _ = try await desktopControl("based on fixture-main", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let start = try await desktopControl("Start", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        guard try unique(in: start.window, pid: pid, role: kAXTextFieldRole, label: subject, expectedValue: name) != nil
        else { throw ProbeError("the worktree form lost its exact name before Start") }
        try clickRepositoryFixture(start.element, pid: pid)
        trace("clicked Start for \(name) after confirming its name and default base")
        let expected = workspace.appendingPathComponent(".cate/worktrees").appendingPathComponent(name)
        let id: String
        do {
            id = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(15))),
                                   failure: "no ready checkout was recorded for \(name)") {
                try snapshot().worktrees.first {
                    URL(fileURLWithPath: $0.value.path).standardizedFileURL.path == expected.standardizedFileURL.path
                        && $0.value.status == "ready"
                }?.key
            }
        } catch {
            let records = (try? snapshot().worktrees.values.map {
                "\(URL(fileURLWithPath: $0.path).lastPathComponent)=\($0.status ?? "unknown")"
            }.sorted().joined(separator: ", ")) ?? "unreadable"
            let branchExists = (try? await branch()).map { !$0.isEmpty }
            trace("worktree setup did not finish. Directory exists \(files.fileExists(atPath: expected.path)), "
                  + "branch exists \(String(describing: branchExists)), records [\(records)]. \(desktopState(app, pid: pid))")
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("worktree-discard-setup.png"), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(3))), desktop: true,
                expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first
            )
            throw error
        }
        guard let record = try snapshot().worktrees[id] else { throw ProbeError("the new checkout disappeared") }
        let checkout = URL(fileURLWithPath: record.path)
        let file = checkout.appendingPathComponent("shared.txt")
        let saved = try Data(contentsOf: file)

        let terminal = try await launch("Terminal", placing: "terminal", kind: "terminal", in: id)
        try await clock.sleep(for: .seconds(2))
        if let window = focusedWindow(app, pid: pid),
           let focus = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal") {
            try press(focus, until: deadline, name: "Focus terminal")
        }
        try await type("hold")
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        let running: pid_t = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                                               failure: "the worktree's terminal did not start its program") {
            guard let text = try? String(contentsOf: note, encoding: .utf8) else { return nil }
            return pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines))
        }

        let editor = try await launch("Files", placing: "files", kind: "editor", in: id)
        try await pressDesktopControl("shared.txt", app: app, pid: pid, until: deadline)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole,
                                     from: String(decoding: saved, as: UTF8.self), to: draft,
                                     app: app, pid: pid, until: deadline, activate: true)
        try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
        trace("The worktree holds a running program and unsaved text")

        try await discard()
        let first = try await answer(agree: true)
        _ = try await answer(agree: false, except: first)
        // Time for a removal, which must not come.
        try await clock.sleep(for: .seconds(2))
        let kept = try snapshot()
        guard kept.worktrees[id]?.status == "ready", kept.panels[terminal]?.worktree == id,
              kept.panels[editor]?.worktree == id else {
            throw ProbeError("Cancel changed the worktree or closed a panel")
        }
        guard try Data(contentsOf: file) == saved, try await !branch().isEmpty else {
            throw ProbeError("Cancel changed the checkout or its branch")
        }
        guard kill(running, 0) == 0 else { throw ProbeError("Cancel ended the running program") }
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, expectedValue: draft)
        trace("Cancel kept the worktree, both panels, the program and the unsaved text")

        try await discard()
        let again = try await answer(agree: true)
        _ = try await answer(agree: true, except: again)
        func removed() throws -> Bool {
            let document = try snapshot()
            return document.worktrees[id] == nil && document.panels[terminal] == nil
                && document.panels[editor] == nil && !files.fileExists(atPath: checkout.path)
        }
        let _: Bool = try await waitFor(until: deadline, failure: "the agreed discard left a panel or the worktree") {
            try removed() ? true : nil
        }
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                        failure: "the agreed discard left its program running") {
            kill(running, 0) == 0 ? nil : true
        }
        guard try await branch().isEmpty else { throw ProbeError("the agreed discard left the branch") }
        try await pressShortcut(try layoutKeyCode(for: "z"), app: app, pid: pid, until: deadline)
        try await clock.sleep(for: .seconds(2))
        guard try removed() else { throw ProbeError("Undo brought back a panel or record of the discarded worktree") }
        trace("The agreed discard removed the worktree, and Undo brought nothing back")
    }
}
