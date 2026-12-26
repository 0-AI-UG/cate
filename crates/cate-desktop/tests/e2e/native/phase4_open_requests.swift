import AppKit
import ApplicationServices
import Darwin
import Foundation

private struct ProbeFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@MainActor
private final class PendingOpen {
    var result: Result<NSRunningApplication, Error>?
}

@main
struct OpenRequestsProbe {
    @MainActor
    static func main() async {
        do {
            try await verifyOpenRequests()
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func verifyOpenRequests() async throws {
        let args = CommandLine.arguments
        guard args.count == 4 else {
            throw ProbeFailure("expected a private signed bundle, fixture root and fixture release key")
        }
        let display = CGMainDisplayID()
        let session = CGSessionCopyCurrentDictionary() as? [String: Any] ?? [:]
        guard CGDisplayIsActive(display) != 0, CGDisplayIsAsleep(display) == 0,
              session[kCGSessionOnConsoleKey as String] as? Bool == true,
              session[kCGSessionLoginDoneKey as String] as? Bool == true,
              session["CGSSessionScreenIsLocked"] as? Bool != true, AXIsProcessTrusted() else {
            throw ProbeFailure("native open requests require an unlocked console and Accessibility permission")
        }

        let bundle = URL(fileURLWithPath: args[1], isDirectory: true).resolvingSymlinksInPath()
        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let environment = [
            "HOME": root.appendingPathComponent("home").path,
            "PATH": "/usr/bin:/bin",
            "CATE_DESKTOP_DATA_ROOT": root.appendingPathComponent("data").path,
            "CATE_DESKTOP_ENGINE_ROOT": root.appendingPathComponent("engines").path,
            "CATE_DESKTOP_RELEASE_KEY": args[3],
        ]
        func owns(_ app: NSRunningApplication) -> Bool {
            app.bundleURL?.resolvingSymlinksInPath() == bundle
        }
        defer {
            // The Rust fixture gives this application copy its own bundle id.
            for app in NSWorkspace.shared.runningApplications where owns(app) && !app.isTerminated {
                _ = app.forceTerminate()
            }
        }

        let coldLink = "cate-beta://pair?r=abc&s=cold-fixture"
        let warmLink = "cate-beta://pair?r=def&s=warm-fixture"
        let desktop = try await open(coldLink, in: bundle, with: environment, cold: true)
        guard owns(desktop) else { throw ProbeFailure("Launch Services selected a different application bundle") }
        let app = AXUIElementCreateApplication(desktop.processIdentifier)
        guard AXUIElementSetMessagingTimeout(app, 0.25) == .success else {
            throw ProbeFailure("could not bound desktop Accessibility calls")
        }
        try await assertPrefill(in: app)
        guard let coldWindow = windows(app).first, windows(app).count == 1 else {
            throw ProbeFailure("cold pairing delivery must use the single main window")
        }
        try press("Cancel", in: app)
        try await wait("cancelling Join did not fold the pairing field") {
            find("Pairing code", in: app) == nil && find("Open Folder…", in: app) != nil
        }

        let warm = try await open(warmLink, in: bundle, with: environment, cold: false)
        guard owns(warm), warm.processIdentifier == desktop.processIdentifier else {
            throw ProbeFailure("later pairing delivery launched another application process")
        }
        try await assertPrefill(in: app)
        guard let warmWindow = windows(app).first, windows(app).count == 1, CFEqual(coldWindow, warmWindow) else {
            throw ProbeFailure("later pairing delivery did not reuse the original main window")
        }
        guard desktop.terminate() else {
            throw ProbeFailure("could not request graceful exit of the private desktop")
        }
        try await wait("the private desktop did not exit") { desktop.isTerminated }
    }

    @MainActor
    private static func open(
        _ link: String, in bundle: URL, with environment: [String: String], cold: Bool
    ) async throws -> NSRunningApplication {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.environment = environment
        configuration.createsNewApplicationInstance = cold
        let reply = PendingOpen()
        NSWorkspace.shared.open([URL(string: link)!], withApplicationAt: bundle, configuration: configuration) { app, error in
            Task { @MainActor in
                if let app {
                    reply.result = .success(app)
                } else {
                    reply.result = .failure(error ?? ProbeFailure("Launch Services returned no application"))
                }
            }
        }
        try await wait("Launch Services did not return from the pairing URL request") { reply.result != nil }
        return try reply.result!.get()
    }

    @MainActor
    private static func assertPrefill(in app: AXUIElement) async throws {
        let invalid = "invalid Direct pairing invitation"
        try await wait("the pairing event did not mount Join Workspace") {
            find("Pairing code", in: app) != nil && find("Join workspace", in: app) != nil
        }
        guard find(invalid, in: app) == nil else {
            throw ProbeFailure("the shell tried to join before confirmation")
        }
        // The secure field hides its AX value. A synthetic invalid URL must
        // reach local parsing rather than the empty-field check.
        try press("Join workspace", in: app)
        try await wait("the mounted pairing input did not supply the synthetic URL") {
            find(invalid, in: app) != nil
        }
    }

    private static func press(_ name: String, in app: AXUIElement) throws {
        guard let button = find(name, in: app),
              AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
            throw ProbeFailure("could not press \(name)")
        }
    }

    private static func attribute(_ name: String, of element: AXUIElement) -> CFTypeRef? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else { return nil }
        return value
    }

    private static func windows(_ app: AXUIElement) -> [AXUIElement] {
        attribute(kAXWindowsAttribute, of: app) as? [AXUIElement] ?? []
    }

    private static func find(_ name: String, in app: AXUIElement) -> AXUIElement? {
        var pending = windows(app)
        for _ in 0..<256 {
            guard let element = pending.popLast() else { break }
            if [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: {
                attribute($0, of: element) as? String == name
            }) {
                return element
            }
            pending.append(contentsOf: attribute(kAXChildrenAttribute, of: element) as? [AXUIElement] ?? [])
        }
        return nil
    }

    @MainActor
    private static func wait(_ failure: String, until: () -> Bool) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(12))
        repeat {
            if until() { return }
            try await Task.sleep(for: .milliseconds(50))
        } while clock.now < deadline
        throw ProbeFailure(failure)
    }
}
