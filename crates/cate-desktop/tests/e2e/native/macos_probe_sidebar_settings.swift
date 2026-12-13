import AppKit
import ApplicationServices
import Foundation

/// Settings › Agents › CLI: the master and control switches.
@available(macOS 14.0, *)
extension MacOSProbeInput {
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

    static func verifyCliSkillReinstall(workspace: URL, app: AXUIElement, pid: Int32,
                                        until deadline: ContinuousClock.Instant) async throws {
        let bundle = workspace.deletingLastPathComponent().appendingPathComponent("reinstall-skill-bundle")
        let expected = try Data(contentsOf: bundle.appendingPathComponent("skills/cate-cli/SKILL.md"))
        let target = workspace.appendingPathComponent(".codex/skills/cate-cli")
        let skill = target.appendingPathComponent("SKILL.md")
        let ownership = target.appendingPathComponent(".cate-skill.json")
        let neighbor = target.appendingPathComponent("notes.txt")
        let notes = Data("Keep this neighboring file.\n".utf8)
        let _: Bool = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(10))),
            failure: "the runtime did not seed the private bundled skill"
        ) {
            guard FileManager.default.fileExists(atPath: ownership.path),
                  (try? Data(contentsOf: skill)) == expected else { return nil }
            return true
        }
        try Data("An edit to the private bundled skill.\n".utf8).write(to: skill, options: .atomic)
        try notes.write(to: neighbor, options: .atomic)
        try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Hide Appearance", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Agents settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("CLI", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Reinstall skill", app: app, pid: pid, until: deadline)
        try await sidebarWaitLabel("Reinstalled for 1 agent target.", present: true, app: app, pid: pid, until: deadline)
        guard try Data(contentsOf: skill) == expected, try Data(contentsOf: neighbor) == notes else {
            throw ProbeError("Reinstall skill did not restore the bundle bytes and preserve the neighboring file")
        }
        try await pressDesktopControl("Hide CLI", app: app, pid: pid, until: deadline)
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
