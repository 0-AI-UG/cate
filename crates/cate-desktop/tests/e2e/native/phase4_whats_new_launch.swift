import AppKit
import ApplicationServices
import Darwin
import Foundation

private struct ProbeFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
struct ReleaseNotesLaunchProbe {
    @MainActor
    static func main() async {
        do {
            try await verifyLaunch()
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func verifyLaunch() async throws {
        let args = CommandLine.arguments
        guard args.count == 5 else {
            throw ProbeFailure("expected the signed executable, private fixture root, fixture release key and version")
        }
        let display = CGMainDisplayID()
        let session = CGSessionCopyCurrentDictionary() as? [String: Any] ?? [:]
        guard CGDisplayIsActive(display) != 0, CGDisplayIsAsleep(display) == 0,
              session[kCGSessionOnConsoleKey as String] as? Bool == true,
              session[kCGSessionLoginDoneKey as String] as? Bool == true,
              session["CGSSessionScreenIsLocked"] as? Bool != true else {
            throw ProbeFailure("the macOS console requires an awake display and an unlocked logged-in session")
        }
        guard AXIsProcessTrusted() else {
            throw ProbeFailure("Accessibility permission is required for the native What's New probe")
        }
        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let state = root.appendingPathComponent("data/device/ui-state.json")
        let close = "Hide What's New"
        let welcome = "Open Folder…"
        let release = "Cate \(args[4])"
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw ProbeFailure("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }

        try await withDesktop(executable: args[1], root: root, key: args[3], output: output) { app in
            try await wait("the update launch did not reach Welcome", seconds: 12) {
                find(welcome, in: app) != nil || find(close, in: app) != nil
            }
            try await wait("the update launch did not automatically show What's New", seconds: 2) {
                find(close, in: app) != nil
            }
            try await wait("What's New did not expose the current release heading", seconds: 4) {
                find(release, in: app) != nil
            }
            guard let button = find(close, in: app),
                  AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
                throw ProbeFailure("could not dismiss the mounted What's New")
            }
            try await wait("dismissal did not return to Welcome", seconds: 4) {
                find(close, in: app) == nil && find(welcome, in: app) != nil
            }
            try await wait("the current release version was not saved", seconds: 4) {
                guard let data = try? Data(contentsOf: state),
                      let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                    return false
                }
                return json["whatsNewSeenVersion"] as? String == args[4]
            }
        }

        try await withDesktop(executable: args[1], root: root, key: args[3], output: output) { app in
            try await wait("the second launch did not reach Welcome", seconds: 12) {
                find(welcome, in: app) != nil
            }
            for _ in 0..<20 {
                guard find(close, in: app) == nil else {
                    throw ProbeFailure("the acknowledged release showed What's New again")
                }
                try await Task.sleep(for: .milliseconds(50))
            }
        }
    }

    @MainActor
    private static func withDesktop(
        executable: String, root: URL, key: String, output: FileHandle,
        run: (AXUIElement) async throws -> Void
    ) async throws {
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: "/usr/bin/sandbox-exec")
        desktop.arguments = ["-p", "(version 1) (allow default) (deny network-outbound)", executable]
        desktop.currentDirectoryURL = root
        desktop.environment = [
            "HOME": root.appendingPathComponent("home").path,
            "PATH": "/usr/bin:/bin",
            "CATE_DESKTOP_DATA_ROOT": root.appendingPathComponent("data").path,
            "CATE_DESKTOP_ENGINE_ROOT": root.appendingPathComponent("engines").path,
            "CATE_DESKTOP_RELEASE_KEY": key,
        ]
        desktop.standardInput = FileHandle.nullDevice
        desktop.standardOutput = FileHandle.nullDevice
        desktop.standardError = output
        try desktop.run()
        defer {
            if desktop.isRunning {
                desktop.terminate()
                for _ in 0..<50 where desktop.isRunning { usleep(20_000) }
                if desktop.isRunning { _ = kill(desktop.processIdentifier, SIGKILL) }
            }
            desktop.waitUntilExit()
        }
        let app = AXUIElementCreateApplication(desktop.processIdentifier)
        guard AXUIElementSetMessagingTimeout(app, 0.25) == .success else {
            throw ProbeFailure("could not bound desktop Accessibility calls")
        }
        try await run(app)
    }

    private static func find(_ name: String, in app: AXUIElement) -> AXUIElement? {
        func attribute(_ name: String, of element: AXUIElement) -> CFTypeRef? {
            var value: CFTypeRef?
            guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else {
                return nil
            }
            return value
        }
        var pending = attribute(kAXWindowsAttribute, of: app) as? [AXUIElement] ?? []
        for _ in 0..<256 {
            guard let element = pending.popLast() else { break }
            if [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                attribute($0, of: element) as? String == name
            }) {
                return element
            }
            pending.append(contentsOf: attribute(kAXChildrenAttribute, of: element) as? [AXUIElement] ?? [])
        }
        return nil
    }

    @MainActor
    private static func wait(_ failure: String, seconds: Int64, until: () -> Bool) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(seconds))
        repeat {
            if until() { return }
            try await Task.sleep(for: .milliseconds(50))
        } while clock.now < deadline
        throw ProbeFailure(failure)
    }
}
