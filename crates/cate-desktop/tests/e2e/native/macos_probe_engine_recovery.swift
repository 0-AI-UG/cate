import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyEngineRecovery(pid: Int32, report: URL) async throws {
        let start = ContinuousClock().now
        let deadline = start.advanced(by: .seconds(36))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let label = "Restore Engine 0.0.0"

        let offered = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, activate: true, maximumWait: .seconds(20))
        guard let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the recovery control was not in an on-screen Cate window")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("recovery-offered.png"),
                                           emitSummary: false, until: deadline, desktop: true,
                                           expectedLabels: [], windowID: windowID)
        let current = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        guard CFEqual(current.window, offered.window), ownedWindowIDs(pid: pid) == [windowID] else {
            throw ProbeError("the owned Cate window changed while capturing the recovery control")
        }
        try press(current.element, until: deadline, name: label)

        let restored: AXUIElement = try await waitFor(
            until: deadline, failure: "the owned Cate workspace never confirmed recovery"
        ) {
            guard let window = focusedWindow(app, pid: pid),
                  CFEqual(window, offered.window), ownedWindowIDs(pid: pid) == [windowID] else { return nil }
            return try unique(in: window, pid: pid, role: kAXStaticTextRole,
                              label: "Previous engine restored.")
        }
        trace("the owned workspace confirmed previous engine recovery")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("recovery-restored.png"),
                                           until: deadline, desktop: true,
                                           expectedLabels: ["Fixture Canvas", "Left Fixture Panel", "Right Fixture Panel"],
                                           windowID: windowID)
        guard let window = focusedWindow(app, pid: pid),
              CFEqual(window, offered.window), ownedWindowIDs(pid: pid) == [windowID],
              try unique(in: window, pid: pid, role: kAXButtonRole, label: label) == nil,
              let status = try unique(in: window, pid: pid, role: kAXStaticTextRole,
                                      label: "Previous engine restored."),
              CFEqual(status, restored) else {
            throw ProbeError("the owned Cate window did not clear the recovery control")
        }
    }
}
