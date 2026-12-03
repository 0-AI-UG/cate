import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSWindowProbe {
    @MainActor
    static func exerciseSkillSources(pid: pid_t, report: URL,
                                     until deadline: ContinuousClock.Instant) async throws {
        let app = AXUIElementCreateApplication(pid)
        try MacOSProbeInput.boundMessaging(app)

        func press(_ label: String, activate: Bool = false) async throws {
            try await MacOSProbeInput.pressDesktopControl(label, app: app, pid: pid,
                                                          until: deadline, activate: activate)
        }

        func see(_ label: String, role: String = kAXStaticTextRole) async throws {
            _ = try await MacOSProbeInput.desktopControl(label, role: role, app: app,
                                                         pid: pid, until: deadline)
        }

        func edit(_ label: String, from: String = "", to: String) async throws {
            try await MacOSProbeInput.replaceDesktopText(label, role: kAXTextFieldRole,
                                                         from: from, to: to, app: app,
                                                         pid: pid, until: deadline)
        }

        let empty = "No skill sources registered."
        let invalid = "https://github.com@outside.invalid/example/skills"
        let valid = "HTTPS://WWW.GITHUB.COM/Fixture/Workspace-Skills.git/"
        let repository = "fixture/workspace-skills"
        let details = "release/Stable · skills/example"

        try await press("Settings", activate: true)
        try await press("Agents settings")
        try await press("Skill Sources")
        try await see(empty)
        try await edit("GitHub repository", to: invalid)
        try await press("Add Source")
        try await see("Enter a GitHub repository and a valid optional ref and subdirectory.")
        try await press("Reload Sources")
        try await see(empty)

        try await edit("GitHub repository", from: invalid, to: valid)
        try await edit("Git ref", to: "release/Stable")
        try await edit("Skill subdirectory", to: "skills/example")
        try await press("Add Source")
        try await see(repository)
        try await see(details)
        try await see("Refresh Source", role: kAXButtonRole)
        try await press("Hide Skill Sources")
        try await press("Settings")
        try await press("Agents settings")
        try await press("Skill Sources")
        try await see(repository)
        try await see(details)
        try await capture(pid: pid, to: report.appendingPathComponent("registered-skill-source.png"),
                          emitSummary: false, until: deadline, desktop: true, expectedLabels: [])

        let removal = "Remove \(repository) (skills/example) from skill sources?"
        try await press("Remove Source")
        try await see(removal)
        try await press("Cancel Removal")
        try await press("Hide Skill Sources")
        try await press("Settings")
        try await press("Agents settings")
        try await press("Skill Sources")
        try await see(repository)
        try await press("Remove Source")
        try await see(removal)
        try await press("Confirm Removal")
        try await see("Source removed.")
        try await press("Hide Skill Sources")
        try await press("Settings")
        try await press("Agents settings")
        try await press("Skill Sources")
        try await see(empty)
        try printJSON([
            "canceledRemovalRetainsSource": true,
            "confirmationRequiredToRemoveSource": true,
            "invalidSourceRejected": true,
            "normalizedSourceRetainedAfterReopening": true,
            "optionalReferenceAndDirectoryRetained": true,
            "refreshControlAvailable": true,
            "removedSourceAbsentAfterReopening": true,
        ])
    }
}
