import ApplicationServices
import Foundation

@main struct MacOSWatchDraftProbe {
    static func main() async {
        do {
            try DisplayState().requireInputSession()
            let args = Array(CommandLine.arguments.dropFirst())
            if args == ["preflight"] { return }
            guard args.count == 3, let pid = Int32(args[1]), pid > 0 else {
                throw ProbeError("expected <edit|blocked|save> <pid> <report-directory>")
            }
            guard #available(macOS 14.0, *) else {
                throw ProbeError("window capture requires macOS 14 or newer")
            }
            let deadline = ContinuousClock().now.advanced(by: .seconds(24))
            let app = AXUIElementCreateApplication(pid)
            try MacOSProbeInput.boundMessaging(app)
            let report = URL(fileURLWithPath: args[2], isDirectory: true)
            let original = "CATEWATCHORIGINAL\n"
            let edited = "CATEWATCHDRAFT\n"

            func press(_ label: String, activate: Bool = false) async throws {
                try await MacOSProbeInput.pressDesktopControl(label, app: app, pid: pid,
                                                                until: deadline, activate: activate)
            }

            switch args[0] {
            case "edit":
                try await press("Trust and open", activate: true)
                try await MacOSProbeInput.addFilesPanel(app: app, pid: pid, until: deadline)
                try await press("watch-draft.txt")
                for _ in 0..<3 {
                    let field = try await MacOSProbeInput.desktopControl("File contents", role: kAXTextAreaRole,
                        app: app, pid: pid, until: deadline, activate: true).element
                    let value = MacOSProbeInput.attribute(field, kAXValueAttribute) as? String
                    if value != edited {
                        var writable: DarwinBoolean = false
                        guard value == original,
                              AXUIElementIsAttributeSettable(field, kAXValueAttribute as CFString, &writable)
                                == .success, writable.boolValue,
                              AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, edited as CFString)
                                == .success else {
                            throw ProbeError("the fixture editor denied the native draft edit")
                        }
                    }
                    // Save is enabled only after the editor accepts the draft.
                    if (try? await MacOSProbeInput.waitEditorShortcut("Save", app: app, pid: pid,
                        until: deadline)) != nil {
                        return
                    }
                }
                throw ProbeError("the native draft edit did not enable Save")
            case "blocked":
                // This probe is a new process after a potentially lengthy
                // build. Resolve the owned native controls in the actual app.
                do {
                    try await MacOSProbeInput.waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
                } catch {
                    try? await MacOSWindowProbe.capture(pid: pid,
                        to: report.appendingPathComponent("blocked-draft-diagnostic.png"),
                        until: deadline, desktop: true, expectedLabels: [])
                    throw error
                }
                try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("blocked-draft.png"),
                    until: deadline, desktop: true, expectedLabels: ["CATEWATCHDRAFT"], matchWords: true)
            case "save":
                try await MacOSProbeInput.pressEditorShortcut("Save", app: app, pid: pid, until: deadline)
            default:
                throw ProbeError("unknown watch draft input phase")
            }
        } catch {
            FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
            exit(EXIT_FAILURE)
        }
    }
}
