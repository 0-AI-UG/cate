import AppKit
import ApplicationServices
import Foundation

private struct DockLayoutWitness: Decodable {
    struct Engine: Decodable { let socket: String }
    struct Stack: Decodable, Equatable {
        let id: String
        let panels: [String]?
        let children: [Stack]?
        let axis: String?
        let ratios: [Double]?
        var leaves: [[String]] {
            if let panels { return [panels] }
            return children?.flatMap(\.leaves) ?? []
        }
    }
    struct Window: Decodable { let dock: Stack? }
    struct Document: Decodable { let windows: [String: Window] }
    let document: Document
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// A fresh workspace's empty main window offers legacy EmptyDockChooser;
    /// a tab bar's "+" and Split Right open the "Open a surface" picker,
    /// which becomes the picked type by press or by its one-letter key.
    static func verifyDock(pid: Int32, report: URL) async throws {
        if let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_DOCK_LAYOUT_CASE"] {
            try await verifyDockLayout(pid: pid, report: report, mode: mode)
            return
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(70))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let picker = "Open a surface"

        /// The one picker on screen and its `choice` row.
        func pickerRow(_ choice: String) async throws -> AXUIElement {
            let group = try await desktopControl(picker, role: kAXGroupRole, app: app, pid: pid,
                                                 until: deadline, activate: true)
            return try await waitFor(until: deadline, failure: "the picker offered no enabled \(choice) row") {
                try DisplayState().requireInputSession()
                guard let row = try unique(in: group.element, pid: pid, role: kAXButtonRole, label: choice),
                      attribute(row, kAXEnabledAttribute) as? Bool == true else { return nil }
                return row
            }
        }

        /// Waits until no picker is left and `tab` is a tab of the window (or,
        /// once it shows, the `button` its content exposes).
        func waitForTab(_ tab: String, orButton button: String? = nil, failure: String) async throws {
            var pickerShown = false
            do {
                let _: Bool = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                                                failure: failure) {
                    try DisplayState().requireInputSession()
                    guard let window = focusedWindow(app, pid: pid) else { return nil }
                    pickerShown = try unique(in: window, pid: pid, role: kAXGroupRole, label: picker) != nil
                    guard !pickerShown else { return nil }
                    if try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: tab) != nil { return true }
                    guard let button else { return nil }
                    return try unique(in: window, pid: pid, role: kAXButtonRole, label: button) != nil ? true : nil
                }
            } catch {
                try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-tab.png"),
                                                    until: deadline, desktop: true)
                throw ProbeError("\(failure) (picker still shown: \(pickerShown))")
            }
        }

        /// How many `role` elements labelled `label` the window shows.
        func count(_ label: String, role: String) throws -> Int {
            guard let window = focusedWindow(app, pid: pid) else { return -1 }
            var pending = [window]
            var visited = 0
            var matches = 0
            while let element = pending.popLast() {
                visited += 1
                guard visited < 8192 else { throw ProbeError("the dock Accessibility tree exceeded its node budget") }
                if attribute(element, kAXRoleAttribute) as? String == role, hasLabel(element, label) { matches += 1 }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return matches
        }

        func waitCount(_ expected: Int, _ what: String, _ current: () throws -> Int) async throws {
            var last = -1
            do {
                let _: Bool = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(10))),
                                                failure: what) {
                    last = try current()
                    return last == expected ? true : nil
                }
            } catch {
                throw ProbeError("\(what): \(last), expected \(expected)")
            }
        }

        /// The nearest `label` control around `element`: the first ancestor
        /// holding exactly one, like the "+" of the tab bar holding a tab.
        func nearest(_ label: String, role: String, around element: AXUIElement) throws -> AXUIElement {
            var current = element
            for _ in 0..<12 {
                guard let parent = ownedElement(current, kAXParentAttribute, pid: pid) else { break }
                if let found = try unique(in: parent, pid: pid, role: role, label: label) { return found }
                current = parent
            }
            throw ProbeError("no \(label) control sits beside the expected tab")
        }

        // The empty main window lists every type a window can open.
        do {
            // The runtime attaches first; give the window time to show it.
            _ = try await desktopControl(picker, role: kAXGroupRole, app: app, pid: pid, until: deadline,
                                         activate: true, maximumWait: .seconds(20))
            for choice in ["Files", "Terminal", "Browser", "Canvas"] {
                _ = try await pickerRow(choice)
            }
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-start.png"),
                                                until: deadline, desktop: true)
            throw error
        }
        try press(try await pickerRow("Files"), until: deadline, name: "Files")
        try await waitForTab("Untitled", failure: "the empty-window chooser did not open a Files tab")

        // Split Right puts a picker beside the stack; its "C" key picks Canvas.
        try await pressDesktopControl("Split Right", app: app, pid: pid, until: deadline, activate: true)
        _ = try await pickerRow("Canvas")
        let c = try layoutKeyCode(for: "c")
        try await pressShortcut(c, flags: [], app: app, pid: pid, until: deadline)
        try await waitForTab("Canvas", failure: "the split's picker key did not open a canvas")
        // The split canvas is narrow: its tools fold behind one Toolbar button.
        do {
            _ = try await desktopControl("Set Canvas Zoom", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            try await pressDesktopControl("Toolbar", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                         until: deadline, activate: true)
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-canvas.png"),
                                                until: deadline, desktop: true)
            throw error
        }

        // The placement picker (legacy PanelTargetLayer): an empty canvas
        // places a new panel at once; with nodes the spots wait as numbered
        // ghosts. Escape cancels, a number key picks.
        let terminals = { try count("Reveal Terminal", role: kAXButtonRole) }
        let bestSpot = "Create new terminal at position 1"
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        try await waitCount(1, "the first canvas terminal", terminals)
        guard try count(bestSpot, role: kAXButtonRole) == 0 else {
            throw ProbeError("an empty canvas offered placement spots")
        }
        // Lock is this client's: the node's Lock turns into Unlock and back.
        do {
            try await pressDesktopControl("Lock", app: app, pid: pid, until: deadline, activate: true)
            try await pressDesktopControl("Unlock", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Lock", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-lock.png"),
                                                until: deadline, desktop: true)
            throw error
        }
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(bestSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline) // Escape
        try await waitCount(0, "the cancelled picker's spots", { try count(bestSpot, role: kAXButtonRole) })
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(bestSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(try layoutKeyCode(for: "1"), flags: [], app: app, pid: pid, until: deadline)
        try await waitCount(2, "the picked canvas terminal", terminals)
        try await waitCount(0, "the finished picker's spots", { try count(bestSpot, role: kAXButtonRole) })

        // The Files stack's "+" adds a surface tab; its picker opens a terminal in place.
        let files = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app, pid: pid,
                                             until: deadline, activate: true)
        try press(try nearest("New Tab", role: kAXButtonRole, around: files.element),
                  until: deadline, name: "New Tab")
        try press(try await pickerRow("Terminal"), until: deadline, name: "Terminal")
        // The canvas nodes hold Terminal tabs too: look beside the Files tab.
        // A running program may retitle the tab; its pane is then the proof.
        do {
            let _: Bool = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                                            failure: "the new tab's picker did not become a terminal") {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXGroupRole, label: picker) == nil else { return nil }
                if (try? nearest("Terminal", role: kAXRadioButtonRole, around: files.element)) != nil { return true }
                return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal") != nil ? true : nil
            }
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-tab.png"),
                                                until: deadline, desktop: true)
            throw error
        }

        // A second new tab is still a surface picker until a valid choice
        // replaces it. Unassigned keys must leave that exact picker mounted.
        let filesBeforeReview = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app,
                                                         pid: pid, until: deadline)
        try press(try nearest("New Tab", role: kAXButtonRole, around: filesBeforeReview.element),
                  until: deadline, name: "New Tab for Review")
        let group = try await desktopControl(picker, role: kAXGroupRole, app: app, pid: pid,
                                             until: deadline)
        guard try unique(in: group.element, pid: pid, role: kAXButtonRole, label: picker) == nil else {
            throw ProbeError("the picker offered the placeholder as a replacement")
        }
        let reviews = { try count("Review", role: kAXRadioButtonRole) }
        try await waitCount(0, "Review already existed before picking", reviews)
        let invalidKeys: [Character] = ["o", "x"]
        for key in invalidKeys {
            try await pressShortcut(try layoutKeyCode(for: key), flags: [], app: app, pid: pid,
                                    until: deadline)
            _ = try await pickerRow("Review")
        }
        try press(try await pickerRow("Review"), until: deadline, name: "Review")
        try await waitForTab("Review", failure: "the surface picker did not become Review")
        try await waitCount(1, "the picker did not replace exactly one tab", reviews)
        let filesAfterReview = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app,
                                                        pid: pid, until: deadline)
        _ = try nearest("Review", role: kAXRadioButtonRole, around: filesAfterReview.element)

        try MacOSWindowProbe.printJSON([
            "emptyWindowChooser": true, "newTabPicker": true, "splitRightPickerKey": true,
            "placementPickerCancelAndKey": true, "nodeLockToggle": true,
            "reviewReplacesSurfaceInPlace": true, "invalidSurfaceChoicesLeavePickerMounted": true,
        ])
    }

    private static func verifyDockLayout(pid: Int32, report: URL, mode: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(55))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let entry = try await desktopControl("Open a surface", role: kAXGroupRole, app: app,
                                              pid: pid, until: deadline, activate: true, maximumWait: .seconds(18))
        let window = entry.window
        guard let files = try unique(in: entry.element, pid: pid, role: kAXButtonRole, label: "Files") else {
            throw ProbeError("the empty dock did not offer Files")
        }
        try press(files, until: deadline, name: "Files")
        _ = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        if let sidebar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") {
            try press(sidebar, until: deadline, name: "Hide Sidebar")
        }

        var requested = CGSize(width: 1040, height: 700)
        if mode != "maximize" {
            try DisplayState().requireInputSession()
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  ownedWindowIDs(pid: pid).count == 1, let size = AXValueCreate(.cgSize, &requested),
                  AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, size) == .success else {
                throw ProbeError("the owned Dock window rejected the requested native size")
            }
        }
        let frame: CGRect = try await waitFor(until: deadline, failure: "the Dock window did not settle at the expected size") {
            guard let bounds = screenBounds(window), mode == "maximize"
                || (abs(bounds.width - requested.width) <= 1 && abs(bounds.height - requested.height) <= 1)
            else { return nil }
            return bounds
        }
        func bars() throws -> [(AXUIElement, CGRect)] {
            var pending = [window]
            var found: [(AXUIElement, CGRect)] = []
            var visited = 0
            while let element = pending.popLast() {
                guard owns(element, pid: pid) else { continue }
                visited += 1
                guard visited < 4096 else { throw ProbeError("the dock layout tree exceeded its probe budget") }
                if attribute(element, kAXRoleAttribute) as? String == kAXTabGroupRole,
                   let bounds = screenBounds(element), !bounds.isEmpty,
                   try unique(in: element, pid: pid, role: kAXButtonRole, label: "New Tab") != nil {
                    found.append((element, bounds))
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return found.sorted { $0.1.minX < $1.1.minX }
        }
        func waitBars(_ expected: Int, failure: String) async throws -> [(AXUIElement, CGRect)] {
            var observed: [CGRect] = []
            do {
                return try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: failure) {
                    let current = try bars()
                    observed = current.map { $0.1 }
                    return current.count == expected ? current : nil
                }
            } catch {
                throw ProbeError("\(failure): expected \(expected), found \(observed)")
            }
        }
        func button(_ label: String, in bar: AXUIElement) throws -> AXUIElement {
            guard let control = try unique(in: bar, pid: pid, role: kAXButtonRole, label: label) else {
                throw ProbeError("the mounted dock tab bar did not expose \(label)")
            }
            return control
        }
        let ready = try JSONDecoder().decode(DockLayoutWitness.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let durable = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")
        func recordedDock() throws -> DockLayoutWitness.Stack? {
            try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).document.windows["main"]?.dock
        }

        let one: [(AXUIElement, CGRect)] = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the first dock stack did not settle inside the owned window"
        ) {
            let current = try bars()
            guard current.count == 1, let first = current.first,
                  let liveWindow = screenBounds(window),
                  first.1.minX >= liveWindow.minX - 1, first.1.maxX <= liveWindow.maxX + 1
            else { return nil }
            return current
        }
        trace("the owned window at \(frame.size) mounted its first tab bar at \(one[0].1)")
        try press(try button("Split Right", in: one[0].0), until: deadline, name: "initial Split Right")
        let before: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the initial two stacks were not saved") {
            guard let dock = try recordedDock(), dock.leaves.count == 2, dock.leaves.allSatisfy({ $0.count == 1 }) else { return nil }
            return dock
        }
        let halves = try await waitBars(2, failure: "initial Split Right saved two stacks but did not expose two mounted halves")

        switch mode {
        case "maximize":
            try press(try button("Maximize", in: halves[0].0), until: deadline, name: "Maximize")
            let maximized = try await waitBars(1, failure: "Maximize did not paint exactly one main dock stack")
            let restore = try button("Restore", in: maximized[0].0)
            guard try recordedDock() == before else { throw ProbeError("client-local Maximize changed the durable dock") }
            try press(restore, until: deadline, name: "Restore")
            _ = try await waitBars(2, failure: "Restore did not paint both original dock stacks")
            guard try recordedDock() == before else { throw ProbeError("client-local Restore changed the durable dock") }
            try MacOSWindowProbe.printJSON(["maximizedClientStackCount": 1, "restoredClientStackCount": 2, "durableStackCount": 2])
            return
        case "third-button":
            guard halves[1].1.width < 645 else { throw ProbeError("the second native half was not constrained") }
            try press(try button("Split Right", in: halves[1].0), until: deadline, name: "right half Split Right")
        case "third-drag":
            try press(try button("New Tab", in: halves[0].0), until: deadline, name: "New Tab")
            let tab: CGRect = try await waitFor(until: deadline, failure: "the first stack did not mount the draggable third tab") {
                let groups = try bars()
                guard let first = groups.first,
                      let source = try unique(in: first.0, pid: pid, role: kAXRadioButtonRole, label: "Open a surface")
                else { return nil }
                return screenBounds(source)
            }
            let target = halves[1].1
            try await dragDockLayout(app: app, window: window, pid: pid,
                                     from: CGPoint(x: tab.midX, y: tab.midY),
                                     to: CGPoint(x: target.minX + 12, y: (target.maxY + frame.maxY) / 2))
        default:
            throw ProbeError("unknown dock layout fixture case \(mode)")
        }
        let thirds = try await waitBars(3, failure: "the main dock did not expose three mounted stacks")
        let shape: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the three panes were not durably saved") {
            guard let dock = try recordedDock(), dock.axis == "horizontal", dock.leaves.count == 3,
                  dock.leaves.allSatisfy({ $0.count == 1 }) else { return nil }
            return dock
        }
        let widths = thirds.map { $0.1.width }
        let epsilon: CGFloat = 1.1
        guard let actual = screenBounds(window), abs(frame.width - actual.width) <= 1,
              widths.allSatisfy({ $0 >= 319 && abs($0 - widths[0]) <= epsilon }),
              thirds.allSatisfy({ $0.1.minX >= frame.minX - epsilon && $0.1.maxX <= frame.maxX + epsilon }),
              zip(thirds, thirds.dropFirst()).allSatisfy({ $0.1.maxX <= $1.1.minX + epsilon }) else {
            throw ProbeError("the three mounted dock stacks did not fit as equal thirds in the original window: \(widths)")
        }
        let order = shape.leaves.flatMap { $0 }
        let original = before.leaves.flatMap { $0 }
        let newPanels = order.filter { !original.contains($0) }
        guard newPanels.count == 1,
              order == (mode == "third-drag"
                ? [original[0], newPanels[0], original[1]]
                : original + newPanels) else {
            throw ProbeError("the three mounted dock stacks did not preserve the requested panel order")
        }
        struct Evidence: Encodable {
            let windowWidth: CGFloat
            let paneWidths: [CGFloat]
            let order: [String]
        }
        try MacOSWindowProbe.printJSON(Evidence(windowWidth: frame.width, paneWidths: widths, order: order))
    }

    private static func dragDockLayout(app: AXUIElement, window: AXUIElement, pid: Int32,
                                      from: CGPoint, to: CGPoint) async throws {
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        guard let previous = CGEvent(source: nil)?.location else { throw ProbeError("could not read the native pointer") }
        var point = from
        var held = false
        func post(_ kind: CGEventType) throws {
            try DisplayState().requireInputSession()
            var hit: AXUIElement?
            guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  CGWarpMouseCursorPosition(point) == .success,
                  let event = CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point,
                                      mouseButton: .left) else { throw ProbeError("the Dock drag left the owned native window") }
            event.post(tap: .cghidEventTap)
        }
        defer {
            if held { try? post(.leftMouseUp) }
            _ = CGWarpMouseCursorPosition(previous)
        }
        try post(.mouseMoved)
        try post(.leftMouseDown)
        held = true
        for step in 1...12 {
            let share = CGFloat(step) / 12
            point = CGPoint(x: from.x + share * (to.x - from.x), y: from.y + share * (to.y - from.y))
            try post(.leftMouseDragged)
            try await Task.sleep(for: .milliseconds(30))
        }
        try post(.leftMouseUp)
        held = false
    }
}
