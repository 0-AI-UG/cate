import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyRelations(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(65))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let source = "Left Fixture Panel"
        let destination = "Right Fixture Panel"
        let direction = "\(source) → \(destination)"
        let label = "Fixture relation Café λ"
        let duplicate = "Duplicate fixture relation"

        func pressButton(_ name: String) async throws {
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline, activate: true)
        }

        func visible(_ name: String, role: String = kAXButtonRole, value: String? = nil) async throws {
            _ = try await desktopControl(name, role: role, app: app, pid: pid,
                                         until: deadline, activate: true, expectedValue: value)
        }

        func selectEndpoints() async throws {
            try await pressButton("Connect Panels")
            try await visible("Choose a source panel.", role: kAXStaticTextRole)
            try await pressButton(source)
            try await visible("Choose a destination panel for \(source).", role: kAXStaticTextRole)
            try await pressButton(destination)
            try await visible(direction, role: kAXStaticTextRole)
        }

        func setLabel(_ value: String) async throws {
            try await replaceDesktopText("Relation label", role: kAXTextFieldRole, from: "", to: value,
                                         app: app, pid: pid, until: deadline, activate: true)
        }

        func waitForRemovedLabel(_ name: String) async throws {
            let canvas = try await desktopControl("Connect Panels", role: kAXButtonRole, app: app,
                                                  pid: pid, until: deadline, activate: true)
            let _: Bool = try await waitFor(until: deadline, failure: "the canvas still shows relation \(name)") {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, canvas.window),
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: name) == nil else { return nil }
                return true
            }
        }

        try await selectEndpoints()
        try await pressButton("Save Relation")
        try await visible("Connect Panels")
        try await pressButton("Context")
        try await visible(direction, role: kAXStaticTextRole)
        try await pressButton("Verify")
        try await pressButton("Save Relation")
        try await visible("Connect Panels")
        try await pressButton("Verify")
        try await setLabel(label)
        try await pressButton("Save Relation")
        try await visible("Connect Panels")
        try await visible(label)

        try await selectEndpoints()
        try await setLabel(duplicate)
        try await pressButton("Save Relation")
        try await visible("The relation change could not be queued.", role: kAXStaticTextRole)
        try await pressButton("Close")
        try await waitForRemovedLabel(duplicate)

        try await pressButton(label)
        try await visible(direction, role: kAXStaticTextRole)
        try await visible("Relation label", role: kAXTextFieldRole, value: label)
        try await pressButton("Remove Relation")
        try await waitForRemovedLabel(label)
        // Command-Z and Shift-Command-Z reach layout history on the focused
        // canvas. Z sits on another key in layouts such as QWERTZ.
        let z = try layoutKeyCode(for: "z")
        try await pressShortcut(z, app: app, pid: pid, until: deadline)
        try await visible(label)
        try await pressShortcut(z, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await waitForRemovedLabel(label)
        // Shift-Command-M toggles the minimap both ways, like legacy.
        let m = try layoutKeyCode(for: "m")
        try await visible("Show minimap")
        try await pressShortcut(m, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await visible("Hide minimap")
        try await pressShortcut(m, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await visible("Show minimap")

        // A right click on empty canvas offers legacy's "New …" entries and
        // places the pick there. Empty canvas sits just above the toolbar.
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        guard let bar = screenBounds(toolbar.element), let area = screenBounds(toolbar.window),
              let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the Canvas toolbar exposed no bounds")
        }
        let point = CGPoint(x: bar.minX + 8, y: bar.minY - 40)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var hit: AXUIElement?
        guard area.contains(point),
              AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true,
              CGWarpMouseCursorPosition(point) == .success else {
            throw ProbeError("the empty Canvas point was not inside the owned window")
        }
        for type in [CGEventType.rightMouseDown, .rightMouseUp] {
            try DisplayState().requireInputSession()
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                      mouseButton: .right) else {
                throw ProbeError("could not create the Canvas right click")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
            try await Task.sleep(for: .milliseconds(60))
        }
        _ = CGWarpMouseCursorPosition(previous)
        let newTerminal = try await desktopControl("New Terminal", role: kAXMenuItemRole, app: app, pid: pid,
                                                   until: deadline)
        try press(newTerminal.element, until: deadline, name: "New Terminal")
        // The fixture has no terminal, so the new one is the only Terminal
        // tab (or, once its shell runs, the only terminal pane).
        let _: Bool = try await waitFor(until: deadline, failure: "the Canvas menu did not create a terminal") {
            try DisplayState().requireInputSession()
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "Terminal")
            let pane = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal")
            return tab != nil || pane != nil ? true : nil
        }
        try MacOSWindowProbe.printJSON([
            "createdDirectedRelation": true, "changedKindAndLabel": true,
            "rejectedDuplicate": true, "undidAndRedidRemoval": true,
            "toggledMinimapByShortcut": true, "createdTerminalFromCanvasMenu": true,
        ])
    }
}
