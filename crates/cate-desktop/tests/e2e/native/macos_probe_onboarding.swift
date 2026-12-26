import AppKit
import ApplicationServices
import Foundation

/// The first-run tour: Help > Show Tutorial replays it from its first card,
/// Next walks every step (the palette step holds the command palette open),
/// Get started completes it and Skip tour completes a replay. Completion
/// persists as `onboardingCompleted` in the device's `ui-state.json`. The
/// data root is seeded with the tour completed, so it starts hidden.
@available(macOS 14.0, *)
extension MacOSProbeInput {
    private struct TutorialReport: Encodable {
        var steps: [String] = []
    }

    /// The tour's card titles in order (the card is labelled with its title).
    private static let tutorialTitles = [
        "Your infinite canvas", "Add anything", "Your workspaces", "One shortcut for everything", "You’re all set",
    ]

    static func verifyTutorial(pid: Int32, report: URL, data: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(90))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let uiState = data.appendingPathComponent("device/ui-state.json")
        var summary = TutorialReport()
        func step(_ name: String) {
            summary.steps.append(name)
            trace("tutorial step passed: \(name)")
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(30))
        try await tutorialWaitLabel("Skip tour", present: false, app: app, pid: pid, until: deadline)
        guard try tutorialCompleted(uiState) == true else {
            throw ProbeError("the seeded data root did not mark the tour completed")
        }
        step("the seeded tour stays hidden")

        // Show Tutorial resets completion and starts from the first card.
        try await tutorialPressMenu("Help", "Show Tutorial", app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel(tutorialTitles[0], present: true, app: app, pid: pid, until: deadline)
        try await tutorialWaitCompleted(false, uiState, until: deadline)
        step("Help > Show Tutorial shows the first card and resets completion")

        for (index, title) in tutorialTitles.enumerated() {
            try await tutorialWaitLabel(title, present: true, app: app, pid: pid, until: deadline)
            let palette = title == "One shortcut for everything"
            try await tutorialWaitLabel("Command palette", present: palette, app: app, pid: pid, until: deadline)
            try await tutorialWaitLabel("Previous", present: index > 0, app: app, pid: pid, until: deadline)
            let last = index == tutorialTitles.count - 1
            try await pressDesktopControl(last ? "Get started" : "Next", app: app, pid: pid, until: deadline)
            try await tutorialWaitLabel(title, present: false, app: app, pid: pid, until: deadline)
            step("card \(index + 1): \(title)\(palette ? " with the command palette open" : "")")
        }
        try await tutorialWaitLabel("Skip tour", present: false, app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel("Command palette", present: false, app: app, pid: pid, until: deadline)
        try await tutorialWaitCompleted(true, uiState, until: deadline)
        step("Get started closes the tour and persists completion")

        // A replay: Next then Previous returns to the first card; Skip tour
        // also completes the tour.
        try await tutorialPressMenu("Help", "Show Tutorial", app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel(tutorialTitles[0], present: true, app: app, pid: pid, until: deadline)
        try await tutorialWaitCompleted(false, uiState, until: deadline)
        for (flags, name): (CGEventFlags, String) in [
            ([], "Skip tour"), ([], "Next"), (.maskShift, "Skip tour"), ([], "Next"),
        ] {
            try await pressShortcut(48, flags: flags, app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, ContinuousClock().now.advanced(by: .seconds(4))),
                failure: "the tutorial did not focus \(name) with Tab"
            ) {
                guard let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                      attribute(focused, kAXRoleAttribute) as? String == kAXButtonRole,
                      hasLabel(focused, name) else { return nil }
                return true
            }
        }
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel(tutorialTitles[1], present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Previous", app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel(tutorialTitles[0], present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Skip tour", app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel(tutorialTitles[0], present: false, app: app, pid: pid, until: deadline)
        try await tutorialWaitLabel("Skip tour", present: false, app: app, pid: pid, until: deadline)
        try await tutorialWaitCompleted(true, uiState, until: deadline)
        step("Tab stays in the tutorial, Return presses Next, and Skip tour persists completion")

        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("tutorial.png"),
                                           emitSummary: false, until: deadline, desktop: true, expectedLabels: [])
        try MacOSWindowProbe.printJSON(summary)
    }

    /// `onboardingCompleted` in the device's shell state (absent reads false),
    /// or `nil` while the file is missing or mid-write.
    private static func tutorialCompleted(_ file: URL) throws -> Bool? {
        guard let bytes = try? Data(contentsOf: file),
              let state = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any] else { return nil }
        return state["onboardingCompleted"] as? Bool ?? false
    }

    private static func tutorialWaitCompleted(_ completed: Bool, _ file: URL,
                                              until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "ui-state.json did not record onboardingCompleted \(completed)") {
            try tutorialCompleted(file) == completed ? true : nil
        }
    }

    /// Presses a menu bar item while Cate is frontmost, as a click would.
    private static func tutorialPressMenu(_ menu: String, _ item: String, app: AXUIElement, pid: Int32,
                                          until deadline: ContinuousClock.Instant) async throws {
        let element: AXUIElement = try await waitFor(until: deadline, failure: "\(menu) > \(item) is not enabled") {
            guard focusedWindow(app, pid: pid) != nil,
                  let raw = attribute(app, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
                if let process = NSRunningApplication(processIdentifier: pid) { _ = process.activate() }
                return nil
            }
            let bar = raw as! AXUIElement
            for top in attribute(bar, kAXChildrenAttribute) as? [AXUIElement] ?? []
            where attribute(top, kAXTitleAttribute) as? String == menu {
                for list in attribute(top, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
                    for entry in attribute(list, kAXChildrenAttribute) as? [AXUIElement] ?? []
                    where attribute(entry, kAXTitleAttribute) as? String == item
                        && attribute(entry, kAXEnabledAttribute) as? Bool == true {
                        return entry
                    }
                }
            }
            return nil
        }
        try press(element, until: deadline, name: "\(menu) > \(item)")
    }

    /// Waits until an element labelled `label` (any role) shows or leaves.
    private static func tutorialWaitLabel(_ label: String, present: Bool, app: AXUIElement, pid: Int32,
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
