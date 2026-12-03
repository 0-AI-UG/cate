import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// A runtime at the next wire version shows what is incompatible and
    /// Retry instead of an indefinite connecting state. Once the fixture has
    /// replaced it with a compatible runtime, Retry opens the workspace.
    static func verifyRuntimeMismatch(pid: Int32, report: URL, runtimeCompatibility: String,
                                      appCompatibility: String, appRelease: String) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(62))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let runtimeLine = "Workspace runtime: Cate 0.0.0, compatibility \(runtimeCompatibility)"
        let appLine = "This app: Cate \(appRelease), compatibility \(appCompatibility)"
        let message = "This workspace runs a newer Cate runtime than this app. Update Cate to open it."

        let shown = try await desktopControl(runtimeLine, role: kAXStaticTextRole, app: app, pid: pid,
                                             until: deadline, activate: true, maximumWait: .seconds(30))
        for label in [appLine, message] {
            guard try unique(in: shown.window, pid: pid, role: kAXStaticTextRole, label: label) != nil else {
                throw ProbeError("the runtime mismatch did not show \"\(label)\"")
            }
        }
        guard try unique(in: shown.window, pid: pid, role: kAXButtonRole, label: "Back to Workspaces") != nil else {
            throw ProbeError("the runtime mismatch did not offer Back to Workspaces")
        }
        trace("the owned window named both wire versions")
        guard let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the runtime mismatch was not in an on-screen Cate window")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("runtime-mismatch.png"),
                                           emitSummary: false, until: deadline, desktop: true,
                                           expectedLabels: [], windowID: windowID)
        let retry = try await desktopControl("Retry", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        guard CFEqual(retry.window, shown.window) else {
            throw ProbeError("Retry was not in the window showing the runtime mismatch")
        }

        // Hand over to the fixture, which replaces the runtime and reports back.
        try Data().write(to: report.appendingPathComponent("runtime-mismatch-shown"))
        let ready = report.appendingPathComponent("runtime-compatible-ready")
        let _: Bool = try await waitFor(until: deadline,
                                        failure: "the fixture never served a compatible runtime") {
            FileManager.default.fileExists(atPath: ready.path) ? true : nil
        }
        let current = try await desktopControl("Retry", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try press(current.element, until: deadline, name: "Retry")

        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("runtime-retried.png"),
                                           until: deadline, desktop: true,
                                           expectedLabels: ["Fixture Canvas", "Left Fixture Panel", "Right Fixture Panel"],
                                           windowID: windowID)
        guard let window = focusedWindow(app, pid: pid), ownedWindowIDs(pid: pid) == [windowID],
              try unique(in: window, pid: pid, role: kAXStaticTextRole, label: runtimeLine) == nil,
              try unique(in: window, pid: pid, role: kAXButtonRole, label: "Retry") == nil else {
            throw ProbeError("Retry did not replace the runtime mismatch with the workspace")
        }
        trace("Retry opened the workspace from the compatible runtime")
    }
}
