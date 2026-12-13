import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

private struct ProbeFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

private struct PanSample: Encodable {
    let awayMs: Double
    let scheduledDelayMs: Int
    let observedFocusToInputMs: Double
    let inputToObservedGeometryMs: Double
    let inputToPresentedAnchorMs: Double?
    let desktopFrozenMs: Double?
    let outputStreamsStartedWhileFrozen: Int?
    let focusedIdleMs: Double?
    let deltaY: Double
    let inputCount = 1
}

@main
@MainActor
struct CanvasResumeProbe {
    private let clock = ContinuousClock()
    private let app: AXUIElement
    private let process: Process
    private let desktop: NSRunningApplication
    private let finder: NSRunningApplication

    static func main() async {
        do {
            try await run()
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    private static func run() async throws {
        let args = CommandLine.arguments
        guard [7, 8].contains(args.count), let terminalCount = Int(args[6]),
              AXIsProcessTrusted(), CGPreflightPostEventAccess() else {
            throw ProbeFailure("the Canvas probe needs a private fixture and native input permission")
        }
        let original = NSWorkspace.shared.frontmostApplication
        guard let finder = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").first else {
            throw ProbeFailure("Finder is unavailable as the second native application")
        }
        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let home = root.appendingPathComponent("home", isDirectory: true)
        let engines = root.appendingPathComponent("engines", isDirectory: true)
        let data = root.appendingPathComponent("d", isDirectory: true)
        let device = data.appendingPathComponent("device", isDirectory: true)
        for directory in [home, engines, device] {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
        }
        try Data(#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#.utf8)
            .write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)

        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw ProbeFailure("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: args[1])
        process.arguments = ["--workspace", args[4]]
        process.environment = [
            "HOME": home.path, "PATH": "/usr/bin:/bin",
            "CATE_DESKTOP_DATA_ROOT": data.path, "CATE_DESKTOP_ENGINE_ROOT": engines.path,
            "CATE_DESKTOP_RELEASE_KEY": args[3],
        ]
        process.currentDirectoryURL = root
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        process.standardError = output
        try process.run()
        defer {
            if process.isRunning {
                process.terminate()
                for _ in 0..<50 where process.isRunning { usleep(20_000) }
                if process.isRunning { _ = kill(process.processIdentifier, SIGKILL) }
                process.waitUntilExit()
            }
            _ = original?.activate()
        }
        let clock = ContinuousClock()
        let launchDeadline = clock.now.advanced(by: .seconds(18))
        let app = AXUIElementCreateApplication(process.processIdentifier)
        guard AXUIElementSetMessagingTimeout(app, 0.25) == .success else {
            throw ProbeFailure("could not bound the fixture Accessibility calls")
        }
        let desktop = try await wait(until: launchDeadline, for: "the signed desktop application") {
            NSRunningApplication(processIdentifier: process.processIdentifier)
        }
        let probe = CanvasResumeProbe(app: app, process: process, desktop: desktop, finder: finder)
        try await probe.readyLaunch(until: launchDeadline)
        let workspace = URL(fileURLWithPath: args[4], isDirectory: true)
        let ptyLog = workspace.appendingPathComponent("canvas-pty-pids")
        try await probe.createTerminals(terminalCount, ptyLog: ptyLog)
        let initialTerminals = try probe.liveTerminals(ptyLog)
        let browserAddress = args.count == 8 ? args[7] : nil
        let samples: [PanSample]
        let gestureProfiles: [NativeCanvasGesture]?
        if args[5] == "gesture-terminals" {
            gestureProfiles = try await probe.measureTerminalPans()
            samples = []
        } else {
            gestureProfiles = nil
            samples = try await probe.measure(args[5], root: root, browserAddress: browserAddress)
        }
        var completedRuntimeOutput: Int?
        if args[5] == "runtime-backlog" {
            let done = root.appendingPathComponent("canvas-runtime-output-done")
            completedRuntimeOutput = try probe.liveTerminals(done).count
        }
        guard try probe.liveTerminals(ptyLog) == initialTerminals else {
            throw ProbeFailure("the Canvas did not preserve its original PTYs through the gesture")
        }
        struct Evidence: Encodable {
            let mode: String
            let liveTerminals: Int
            let samples: [PanSample]
            let completedRuntimeOutput: Int?
            let browserDOMTiles: Int?
            let browserPainted: Bool?
            let gestureProfiles: [NativeCanvasGesture]?
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let tiles = browserAddress == nil ? nil : try Int(String(
            contentsOf: root.appendingPathComponent("canvas-browser-ready"), encoding: .utf8
        ))
        print(String(decoding: try encoder.encode(Evidence(mode: args[5], liveTerminals: terminalCount, samples: samples,
                                                          completedRuntimeOutput: completedRuntimeOutput,
                                                          browserDOMTiles: tiles, browserPainted: tiles == nil ? nil : true,
                                                          gestureProfiles: gestureProfiles)),
                     as: UTF8.self))
    }

    private func readyLaunch(until deadline: ContinuousClock.Instant) async throws {
        var nextActivation = clock.now
        let _: Bool = try await Self.wait(until: deadline, for: "the foreground Canvas toolbar") {
            if !self.foreground, self.clock.now >= nextActivation {
                _ = self.desktop.activate()
                nextActivation = self.clock.now.advanced(by: .milliseconds(500))
            }
            return self.foreground && self.button("Add Terminal") != nil ? true : nil
        }
    }

    private func createTerminals(_ count: Int, ptyLog: URL) async throws {
        for index in 1...count {
            let deadline = clock.now.advanced(by: .seconds(8))
            try press("Add Terminal")
            let spot = "Create new terminal at position 1"
            let _: Bool = try await Self.wait(until: deadline, for: "terminal placement \(index)") {
                self.button(spot) != nil ? true : nil
            }
            try press(spot)
            let _: Bool = try await Self.wait(until: deadline, for: "terminal PTY \(index)") {
                try self.liveTerminals(ptyLog).count == index ? true : nil
            }
        }
        if button("Hide Sidebar") != nil {
            try press("Hide Sidebar")
        }
        try key(18, flags: .maskCommand) // Zoom to Fit
        try await clock.sleep(for: .milliseconds(100))
        var previous: CGRect?
        let _: CGRect = try await Self.wait(until: clock.now.advanced(by: .seconds(4)),
                                            for: "settled Canvas geometry after Zoom to Fit") {
            guard let anchor = self.scene()?.anchor else { return nil }
            defer { previous = anchor }
            return anchor == previous ? anchor : nil
        }
    }

    private func liveTerminals(_ log: URL) throws -> Set<pid_t> {
        guard FileManager.default.fileExists(atPath: log.path) else { return [] }
        let lines = try String(contentsOf: log, encoding: .utf8).split(whereSeparator: \.isNewline)
        return Set(lines.compactMap { pid_t($0) }.filter { $0 > 0 && kill($0, 0) == 0 })
    }

    private func measure(_ mode: String, root: URL, browserAddress: String?) async throws -> [PanSample] {
        switch mode {
        case "browser-isolation":
            guard controlNamed("Browser page", role: kAXGroupRole) == nil,
                  let browserAddress, browserAddress.hasPrefix("http://127.0.0.1:") else {
                throw ProbeFailure("the paired measurement requires a Browser-free Canvas and a private Browser origin")
            }
            let without = try await pan(whileAway: nil, delayMs: 0, pixels: -24,
                                        recordPresentation: true, focusedIdle: .seconds(5))
            try await mountBrowser(root: root)
            let with = try await pan(whileAway: nil, delayMs: 0, pixels: 24,
                                     recordPresentation: true, focusedIdle: .seconds(5))
            try await verifyBrowserPixels(until: clock.now.advanced(by: .seconds(5)))
            return [without, with]
        case "runtime-stopped":
            try announce("canvas-runtime-ready", in: root)
            try await waitForMarker("canvas-runtime-stopped", in: root)
            let first = try await pan(whileAway: nil, delayMs: 0, pixels: -24)
            let continued = try await pan(whileAway: nil, delayMs: 0, pixels: -24)
            try announce("canvas-runtime-panned", in: root)
            try await waitForMarker("canvas-runtime-resumed", in: root)
            return [first, continued]
        case "runtime-backlog":
            let control = try await pan(whileAway: nil, delayMs: 0, pixels: -24,
                                        freeze: Backlog(root: root, generateOutput: false))
            let loaded = try await pan(whileAway: nil, delayMs: 0, pixels: 24,
                                       freeze: Backlog(root: root, generateOutput: true))
            return [control, loaded]
        case "return":
            return [try await pan(whileAway: .seconds(2), delayMs: 0, pixels: -48)]
        case "activation":
            var samples: [PanSample] = []
            for delay in [0, 50, 200] {
                samples.append(try await pan(whileAway: .seconds(10), delayMs: delay, pixels: -32))
                samples.append(try await pan(whileAway: .seconds(10), delayMs: delay, pixels: 32))
            }
            return samples
        case "presented-wheel":
            let focused = try await pan(whileAway: nil, delayMs: 0, pixels: -48, recordPresentation: true)
            let resumed = try await pan(whileAway: .seconds(2), delayMs: 0, pixels: 48, recordPresentation: true)
            return [focused, resumed]
        case "idle":
            let warm = try await pan(whileAway: nil, delayMs: 0, pixels: -48, recordPresentation: true)
            let resumed = try await pan(whileAway: .seconds(360), delayMs: 0, pixels: 48, recordPresentation: true)
            try await clock.sleep(for: .seconds(2))
            let control = try await pan(whileAway: nil, delayMs: 0, pixels: -48, recordPresentation: true)
            return [warm, resumed, control]
        default:
            throw ProbeFailure("unknown Canvas profile \(mode)")
        }
    }

    private func mountBrowser(root: URL) async throws {
        let deadline = clock.now.advanced(by: .seconds(30))
        try announce("show-canvas-browser", in: root)
        try await waitForMarker("canvas-browser-ready", in: root, budget: .seconds(25))
        try await verifyBrowserPixels(until: deadline)
    }

    private func verifyBrowserPixels(until deadline: ContinuousClock.Instant) async throws {
        var lastGeometry: String = "the Browser page group was unavailable"
        while clock.now < deadline {
            if let scene = scene(), let page = controlNamed("Browser page", role: kAXGroupRole),
               let region = rect(page) {
                lastGeometry = "window \(scene.window), Browser page \(region)"
                if scene.window.contains(region), region.width > 32, region.height > 32 {
                    let witness = try await CanvasPresentation.browserPainted(
                        pid: desktop.processIdentifier, window: scene.window, page: region)
                    if witness.painted { return }
                    lastGeometry += ", " + witness.observed
                }
            }
            try await clock.sleep(for: .milliseconds(90))
        }
        throw ProbeFailure("the mounted native Browser never painted the private fixture palette (\(lastGeometry))")
    }

    private func announce(_ name: String, in root: URL) throws {
        try Data().write(to: root.appendingPathComponent(name), options: .atomic)
    }

    private func waitForMarker(_ name: String, in root: URL, budget: Duration = .seconds(8)) async throws {
        let path = root.appendingPathComponent(name).path
        let _: Bool = try await Self.wait(until: clock.now.advanced(by: budget), for: name) {
            FileManager.default.fileExists(atPath: path) ? true : nil
        }
    }

    private func measureTerminalPans() async throws -> [NativeCanvasGesture] {
        var profiles: [NativeCanvasGesture] = []
        for _ in 0..<2 {
            guard foreground, let before = scene() else {
                throw ProbeFailure("the terminal profile requires a visible owned Canvas")
            }
            let point = canvasPanPoint(window: before.window, anchor: before.anchor)
            var profile = try await CanvasTerminalGestures.pan(pid: desktop.processIdentifier, window: before.window,
                                                               point: point)
            guard let after = scene(), CFEqual(after.element, before.element),
                  after.window == before.window, after.toolbar == before.toolbar,
                  after.anchor.size == before.anchor.size, abs(after.anchor.minY - before.anchor.minY) >= 8 else {
                throw ProbeFailure("the sustained terminal gesture did not change the Canvas transform")
            }
            profile.netCanvasDeltaY = after.anchor.minY - before.anchor.minY
            profiles.append(profile)
        }
        return profiles
    }

    private struct Backlog {
        let root: URL
        let generateOutput: Bool
    }

    private func signalOwnedDesktop(_ signal: Int32) throws {
        guard let status = ownedDesktopStatus(), status != UInt32(SZOMB) else {
            throw ProbeFailure("the verified private desktop child is unavailable before signal \(signal)")
        }
        guard kill(process.processIdentifier, signal) == 0 else {
            throw ProbeFailure("the verified private desktop rejected signal \(signal) (errno \(errno))")
        }
    }

    private func ownedDesktopStatus() -> UInt32? {
        let pid = process.processIdentifier
        guard process.isRunning, pid > 0, pid == desktop.processIdentifier,
              let actual = desktop.executableURL?.resolvingSymlinksInPath().path,
              actual == process.executableURL?.resolvingSymlinksInPath().path else { return nil }
        // Inspect current process state instead of consuming a stop/continue
        // notification from a previous round of the paired experiment.
        var metadata = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &metadata, size) == size,
              metadata.pbi_ppid == UInt32(getpid()), metadata.pbi_pid == UInt32(pid) else { return nil }
        return metadata.pbi_status
    }

    private func pan(whileAway duration: Duration?, delayMs: Int, pixels: Int32,
                     recordPresentation: Bool = false, freeze: Backlog? = nil,
                     focusedIdle: Duration? = nil) async throws -> PanSample {
        guard foreground, let before = scene(), let previous = CGEvent(source: nil)?.location else {
            throw ProbeFailure("the fixture must expose its focused Canvas before the first wheel event")
        }
        let point = canvasPanPoint(window: before.window, anchor: before.anchor)
        let system = AXUIElementCreateSystemWide()
        var hit: AXUIElement?
        guard before.window.contains(point), point.x < before.anchor.minX,
              AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              hit.map(owns) == true, CGWarpMouseCursorPosition(point) == .success else {
            throw ProbeFailure("the first physical wheel requires a blank point inside the owned Canvas")
        }
        defer {
            if CGEvent(source: nil).map({ hypot($0.location.x - point.x, $0.location.y - point.y) < 3 }) == true {
                _ = CGWarpMouseCursorPosition(previous)
            }
        }
        let capture: CanvasPresentation?
        if recordPresentation {
            guard CGPreflightScreenCaptureAccess(),
                  let presentation = try await CanvasPresentation.prepare(
                      pid: desktop.processIdentifier, windowBounds: before.window) else {
                throw ProbeFailure("the signed Canvas did not provide an owned ScreenCaptureKit window")
            }
            capture = presentation
            try await presentation.start()
            let _: Bool = try await Self.wait(until: clock.now.advanced(by: .seconds(3)), for: "the painted terminal stripe") {
                presentation.hasBaseline ? true : nil
            }
            if duration != nil || focusedIdle != nil { try await presentation.stop() }
        } else {
            capture = nil
        }
        var awayMs = 0.0
        if let duration {
            _ = finder.activate()
            let awayAt = try await Self.wait(until: clock.now.advanced(by: .seconds(4)), for: "Finder to own native focus") {
                NSWorkspace.shared.frontmostApplication?.processIdentifier == self.finder.processIdentifier
                    ? self.clock.now : nil
            }
            // No app IPC, Accessibility polling or screenshot sampling during the idle period.
            try await clock.sleep(until: awayAt.advanced(by: duration))
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == finder.processIdentifier else {
                throw ProbeFailure("the desktop regained focus during the undisturbed away period")
            }
            awayMs = Self.milliseconds(awayAt.duration(to: clock.now))
        }
        var focusedIdleMs: Double?
        if let focusedIdle {
            let quietStarted = clock.now
            try await clock.sleep(until: quietStarted.advanced(by: focusedIdle))
            focusedIdleMs = Self.milliseconds(quietStarted.duration(to: clock.now))
            guard foreground else {
                throw ProbeFailure("the paired Canvas lost native focus during its quiet interval")
            }
        }
        if duration != nil || focusedIdle != nil {
            try await capture?.start()
            if capture != nil { try await clock.sleep(for: .milliseconds(150)) }
            if duration != nil { _ = desktop.activate() }
        }
        let focusedAt = try await Self.wait(until: clock.now.advanced(by: .seconds(4)), for: "the original Canvas to regain native focus") {
            self.foreground &&
                self.attribute(self.app, kAXFocusedWindowAttribute)
                    .flatMap { CFGetTypeID($0) == AXUIElementGetTypeID() ? ($0 as! AXUIElement) : nil }
                    .map { CFEqual($0, before.element) } == true
                ? self.clock.now : nil
        }
        if delayMs > 0 { try await clock.sleep(until: focusedAt.advanced(by: .milliseconds(delayMs))) }
        var suspended = false
        defer { if suspended { try? signalOwnedDesktop(SIGCONT) } }
        var frozenMs: Double?
        var startedStreams: Int?
        if let freeze {
            try signalOwnedDesktop(SIGSTOP)
            suspended = true
            let stopped = try await Self.wait(until: clock.now.advanced(by: .seconds(2)), for: "the desktop child to stop") {
                self.ownedDesktopStatus() == UInt32(SSTOP) ? self.clock.now : nil
            }
            if freeze.generateOutput {
                try announce("canvas-runtime-output", in: freeze.root)
            }
            try await clock.sleep(until: stopped.advanced(by: .seconds(3)))
            guard ownedDesktopStatus() == UInt32(SSTOP) else {
                throw ProbeFailure("the desktop resumed before the queued wheel")
            }
            frozenMs = Self.milliseconds(stopped.duration(to: clock.now))
            let started = freeze.root.appendingPathComponent("canvas-runtime-output-started")
            startedStreams = try liveTerminals(started).count
        }
        guard foreground, let pointer = CGEvent(source: nil)?.location,
              hypot(pointer.x - point.x, pointer.y - point.y) < 2,
              let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: pixels, wheel2: 0, wheel3: 0) else {
            throw ProbeFailure("focus or pointer ownership changed before the physical wheel")
        }
        wheel.location = point
        wheel.flags = []
        let sent = clock.now
        capture?.markInput()
        wheel.post(tap: .cghidEventTap)
        if suspended {
            try signalOwnedDesktop(SIGCONT)
            suspended = false
        }
        let scenario = duration == nil ? "focused" : "reactivated after \(awayMs.rounded()) ms"
        let after = try await Self.wait(until: sent.advanced(by: .seconds(3)), for: "the first \(scenario) wheel to move the mounted Canvas") {
            guard self.foreground, let current = self.scene(), CFEqual(current.element, before.element),
                  current.window == before.window, current.toolbar == before.toolbar,
                  abs(current.anchor.minX - before.anchor.minX) < 1,
                  current.anchor.size == before.anchor.size,
                  abs(current.anchor.minY - before.anchor.minY) >= 8 else { return nil as CGRect? }
            return current.anchor
        }
        let geometryMs = Self.milliseconds(sent.duration(to: clock.now))
        var presentedMs: Double?
        if let capture {
            try await clock.sleep(for: .milliseconds(350))
            presentedMs = try await capture.finish(deltaY: after.minY - before.anchor.minY)
            guard presentedMs != nil else {
                throw ProbeFailure("the native stream did not identify a displayed frame with the Canvas anchor at its moved position")
            }
        }
        return PanSample(awayMs: awayMs, scheduledDelayMs: delayMs,
                         observedFocusToInputMs: Self.milliseconds(focusedAt.duration(to: sent)),
                         inputToObservedGeometryMs: geometryMs, inputToPresentedAnchorMs: presentedMs,
                         desktopFrozenMs: frozenMs, outputStreamsStartedWhileFrozen: startedStreams,
                         focusedIdleMs: focusedIdleMs,
                         deltaY: after.minY - before.anchor.minY)
    }

    private var foreground: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == desktop.processIdentifier
    }

    private func scene() -> (element: AXUIElement, window: CGRect, anchor: CGRect, toolbar: CGRect)? {
        guard let raw = attribute(app, kAXFocusedWindowAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
            return nil
        }
        let window = raw as! AXUIElement
        guard let bounds = rect(window), let control = button("Reset Zoom"),
              let toolbar = rect(control), let title = controlNamed("Left Fixture Panel", role: kAXRadioButtonRole),
              let anchor = rect(title), bounds.contains(anchor) else { return nil }
        return (window, bounds, anchor, toolbar)
    }

    private func canvasPanPoint(window: CGRect, anchor: CGRect) -> CGPoint {
        // Zoom to Fit can narrow the blank strip beside the panels.
        let margin = anchor.minX - window.minX
        return CGPoint(x: window.minX + min(16, margin / 2), y: window.minY + 120)
    }

    private func rect(_ element: AXUIElement) -> CGRect? {
        guard let position = attribute(element, kAXPositionAttribute), let size = attribute(element, kAXSizeAttribute),
              CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else { return nil }
        var point = CGPoint.zero
        var extent = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
              AXValueGetValue(size as! AXValue, .cgSize, &extent) else { return nil }
        return CGRect(origin: point, size: extent)
    }

    private func key(_ key: CGKeyCode, flags: CGEventFlags) throws {
        guard foreground else { throw ProbeFailure("the Canvas shortcut lost native focus") }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down) else {
                throw ProbeFailure("could not create a native key event")
            }
            event.flags = flags
            event.postToPid(desktop.processIdentifier)
        }
    }

    private func press(_ label: String) throws {
        guard foreground, let target = button(label),
              AXUIElementPerformAction(target, kAXPressAction as CFString) == .success else {
            throw ProbeFailure("the focused Canvas could not press \(label)")
        }
    }

    private func button(_ label: String) -> AXUIElement? { controlNamed(label, role: kAXButtonRole) }

    private func controlNamed(_ label: String, role: String) -> AXUIElement? {
        var pending = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
        var visited = Set<AXUIElement>()
        while let control = pending.popLast(), visited.count < 768 {
            guard owns(control), visited.insert(control).inserted else { continue }
            if attribute(control, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: { attribute(control, $0) as? String == label }) {
                return control
            }
            pending.append(contentsOf: attribute(control, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return nil
    }

    private func owns(_ element: AXUIElement) -> Bool {
        var pid: pid_t = 0
        return AXUIElementGetPid(element, &pid) == .success && pid == desktop.processIdentifier
    }

    private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var raw: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &raw) == .success ? raw : nil
    }

    private static func milliseconds(_ duration: Duration) -> Double {
        Double(duration.components.seconds) * 1000 + Double(duration.components.attoseconds) / 1e15
    }

    private static func wait<T>(until deadline: ContinuousClock.Instant, for milestone: String,
                                _ ready: () throws -> T?) async throws -> T {
        let clock = ContinuousClock()
        while clock.now < deadline {
            if let value = try ready() { return value }
            try await clock.sleep(for: .milliseconds(5))
        }
        throw ProbeFailure("the native deadline expired before \(milestone)")
    }
}
