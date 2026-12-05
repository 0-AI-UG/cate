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
        // Power lives on the Settings overlay's Availability page.
        try await pressDesktopControl("Settings", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("Runtime settings", app: app, pid: pid, until: deadline, activate: true)
        let power = try await desktopControl("Power", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        try press(power.element, until: deadline, name: "Power")
        let idle = "Workspace can stop when idle."
        let available = "Workspace stays available between sessions."
        _ = try await desktopControl(idle, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Keep Workspace Available", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(available, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Hide Power", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Runtime settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Power", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(available, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Allow Workspace to Stop When Idle", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(idle, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Disable Command Retention", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Enable Command Retention", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Disable Attentive Keep-Awake", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Enable Attentive Keep-Awake", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Enable Command Retention", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("workspace-lifetime.png"), emitSummary: false,
            until: deadline, desktop: true, expectedLabels: [])
        let off = "Manual keep-awake is off."
        _ = try await desktopControl(off, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("30 Minutes", app: app, pid: pid, until: deadline)
        let timed = "Timed keep-awake is active (30 min request)."
        _ = try await desktopControl(timed, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)

        let assertion: Int32 = try await waitFor(until: deadline, failure: "the fixture engine never asserted idle sleep prevention") {
            let children = try powerTool("/usr/bin/pgrep", ["-P", String(enginePID), "-x", "caffeinate"])
            return try children.split(whereSeparator: \.isWhitespace).compactMap { Int32($0) }.first {
                try hasSleepAssertion($0)
            }
        }
        try await pressDesktopControl("Hide Power", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Runtime settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Power", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(timed, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        guard let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the power controls were not in an on-screen Cate window")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("power-timed.png"),
                                           emitSummary: false, until: deadline, desktop: true,
                                           expectedLabels: [], windowID: windowID)
        try await pressDesktopControl("Turn Off", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(off, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "turning off keep-awake left a system assertion") {
            try hasSleepAssertion(assertion) ? nil : true
        }
        try MacOSWindowProbe.printJSON([
            "timedRequestObserved": true,
            "observedAfterReopeningControls": true,
            "systemAssertionReleased": true,
            "workspaceAvailabilityObservedAfterReopening": true,
            "independentActivitySettingsObserved": true,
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
