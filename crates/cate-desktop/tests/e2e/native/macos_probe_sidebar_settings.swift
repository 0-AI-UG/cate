import AppKit
import ApplicationServices
import Foundation

/// Settings › Sidebar (legacy `SidebarPage`): with a workspace open, turns
/// "Show skills in workspace overview" over, moves "Sidebar background
/// opacity" one step and reads both back from this device's
/// `sidebar-settings.json` under `data`.
@available(macOS 14.0, *)
extension MacOSProbeInput {
    private struct SidebarSettingsReport: Encodable {
        var showSkills: Bool
        var tintOpacity: Double
        var steps: [String] = []
    }

    static func verifySidebarSettings(pid: Int32, report: URL, data: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(60))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        var steps: [String] = []
        func step(_ name: String) {
            steps.append(name)
            trace("sidebar settings step passed: \(name)")
        }
        let file = data.appendingPathComponent("device/sidebar-settings.json")
        /// The saved settings, legacy defaults while the file is absent.
        func saved() throws -> (showSkills: Bool, tintOpacity: Double)? {
            guard FileManager.default.fileExists(atPath: file.path) else { return (true, 1.0) }
            guard let object = try JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any] else {
                return nil
            }
            return (object["showSkillsInWorkspaceOverview"] as? Bool ?? true,
                    (object["sidebarTintOpacity"] as? NSNumber)?.doubleValue ?? 1.0)
        }
        guard let before = try saved() else { throw ProbeError("sidebar-settings.json is not an object") }

        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(30))
        // Command-, (located on the current layout) opens Settings on Appearance.
        try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide Appearance", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Device Layout settings", app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide Canvas Settings", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Sidebar Settings", app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide Sidebar Settings", present: true, app: app, pid: pid, until: deadline)
        step("Settings › Layout › Sidebar")

        let toggle = try await sidebarLabelled("Show skills in workspace overview", app: app, pid: pid,
                                               until: deadline)
        guard sidebarSwitchValue(toggle) == before.showSkills else {
            throw ProbeError("Show skills in workspace overview does not show the saved \(before.showSkills)")
        }
        try press(toggle, until: deadline, name: "Show skills in workspace overview")
        let _: Bool = try await waitFor(until: deadline,
                                        failure: "Show skills in workspace overview did not turn over") {
            guard let element = try sidebarLabelledNow("Show skills in workspace overview", app: app, pid: pid)
            else { return nil }
            return sidebarSwitchValue(element) == !before.showSkills ? true : nil
        }
        step("Show skills in workspace overview turned \(before.showSkills ? "off" : "on")")

        // One 0.05 step down, or up from the 0.3 floor.
        let slider = try await sidebarLabelled("Sidebar background opacity", app: app, pid: pid, until: deadline)
        let lower = before.tintOpacity > 0.3 + 0.001
        try perform(lower ? kAXDecrementAction : kAXIncrementAction, on: slider, until: deadline,
                    name: "Sidebar background opacity")
        let expected = before.tintOpacity + (lower ? -0.05 : 0.05)
        let percent = "\(Int((expected * 100).rounded()))%"
        let _: Bool = try await waitFor(until: deadline, failure: "Sidebar background opacity did not move to \(percent)") {
            guard let element = try sidebarLabelledNow("Sidebar background opacity", app: app, pid: pid),
                  let value = (attribute(element, kAXValueAttribute) as? NSNumber)?.doubleValue else { return nil }
            return abs(value - expected) < 0.001 ? true : nil
        }
        step("Sidebar background opacity moved to \(percent)")

        let after: (showSkills: Bool, tintOpacity: Double) = try await waitFor(
            until: deadline, failure: "sidebar-settings.json did not save the new sidebar settings"
        ) {
            guard let current = try? saved(), current.showSkills == !before.showSkills,
                  abs(current.tintOpacity - expected) < 0.001 else { return nil }
            return current
        }
        step("sidebar-settings.json saved both settings")

        // The page as saved, with its percentage, for review.
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("sidebar-settings.png"),
                                           emitSummary: false, until: deadline, desktop: true, expectedLabels: [])
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide Sidebar Settings", present: false, app: app, pid: pid, until: deadline)
        step("Escape closed Settings")

        try MacOSWindowProbe.printJSON(SidebarSettingsReport(showSkills: after.showSkills,
                                                             tintOpacity: after.tintOpacity, steps: steps))
    }

    static func verifyCliSettings(app: AXUIElement, pid: Int32,
                                  until deadline: ContinuousClock.Instant) async throws {
        let master = "Command-line control (cate CLI)"
        let control = "Allow control"
        let skill = "Install cate CLI skill"
        let passwords = "Browser passwords"
        try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide Appearance", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Agents settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("CLI", app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide CLI", present: true, app: app, pid: pid, until: deadline)

        func check(_ label: String, on: Bool, enabled: Bool) async throws -> AXUIElement {
            try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                              failure: "CLI Settings \(label) did not show on=\(on), enabled=\(enabled)") {
                guard let element = try sidebarLabelledNow(label, app: app, pid: pid),
                      sidebarSwitchValue(element) == on,
                      attribute(element, kAXEnabledAttribute) as? Bool == enabled else { return nil }
                return element
            }
        }

        let masterSwitch = try await check(master, on: true, enabled: true)
        _ = try await check(control, on: true, enabled: true)
        _ = try await check(skill, on: true, enabled: true)
        let passwordsVisible = try sidebarLabelledNow(passwords, app: app, pid: pid) != nil
        if passwordsVisible {
            _ = try await check(passwords, on: false, enabled: true)
        }
        try press(masterSwitch, until: deadline, name: master)
        _ = try await check(control, on: true, enabled: false)
        _ = try await check(skill, on: true, enabled: true)
        if passwordsVisible {
            _ = try await check(passwords, on: false, enabled: false)
        }
        let masterOff = try await check(master, on: false, enabled: true)
        try press(masterOff, until: deadline, name: master)
        let controlSwitch = try await check(control, on: true, enabled: true)
        try press(controlSwitch, until: deadline, name: control)
        let controlOff = try await check(control, on: false, enabled: true)
        _ = try await check(master, on: true, enabled: true)
        if passwordsVisible {
            _ = try await check(passwords, on: false, enabled: false)
        }
        try press(controlOff, until: deadline, name: control)
        _ = try await check(control, on: true, enabled: true)
        try await pressDesktopControl("Hide CLI", app: app, pid: pid, until: deadline)
        try MacOSWindowProbe.printJSON([
            "cliMasterAndControlSwitches": true,
            "skillSwitchIndependent": true,
            "browserPasswordsOptInVisible": passwordsVisible
        ])
    }

    /// A switch's on state, as Accessibility reports it.
    private static func sidebarSwitchValue(_ element: AXUIElement) -> Bool? {
        let value = attribute(element, kAXValueAttribute)
        if let flag = value as? Bool { return flag }
        if let number = value as? Int { return number != 0 }
        return nil
    }

    /// The one control (not static text) labelled `label` in the focused window.
    private static func sidebarLabelledNow(_ label: String, app: AXUIElement, pid: Int32) throws -> AXUIElement? {
        guard let window = focusedWindow(app, pid: pid) else { return nil }
        var pending = [window]
        var visited = 0
        var found: AXUIElement?
        while let element = pending.popLast(), visited < 8192 {
            visited += 1
            if hasLabel(element, label), attribute(element, kAXRoleAttribute) as? String != kAXStaticTextRole {
                guard found == nil else { throw ProbeError("several controls are labelled \(label)") }
                found = element
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return found
    }

    private static func sidebarLabelled(_ label: String, app: AXUIElement, pid: Int32,
                                        until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(until: deadline, failure: "no control is labelled \(label)") {
            try sidebarLabelledNow(label, app: app, pid: pid)
        }
    }

    /// Waits until an element with `label` (any role) shows or leaves.
    private static func sidebarWaitLabel(_ label: String, present: Bool, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "\(label) did not \(present ? "show" : "close")") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            var pending = [window]
            var visited = 0
            var found = false
            while let element = pending.popLast(), visited < 8192, !found {
                visited += 1
                found = hasLabel(element, label)
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return found == present ? true : nil
        }
    }
}
