import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// A fresh workspace's empty main window offers legacy EmptyDockChooser;
    /// a tab bar's "+" and Split Right open the "Open a surface" picker,
    /// which becomes the picked type by press or by its one-letter key.
    static func verifyDock(pid: Int32, report: URL) async throws {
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
}
