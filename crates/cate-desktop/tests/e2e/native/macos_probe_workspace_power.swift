import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyWorkspacePower(pid: Int32, enginePID: Int32, report: URL) async throws {
        let canvas = ProcessInfo.processInfo.environment["CATE_NATIVE_CANVAS_KEEP_AWAKE"] == "1"
        let deadline = ContinuousClock().now.advanced(by: .seconds(canvas ? 95 : 32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        if ProcessInfo.processInfo.environment["CATE_NATIVE_KEEP_AWAKE_SHORTCUT"] == "1" {
            try await verifyKeepAwakeShortcut(app: app, pid: pid, enginePID: enginePID, until: deadline)
            return
        }
        if canvas {
            try await verifyCanvasKeepAwake(app: app, pid: pid, until: deadline)
            return
        }
        // Availability lives on the Settings overlay's Power page: After
        // closing, Include terminal commands for Finish, and Stop Workspace….
        func openPower() async throws {
            for label in ["Settings", "Runtime settings", "Power"] {
                try await pressDesktopControl(label, app: app, pid: pid, until: deadline, activate: true)
            }
        }
        let commands = "Include terminal commands"
        func choice(_ label: String) -> String { "After closing: \(label)" }
        func choose(_ label: String, from current: String) async throws {
            // The dropdown opens on a pointer click, as a person opens it.
            let trigger = try await desktopControl(choice(current), role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1, let windowID = windows.first, let bounds = screenBounds(trigger.element) else {
                throw ProbeError("After closing was not visible in its owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: trigger.window,
                                                  windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: trigger.window, windowID: windowID,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
            let item = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            try press(item.element, until: deadline, name: label)
            _ = try await desktopControl(choice(label), role: kAXButtonRole, app: app, pid: pid, until: deadline)
        }
        func commandsToggle() throws -> AXUIElement? {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            return try unique(in: window, pid: pid, role: kAXCheckBoxRole, label: commands)
        }
        try await openPower()
        // A fresh workspace finishes running work, commands included.
        _ = try await desktopControl(choice("Finish running work"), role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        _ = try await desktopControl(commands, role: kAXCheckBoxRole, app: app, pid: pid, until: deadline)
        try await choose("Keep available", from: "Finish running work")
        guard try commandsToggle() == nil else {
            throw ProbeError("Include terminal commands stayed beside Keep available")
        }
        try await pressDesktopControl("Hide Power", app: app, pid: pid, until: deadline)
        try await openPower()
        _ = try await desktopControl(choice("Keep available"), role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        try await choose("Finish running work", from: "Keep available")
        let toggle = try await desktopControl(commands, role: kAXCheckBoxRole, app: app, pid: pid,
                                              until: deadline)
        try press(toggle.element, until: deadline, name: commands)
        let _: Bool = try await waitFor(until: deadline, failure: "Include terminal commands did not turn off") {
            try commandsToggle().flatMap { (attribute($0, kAXValueAttribute) as? NSNumber)?.intValue == 0 ? true : nil }
        }
        try await choose("Stop it", from: "Finish running work")
        guard try commandsToggle() == nil else {
            throw ProbeError("Include terminal commands stayed beside Stop it")
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("workspace-lifetime.png"), emitSummary: false,
            until: deadline, desktop: true, expectedLabels: [])
        try await pressDesktopControl("Stop Workspace…", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Stop workspace", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Cancel", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Stop Workspace…", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try MacOSWindowProbe.printJSON([
            "closeChoicesObserved": true,
            "observedAfterReopeningControls": true,
            "includeCommandsToggled": true,
            "stopWorkspaceConfirmationCanceled": true,
        ])
    }

    private static func verifyKeepAwakeShortcut(app: AXUIElement, pid: Int32, enginePID: Int32,
                                                until deadline: ContinuousClock.Instant) async throws {
        let settings = try await desktopControl("Settings", role: kAXButtonRole, app: app, pid: pid,
                                                until: deadline, activate: true)
        let key = try layoutKeyCode(for: "k")
        func activeAssertion() throws -> Int32? {
            let children = try powerTool("/usr/bin/pgrep", ["-P", String(enginePID), "-x", "caffeinate"])
            return try children.split(whereSeparator: \.isWhitespace).compactMap { Int32($0) }.first {
                try hasSleepAssertion($0)
            }
        }
        guard try activeAssertion() == nil else {
            throw ProbeError("the private runtime started with an active keep-awake assertion")
        }
        try await pressShortcut(key, flags: [.maskAlternate, .maskCommand], app: app, pid: pid, until: deadline)
        let assertion: Int32 = try await waitFor(until: deadline, failure: "Option-Command-K did not keep the runtime awake") {
            try activeAssertion()
        }
        guard try unique(in: settings.window, pid: pid, role: kAXButtonRole, label: "Hide Power") == nil else {
            throw ProbeError("the shortcut opened the Power popover")
        }
        try await pressShortcut(key, flags: [.maskAlternate, .maskCommand], app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "a second Option-Command-K did not release keep-awake") {
            try hasSleepAssertion(assertion) || activeAssertion() != nil ? nil : true
        }
        try MacOSWindowProbe.printJSON(["keepAwakeShortcutToggledWithoutPopover": true])
    }

    private static func verifyCanvasKeepAwake(app: AXUIElement, pid: Int32,
                                              until deadline: ContinuousClock.Instant) async throws {
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app,
                                               pid: pid, until: deadline, activate: true)
        let off = "Keep awake: off"
        let _: AXUIElement = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))),
            failure: "the mounted Canvas Toolbar has no Keep Awake button"
        ) {
            guard let window = focusedWindow(app, pid: pid), CFEqual(toolbar.window, window),
                  try unique(in: window, pid: pid, role: kAXGroupRole, label: "Canvas Toolbar") != nil else {
                throw ProbeError("Canvas lost its owned window before finding Keep Awake")
            }
            return try unique(in: toolbar.element, pid: pid, role: kAXButtonRole, label: off)
        }
        try await hoverDesktopControl(off, app: app, pid: pid, until: deadline)
        let timed = "Keep awake for 30m"
        let unlimited = "Keep awake unlimited"
        for choice in [timed, "Keep awake for 1h", "Keep awake for 5h", unlimited] {
            _ = try await desktopControl(choice, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        }
        let halfHour = try await desktopControl(timed, role: kAXMenuItemRole, app: app,
                                               pid: pid, until: deadline)
        try press(halfHour.element, until: deadline, name: timed)
        _ = try await desktopControl("Keep awake: 30m remaining", role: kAXButtonRole,
                                     app: app, pid: pid, until: deadline)
        let remaining = "Keep awake: 29m remaining"
        _ = try await desktopControl(remaining, role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, maximumWait: .seconds(78))
        try await hoverDesktopControl(remaining, app: app, pid: pid, until: deadline)
        let indefinite = try await desktopControl(unlimited, role: kAXMenuItemRole, app: app,
                                                 pid: pid, until: deadline)
        try press(indefinite.element, until: deadline, name: unlimited)
        let on = "Keep awake: unlimited"
        try await hoverDesktopControl(on, app: app, pid: pid, until: deadline)
        let turnOff = "Turn off"
        let cancel = try await desktopControl(turnOff, role: kAXMenuItemRole, app: app,
                                              pid: pid, until: deadline)
        try press(cancel.element, until: deadline, name: turnOff)
        try await pressDesktopControl(off, app: app, pid: pid, until: deadline)
        try await pressDesktopControl(on, app: app, pid: pid, until: deadline)
        _ = try await desktopControl(off, role: kAXButtonRole, app: app, pid: pid, until: deadline)
    }

    private static func hasSleepAssertion(_ pid: Int32) throws -> Bool {
        let output = try powerTool("/usr/bin/pmset", ["-g", "assertions"])
        return output.split(separator: "\n").contains { line in
            line.trimmingCharacters(in: .whitespaces).hasPrefix("pid \(pid)(caffeinate):")
                && line.contains("PreventUserIdleSystemSleep")
        }
    }

    private static func powerTool(_ path: String, _ arguments: [String]) throws -> String {
        let output = Pipe()
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        process.standardOutput = output
        try process.run()
        let bytes = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 || (path == "/usr/bin/pgrep" && process.terminationStatus == 1)
        else { throw ProbeError("\(path) exited with status \(process.terminationStatus)") }
        return String(decoding: bytes, as: UTF8.self)
    }
}
