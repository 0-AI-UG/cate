import AppKit
import ApplicationServices
import Foundation

/// The app shell's remaining legacy entries: Help > Show Tutorial (the
/// first-run tour), Settings › Sidebar, then File > New Window and
/// Shift-Command-N. A new main window starts on Welcome, says the first
/// window's workspace is open elsewhere and closes without touching the first.
@available(macOS 14.0, *)
extension MacOSProbeInput {
    private struct AppShellReport: Encodable {
        var steps: [String] = []
        var newWindowMenu: String = ""
    }

    static func verifyAppShell(pid: Int32, report: URL, workspace: URL, data: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(140))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        var summary = AppShellReport()
        func step(_ name: String) {
            summary.steps.append(name)
            trace("app shell step passed: \(name)")
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(30))

        try await verifyTutorial(pid: pid, report: report, data: data)
        step("Help > Show Tutorial replays the tour; Get started and Skip tour complete it")
        try await verifySidebarSettings(pid: pid, report: report, data: data)
        step("Settings › Sidebar saves both settings")

        // File > New Window, first in File with Shift-Command-N (legacy).
        guard let entry = appShellMenuItem("File", "New Window", app: app) else {
            throw ProbeError("the File menu has no New Window item")
        }
        let key = attribute(entry, kAXMenuItemCmdCharAttribute) as? String ?? ""
        let modifiers = attribute(entry, kAXMenuItemCmdModifiersAttribute) as? Int ?? -1
        summary.newWindowMenu = "\(key) \(modifiers)"
        guard key.uppercased() == "N", modifiers == 1 else {
            throw ProbeError("File > New Window shows key \(key) modifiers \(modifiers), expected Shift-Command-N")
        }
        let first = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline, activate: true).window
        try press(entry, until: deadline, name: "File > New Window")
        let second = try await newWelcomeWindow(besides: first, app: app, pid: pid, until: deadline)
        step("File > New Window opens a second main window on Welcome")

        // The workspace the first window shows stays there: its document
        // recovery admits one client per device, so the new window says so.
        let name = workspace.lastPathComponent
        let row: AXUIElement = try await waitFor(until: deadline,
            failure: "the new window's Welcome does not list the open workspace") {
            try appShellButtons(in: second, pid: pid) { label in
                label.hasSuffix("/" + name) && !label.hasPrefix("Close Workspace")
                    && !label.hasPrefix("Forget Workspace")
            }.first
        }
        try press(row, until: deadline, name: "the open workspace row")
        let held = "This workspace is open in another Cate window."
        _ = try await waitFor(until: deadline, failure: "the new window did not say the workspace is open elsewhere") {
            try appShellHasLabel(held, in: second, pid: pid) ? true : nil
        }
        guard try unique(in: first, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil else {
            throw ProbeError("the first window stopped showing its workspace")
        }
        step("the open workspace stays in the first window; the new one says it is open elsewhere")

        try closeAppShellWindow(second, pid: pid, until: deadline)
        _ = try await waitFor(until: deadline, failure: "closing the new window left \(ownedWindowIDs(pid: pid).count) windows") {
            ownedWindowIDs(pid: pid).count == 1 ? true : nil
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        step("closing the new window keeps Cate and the first window's workspace")

        try await pressShortcut(try layoutKeyCode(for: "n"), flags: [.maskCommand, .maskShift],
                                app: app, pid: pid, until: deadline)
        let third = try await newWelcomeWindow(besides: first, app: app, pid: pid, until: deadline)
        try closeAppShellWindow(third, pid: pid, until: deadline)
        _ = try await waitFor(until: deadline, failure: "closing the Shift-Command-N window left extra windows") {
            ownedWindowIDs(pid: pid).count == 1 ? true : nil
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        step("Shift-Command-N opens another main window on Welcome")
        try MacOSWindowProbe.printJSON(summary)
    }

    /// The other focused main window, once it shows Welcome's Open Folder.
    private static func newWelcomeWindow(besides first: AXUIElement, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(until: deadline, failure: "no second main window showed Welcome") {
            guard ownedWindowIDs(pid: pid).count == 2,
                  let window = focusedWindow(app, pid: pid), !CFEqual(window, first),
                  attribute(window, kAXTitleAttribute) as? String == "Cate",
                  let open = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Open Folder"),
                  attribute(open, kAXEnabledAttribute) as? Bool == true else { return nil }
            return window
        }
    }

    private static func closeAppShellWindow(_ window: AXUIElement, pid: Int32,
                                            until deadline: ContinuousClock.Instant) throws {
        guard let close = ownedElement(window, kAXCloseButtonAttribute, pid: pid) else {
            throw ProbeError("the new window has no close button")
        }
        try press(close, until: deadline, name: "the new window's close button")
    }

    private static func appShellMenuItem(_ menu: String, _ item: String, app: AXUIElement) -> AXUIElement? {
        guard let raw = attribute(app, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
            return nil
        }
        let bar = raw as! AXUIElement
        for top in attribute(bar, kAXChildrenAttribute) as? [AXUIElement] ?? []
        where attribute(top, kAXTitleAttribute) as? String == menu {
            for list in attribute(top, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
                for entry in attribute(list, kAXChildrenAttribute) as? [AXUIElement] ?? []
                where attribute(entry, kAXTitleAttribute) as? String == item {
                    return entry
                }
            }
        }
        return nil
    }

    /// Whether any element in `window` carries `label`.
    private static func appShellHasLabel(_ label: String, in window: AXUIElement, pid: Int32) throws -> Bool {
        var pending = [window]
        var visited = 0
        while !pending.isEmpty {
            let element = pending.removeFirst()
            guard owns(element, pid: pid) else { continue }
            visited += 1
            guard visited < 4096 else { throw ProbeError("the probe Accessibility tree exceeded its node budget") }
            if hasLabel(element, label) { return true }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return false
    }

    /// Enabled buttons in `window` whose label passes `matches`, in tree order.
    private static func appShellButtons(in window: AXUIElement, pid: Int32,
                                        _ matches: (String) -> Bool) throws -> [AXUIElement] {
        var pending = [window]
        var found: [AXUIElement] = []
        var visited = 0
        while !pending.isEmpty {
            let element = pending.removeFirst()
            guard owns(element, pid: pid) else { continue }
            visited += 1
            guard visited < 2048 else { throw ProbeError("the probe Accessibility tree exceeded its node budget") }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
               attribute(element, kAXEnabledAttribute) as? Bool == true,
               [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: {
                   (attribute(element, $0) as? String).map(matches) == true
               }) {
                found.append(element)
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return found
    }
}
