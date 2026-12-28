import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

private struct StartupFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
struct StartupPerformanceProbe {
    @MainActor
    static func main() async {
        do {
            try await measureStartup()
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func measureStartup() async throws {
        let arguments = CommandLine.arguments
        guard arguments.count == 4 else {
            throw StartupFailure("expected the signed executable, a private fixture root, and a fixture release key")
        }
        guard AXIsProcessTrusted(), CGPreflightScreenCaptureAccess() else {
            throw StartupFailure("the startup probe needs Accessibility and window capture on the unlocked console")
        }

        let clock = ContinuousClock()
        let started = clock.now
        let deadline = started.advanced(by: .seconds(15))
        let root = URL(fileURLWithPath: arguments[2], isDirectory: true)
        let data = root.appendingPathComponent("data", isDirectory: true)
        let devices = data.appendingPathComponent("device", isDirectory: true)
        let home = root.appendingPathComponent("home", isDirectory: true)
        let engines = root.appendingPathComponent("engines", isDirectory: true)
        for directory in [devices, home, engines] {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
        }
        let state = #"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#
        try Data(state.utf8).write(to: devices.appendingPathComponent("ui-state.json"), options: .atomic)

        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw StartupFailure("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }

        let desktop = Process()
        desktop.currentDirectoryURL = root
        var environment = [
            "HOME": home.path,
            "PATH": "/usr/bin:/bin",
            "CATE_DESKTOP_DATA_ROOT": data.path,
            "CATE_DESKTOP_ENGINE_ROOT": engines.path,
            "CATE_DESKTOP_RELEASE_KEY": arguments[3],
        ]
        let isolatedUsageSink = ProcessInfo.processInfo.environment["CATE_FIXTURE_STARTUP_CAPTURE_PORT"]
            .flatMap(UInt16.init).flatMap { $0 == 0 ? nil : $0 }
        if let port = isolatedUsageSink {
            let profile = """
            (version 1)
            (allow default)
            (deny network-outbound)
            (allow network-outbound (remote tcp (param "endpoint")))
            """
            desktop.executableURL = URL(fileURLWithPath: "/usr/bin/sandbox-exec")
            desktop.arguments = ["-D", "endpoint=localhost:\(port)", "-p", profile, arguments[1]]
            environment["CATE_TELEMETRY_ENDPOINT"] = "http://127.0.0.1:\(port)/events"
        } else {
            desktop.executableURL = URL(fileURLWithPath: arguments[1])
        }
        desktop.environment = environment
        desktop.standardInput = FileHandle.nullDevice
        desktop.standardOutput = FileHandle.nullDevice
        desktop.standardError = output
        try desktop.run()
        defer {
            if desktop.isRunning {
                desktop.terminate()
                for _ in 0..<50 where desktop.isRunning { usleep(20_000) }
                if desktop.isRunning { _ = kill(desktop.processIdentifier, SIGKILL) }
                desktop.waitUntilExit()
            }
        }

        let pid = desktop.processIdentifier
        let app = AXUIElementCreateApplication(pid)
        guard AXUIElementSetMessagingTimeout(app, 0.25) == .success else {
            throw StartupFailure("could not bound desktop Accessibility calls")
        }
        try await wait(until: deadline, for: "painted Welcome window and Open Folder… control") {
            if NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
                _ = NSRunningApplication(processIdentifier: pid)?.activate()
                return false
            }
            return onScreen(pid) && contains("Open Folder…", in: app)
        }
        guard !contains("Recent workspaces", in: app),
              !contains("Skip tour", in: app) else {
            throw StartupFailure("the startup fixture did not open a fresh workspace-free Welcome screen")
        }
        try await waitForPaintedMarker("Shared with you", pid: pid, until: deadline)
        if ProcessInfo.processInfo.environment["CATE_FIXTURE_STARTUP_SINGLE_JOIN"] == "1" {
            try await verifySingleJoin(app: app, pid: pid, until: deadline)
            return
        }
        let windowReady = clock.now

        try press("Connect to a Computer…", in: app, pid: pid)
        do {
            try await wait(until: deadline, for: "the workspace pairing field") {
                control("Join workspace", in: app, role: kAXButtonRole) != nil
            }
        } catch {
            let names = ["Open Folder…", "Connect to a Computer…", "Join workspace", "Pairing code"]
            let shown = names.filter { contains($0, in: app) }
            throw StartupFailure("Welcome rendered in \(milliseconds(started.duration(to: windowReady))) ms, then the Join action left visible controls \(shown)")
        }
        try press("Cancel", in: app, pid: pid)
        try await wait(until: deadline, for: "the folded pairing field") {
            !contains("Pairing code", in: app) && contains("Connect to a Computer…", in: app) && onScreen(pid)
        }
        let interactive = clock.now
        guard interactive < deadline else {
            throw StartupFailure("the native shell crossed the 15-second interaction budget")
        }
        if isolatedUsageSink != nil {
            try await Task.sleep(for: .milliseconds(500))
        }
        var evidence: [String: Any] = [
            "paintedWelcomeMs": milliseconds(started.duration(to: windowReady)),
            "interactiveMs": milliseconds(started.duration(to: interactive)),
            "workspaceOpened": false,
            "windowPaintedOnScreen": true,
            "welcomeRespondedToActions": true,
        ]
        if isolatedUsageSink != nil {
            evidence["isolatedUsageSink"] = true
        }
        let json = try JSONSerialization.data(withJSONObject: evidence, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    @MainActor
    private static func verifySingleJoin(app: AXUIElement, pid: pid_t,
                                         until deadline: ContinuousClock.Instant) async throws {
        func windows() -> [AXUIElement] {
            attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
        }
        let initialWindows = windows()
        guard initialWindows.count == 1, let welcome = initialWindows.first,
              controls("Open Folder…", in: [welcome], role: kAXButtonRole, limit: 2).count == 1,
              !contains("Pairing code", in: app) else {
            throw StartupFailure("the empty device did not present a single welcome picker")
        }

        try click("Connect to a Computer…", in: app, pid: pid)
        try await wait(until: deadline, for: "the mounted pairing form") {
            control("Join workspace", in: app, role: kAXButtonRole) != nil && contains("Pairing code", in: app)
        }
        try await waitForPaintedMarker("Join workspace", pid: pid, until: deadline)
        let joinedWindows = windows()
        // Legacy `InlineJoinForm`: the field opens in place of its picker row.
        guard joinedWindows.count == 1, let joined = joinedWindows.first, CFEqual(welcome, joined),
              controls("Open Folder…", in: [joined], role: kAXButtonRole, limit: 2).count == 1,
              !contains("Connect to a Computer…", in: app),
              controls("Pairing code", in: [joined], role: kAXTextFieldRole, limit: 2).count == 1,
              controls("Join workspace", in: [joined], role: kAXButtonRole, limit: 2).count == 1,
              controls("Cancel", in: [joined], role: kAXButtonRole, limit: 2).count == 1 else {
            throw StartupFailure("Join did not open exactly one inline form in the picker of the same window")
        }

        try click("Cancel", in: app, pid: pid)
        try await wait(until: deadline, for: "the picker row restored on Cancel") {
            let restored = windows()
            return restored.count == 1 && restored.first.map { CFEqual(welcome, $0) } == true
                && contains("Open Folder…", in: app) && !contains("Pairing code", in: app)
        }
        print(#"{"singleJoinForm":true}"#)
    }

    private static func waitForPaintedMarker(_ marker: String, pid: pid_t,
                                             until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        while clock.now < deadline {
            let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            if let window = content.windows.first(where: { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }) {
                let filter = SCContentFilter(desktopIndependentWindow: window)
                let config = SCStreamConfiguration()
                config.width = Int(window.frame.width * CGFloat(filter.pointPixelScale))
                config.height = Int(window.frame.height * CGFloat(filter.pointPixelScale))
                config.showsCursor = false
                let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
                let request = VNRecognizeTextRequest()
                request.recognitionLevel = .accurate
                request.usesLanguageCorrection = false
                try VNImageRequestHandler(cgImage: image).perform([request])
                let normalize = { (text: String) in text.filter { $0.isLetter || $0.isNumber }.uppercased() }
                let expected = normalize(marker)
                if (request.results ?? []).contains(where: {
                    $0.topCandidates(1).first.map { normalize($0.string) == expected } ?? false
                }) {
                    return
                }
            }
            try await clock.sleep(for: .milliseconds(50))
        }
        throw StartupFailure("the desktop did not paint the expected text \(marker)")
    }

    private static func milliseconds(_ elapsed: Duration) -> Double {
        Double(elapsed.components.seconds) * 1_000 + Double(elapsed.components.attoseconds) / 1e15
    }

    private static func wait(until deadline: ContinuousClock.Instant, for milestone: String,
                             _ ready: () -> Bool) async throws {
        let clock = ContinuousClock()
        while clock.now < deadline {
            if ready() { return }
            try await clock.sleep(for: .milliseconds(30))
        }
        throw StartupFailure("the native deadline expired before \(milestone)")
    }

    private static func onScreen(_ pid: pid_t) -> Bool {
        guard let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                     kCGNullWindowID) as? [[String: Any]] else { return false }
        return windows.contains {
            ($0[kCGWindowOwnerPID as String] as? Int32) == pid && ($0[kCGWindowLayer as String] as? Int) == 0
        }
    }

    private static func contains(_ label: String, in app: AXUIElement) -> Bool {
        control(label, in: app) != nil
    }

    private static func control(_ label: String, in app: AXUIElement, role: String? = nil) -> AXUIElement? {
        let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
        return controls(label, in: windows, role: role, limit: 1).first
    }

    private static func controls(_ label: String, in roots: [AXUIElement], role: String?,
                                 limit: Int) -> [AXUIElement] {
        var pending = roots
        var matches: [AXUIElement] = []
        for _ in 0..<768 {
            guard let element = pending.popLast() else { break }
            if role == nil || attribute(element, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   (attribute(element, $0) as? String) == label
               }) {
                matches.append(element)
                if matches.count == limit { break }
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return pending.isEmpty || matches.count == limit ? matches : []
    }

    private static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var result: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &result) == .success ? result : nil
    }

    @MainActor
    private static func click(_ label: String, in app: AXUIElement, pid: pid_t) throws {
        guard CGPreflightPostEventAccess(),
              NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let button = control(label, in: app, role: kAXButtonRole),
              let position = attribute(button, kAXPositionAttribute), CFGetTypeID(position) == AXValueGetTypeID(),
              let bounds = attribute(button, kAXSizeAttribute), CFGetTypeID(bounds) == AXValueGetTypeID() else {
            throw StartupFailure("the focused desktop did not expose a clickable \(label) control")
        }
        var point = CGPoint.zero
        var size = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
              AXValueGetValue(bounds as! AXValue, .cgSize, &size), size.width > 0, size.height > 0 else {
            throw StartupFailure("\(label) has no native pointer target")
        }
        point.x += size.width / 2
        point.y += size.height / 2
        var hit: AXUIElement?
        var owner: pid_t = 0
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(),
                                               Float(point.x), Float(point.y), &hit) == .success,
              let hit, AXUIElementGetPid(hit, &owner) == .success, owner == pid else {
            throw StartupFailure("\(label) is obscured by a different native window")
        }
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                      mouseButton: .left) else {
                throw StartupFailure("could not construct pointer input for \(label)")
            }
            event.post(tap: .cghidEventTap)
        }
    }

    @MainActor
    private static func press(_ label: String, in app: AXUIElement, pid: pid_t) throws {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let button = control(label, in: app, role: kAXButtonRole),
              AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
            throw StartupFailure("the focused desktop did not accept \(label)")
        }
    }
}
