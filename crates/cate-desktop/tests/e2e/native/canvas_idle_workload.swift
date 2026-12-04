import AppKit
import ApplicationServices
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import ScreenCaptureKit

private struct IdleProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

private struct IdleSample {
    let start: UInt64
    let end: UInt64
    let cpuNanoseconds: UInt64

    var durationMs: Double {
        var timebase = mach_timebase_info_data_t()
        mach_timebase_info(&timebase)
        return Double(end - start) * Double(timebase.numer) / Double(timebase.denom) / 1e6
    }
}

private final class IdleWindowStream: NSObject, SCStreamOutput, @unchecked Sendable {
    private struct Frame {
        let time: UInt64
        let colors: UInt64
    }

    private let stream: SCStream
    private let lock = NSLock()
    private let needsTerminalMarker: Bool
    private var frames: [Frame] = []
    private var discoveredTerminalMarker = false

    init(window: SCWindow, needsTerminalMarker: Bool) throws {
        self.needsTerminalMarker = needsTerminalMarker
        let config = SCStreamConfiguration()
        config.width = Int(window.frame.width / 2)
        config.height = Int(window.frame.height / 2)
        config.minimumFrameInterval = CMTime(value: 1, timescale: 120)
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        stream = SCStream(filter: SCContentFilter(desktopIndependentWindow: window), configuration: config, delegate: nil)
        super.init()
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: DispatchQueue(label: "cate.idle-work"))
    }

    func start() async throws { try await stream.startCapture() }
    func stop() async throws { try await stream.stopCapture() }
    var hasBaseline: Bool { lock.withLock { !frames.isEmpty && (!needsTerminalMarker || discoveredTerminalMarker) } }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]],
              let info = attachments.first, info[.status] as? Int == SCFrameStatus.complete.rawValue,
              let time = (info[.displayTime] as? NSNumber)?.uint64Value, time > 0,
              let pixels = CMSampleBufferGetImageBuffer(sample),
              CVPixelBufferLockBaseAddress(pixels, .readOnly) == kCVReturnSuccess else { return }
        defer { CVPixelBufferUnlockBaseAddress(pixels, .readOnly) }
        guard let address = CVPixelBufferGetBaseAddress(pixels) else { return }
        let width = CVPixelBufferGetWidth(pixels)
        let height = CVPixelBufferGetHeight(pixels)
        let bytes = address.assumingMemoryBound(to: UInt8.self)
        let rowBytes = CVPixelBufferGetBytesPerRow(pixels)
        var hash: UInt64 = 14695981039346656037
        for y in stride(from: height / 10, to: height * 9 / 10, by: 9) {
            for x in stride(from: width / 10, to: width * 9 / 10, by: 11) {
                for channel in 0..<3 {
                    hash ^= UInt64(bytes[y * rowBytes + x * 4 + channel] / 8)
                    hash = hash &* 1099511628211
                }
            }
        }
        let searchForMarker = needsTerminalMarker && lock.withLock { !discoveredTerminalMarker }
        let foundMarker = searchForMarker && Self.findTerminalMarker(bytes, width: width, height: height, rowBytes: rowBytes)
        lock.withLock {
            if frames.count < 2400 && frames.last?.time != time {
                frames.append(Frame(time: time, colors: hash))
                discoveredTerminalMarker = discoveredTerminalMarker || foundMarker
            }
        }
    }

    private static func findTerminalMarker(_ pixels: UnsafePointer<UInt8>, width: Int,
                                           height: Int, rowBytes: Int) -> Bool {
        for y in stride(from: 20, to: height - 10, by: 2) {
            var contiguous = 0
            for x in stride(from: 0, to: width, by: 2) {
                let offset = y * rowBytes + 4 * x
                let blue = Int(pixels[offset])
                let green = Int(pixels[offset + 1])
                let red = Int(pixels[offset + 2])
                if red > 100 && green < 110 && red - green > 70 && blue - green > 24 && red - blue > 35 {
                    contiguous += 1
                    if contiguous == 10 { return true }
                } else {
                    contiguous = 0
                }
            }
        }
        return false
    }

    func statistics(_ sample: IdleSample) -> [String: Double] {
        let sorted = lock.withLock { frames.sorted { $0.time < $1.time } }
        let complete = sorted.filter { $0.time >= sample.start && $0.time < sample.end }
        var previous = sorted.last { $0.time < sample.start }?.colors
        var changes = 0
        for frame in complete {
            if frame.colors != previous { changes += 1 }
            previous = frame.colors
        }
        return ["durationMs": sample.durationMs, "completeFrames": Double(complete.count),
                "changedFrames": Double(changes), "desktopCPUMs": Double(sample.cpuNanoseconds) / 1e6]
    }
}

@main
@MainActor
private struct CanvasIdleWorkoutProbe {
    let pid: pid_t
    let app: AXUIElement
    let clock = ContinuousClock()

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
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        guard args.count == 5, AXIsProcessTrusted(), CGPreflightPostEventAccess(),
              CGPreflightScreenCaptureAccess() else {
            throw IdleProbeError("the signed idle workload needs native input and window capture permission")
        }
        let previous = NSWorkspace.shared.frontmostApplication
        defer { _ = previous?.activate() }

        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let device = root.appendingPathComponent("d/device", isDirectory: true)
        for directory in [root.appendingPathComponent("home"), root.appendingPathComponent("engines"), device] {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
        }
        try Data(#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#.utf8)
            .write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)
        let result = try await withDesktop(args, root: root) { try await $0.measure(mode: args[4], root: root) }
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private static func withDesktop<T>(_ args: [String], root: URL,
                                       _ measure: (CanvasIdleWorkoutProbe) async throws -> T) async throws -> T {
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw IdleProbeError("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: args[1])
        desktop.arguments = ["--workspace", args[3]]
        desktop.environment = ["HOME": root.appendingPathComponent("home").path, "PATH": "/usr/bin:/bin",
                               "CATE_DESKTOP_DATA_ROOT": root.appendingPathComponent("d").path,
                               "CATE_DESKTOP_ENGINE_ROOT": root.appendingPathComponent("engines").path,
                               "CATE_DESKTOP_RELEASE_KEY": root.appendingPathComponent("release-key.spki").path]
        desktop.currentDirectoryURL = root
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
            throw IdleProbeError("could not bound the fixture Accessibility calls")
        }
        let probe = CanvasIdleWorkoutProbe(pid: pid, app: app)
        var retry = probe.clock.now
        let _: AXUIElement = try await probe.wait(.seconds(14), "the mounted private Canvas") {
            if !probe.foreground, probe.clock.now >= retry {
                _ = NSRunningApplication(processIdentifier: pid)?.activate()
                retry = probe.clock.now.advanced(by: .milliseconds(500))
            }
            return probe.foreground ? probe.button("Set Canvas Zoom") : nil
        }
        return try await measure(probe)
    }

    private func cpuNanoseconds() throws -> UInt64 {
        var usage = rusage_info_v4()
        let status = withUnsafeMutablePointer(to: &usage) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                proc_pid_rusage(pid, RUSAGE_INFO_V4, $0)
            }
        }
        guard status == 0 else { throw IdleProbeError("cannot query the owned Desktop PID's CPU use") }
        return usage.ri_user_time + usage.ri_system_time
    }

    private func sample(_ action: () async throws -> Void) async throws -> IdleSample {
        let cpu = try cpuNanoseconds()
        let start = mach_absolute_time()
        try await action()
        let end = mach_absolute_time()
        return IdleSample(start: start, end: end, cpuNanoseconds: try cpuNanoseconds() - cpu)
    }

    private func title(_ name: String) -> String { "Idle Fixture " + name.capitalized }

    private func tabFrame(_ name: String) -> CGRect? {
        guard let tab = control(title(name), role: kAXRadioButtonRole),
              let parent = attribute(tab, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { return nil }
        return frame(parent as! AXUIElement)
    }

    private func measure(mode: String, root: URL) async throws -> [String: Any] {
        let panels = mode == "mixed" ? ["terminal", "editor", "surface"] : [mode]
        if let hide = button("Hide Sidebar") { try press(hide) }
        let window: CGRect = try await wait(.seconds(6), "all requested panels mounted inside the owned Canvas") {
            guard self.foreground, let current = self.focusedWindow(), let bounds = self.frame(current),
                  panels.allSatisfy({ name in
                      guard let tab = self.tabFrame(name) else { return false }
                      return !tab.isEmpty && bounds.insetBy(dx: 4, dy: 4).contains(tab)
                  }) else { return nil }
            return bounds
        }
        var readiness: [String: Any] = [:]
        if panels.contains("terminal") {
            let marker = root.appendingPathComponent("idle-pty-ready")
            let _: pid_t = try await wait(.seconds(10), "the fixture's real Terminal PTY child") {
                guard let text = try? String(contentsOf: marker, encoding: .utf8),
                      let live = text.split(whereSeparator: \.isNewline).compactMap({ pid_t($0) }).last,
                      live > 1, kill(live, 0) == 0 else { return nil }
                return live
            }
            readiness["verifiedTerminalProcess"] = true
        }
        if panels.contains("editor") {
            let open = try await wait(.seconds(4), "the Canvas Editor open control") {
                self.button("Open File") ?? self.button("Browse Files")
            }
            try press(open)
            do {
                let _: Bool = try await wait(.seconds(8), "the real file content in the Canvas Editor") {
                    guard let editor = self.control("File contents", role: kAXTextAreaRole),
                          let contents = self.attribute(editor, kAXValueAttribute) as? String,
                          contents.contains("Signed idle editor fixture\nA stable local file.") else { return nil }
                    return true
                }
            } catch {
                throw IdleProbeError("\(error). Owned Canvas controls: \(controls().flatMap(labels))")
            }
            readiness["verifiedEditorContents"] = true
        }
        if panels.contains("surface") {
            let _: Bool = try await wait(.seconds(4), "the native Surface picker and Terminal choice") {
                self.control("Open a surface", role: kAXGroupRole) != nil
                    && self.button("Terminal") != nil ? true : nil
            }
            readiness["verifiedSurfaceChoices"] = true
        }
        if panels.contains("review") {
            if let review = button("Open Review") { try press(review) }
            let _: Bool = try await wait(.seconds(8), "the mounted empty native Review") {
                self.controls().contains { self.labels($0).contains("No recorded agent edits.") } ? true : nil
            }
            readiness["verifiedEmptyReview"] = true
        }
        let terminalPresent = panels.contains("terminal")
        let capture = try await IdleWindowStream(window: shareableWindow(matching: window),
                                                 needsTerminalMarker: terminalPresent)
        try await capture.start()
        do {
            let baseline = terminalPresent ? "the painted Terminal marker in its owned WindowServer framebuffer"
                                           : "a complete owned WindowServer framebuffer"
            let _: Bool = try await wait(.seconds(4), baseline) {
                capture.hasBaseline ? true : nil
            }
            if terminalPresent { readiness["verifiedTerminalPaint"] = true }
            let observed = if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_BURST_PAN"] == "1" {
                try await recordBurstPan(window: window, capture: capture)
            } else {
                try await record(panels: panels, window: window, capture: capture)
            }
            readiness.merge(observed) { _, measured in measured }
        } catch {
            try? await capture.stop()
            throw error
        }
        try await capture.stop()
        return readiness
    }

    private func recordBurstPan(window: CGRect, capture: IdleWindowStream) async throws -> [String: Any] {
        let start = CGPoint(x: window.minX + 16, y: window.minY + 155)
        let end = CGPoint(x: start.x + 110, y: start.y + 50)
        let system = AXUIElementCreateSystemWide()
        var target: AXUIElement?
        var owner: pid_t = 0
        guard window.contains(start), window.contains(end), foreground,
              AXUIElementCopyElementAtPosition(system, Float(start.x), Float(start.y), &target) == .success,
              let target, AXUIElementGetPid(target, &owner) == .success, owner == pid,
              let previousPointer = CGEvent(source: nil)?.location,
              CGWarpMouseCursorPosition(start) == .success else {
            throw IdleProbeError("the burst pan path must begin in the owned Canvas")
        }
        var heldAt: CGPoint?
        defer {
            if let heldAt {
                CGEvent(mouseEventSource: nil, mouseType: .otherMouseUp,
                        mouseCursorPosition: heldAt, mouseButton: .center)?.post(tap: .cghidEventTap)
            }
            _ = CGWarpMouseCursorPosition(previousPointer)
        }
        func post(_ type: CGEventType, _ at: CGPoint) throws {
            guard foreground,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: at, mouseButton: .center) else {
                throw IdleProbeError("the middle-button pan lost its owned foreground window")
            }
            event.post(tap: .cghidEventTap)
            heldAt = type == .otherMouseUp ? nil : at
        }
        func begin() async throws {
            try post(.otherMouseDown, start)
            let _: Bool = try await wait(.seconds(1), "the physical middle-button press") {
                CGEventSource.buttonState(.combinedSessionState, button: .center) ? true : nil
            }
        }
        func displacement(from before: CGRect, x: Double, y: Double) async throws -> CGPoint {
            try await wait(.seconds(3), "the Canvas anchor displacement (\(x), \(y))") {
                guard self.foreground, let current = self.tabFrame("terminal") else { return nil }
                let delta = CGPoint(x: current.minX - before.minX, y: current.minY - before.minY)
                return abs(delta.x - x) <= 3 && abs(delta.y - y) <= 3 ? delta : nil
            }
        }

        try await clock.sleep(for: .milliseconds(700))
        let idle = try await sample { try await clock.sleep(for: .milliseconds(700)) }
        guard let before = tabFrame("terminal") else { throw IdleProbeError("the Canvas lost its Terminal anchor") }
        try await begin()
        let moves = 20
        var held = CGPoint.zero
        let burst = try await sample {
            for index in 1...moves {
                try post(.otherMouseDragged, CGPoint(x: start.x + CGFloat(index * 5), y: start.y + CGFloat(index * 2)))
            }
            held = try await displacement(from: before, x: 100, y: 40)
            try await clock.sleep(for: .milliseconds(80))
        }
        try post(.otherMouseDragged, end)
        try post(.otherMouseUp, end)
        let released = try await displacement(from: before, x: 110, y: 50)
        try await clock.sleep(for: .milliseconds(700))
        let settled = try await sample { try await clock.sleep(for: .milliseconds(700)) }

        guard CGWarpMouseCursorPosition(start) == .success, let settledAnchor = tabFrame("terminal") else {
            throw IdleProbeError("the settled Canvas lost its Terminal anchor")
        }
        try await begin()
        let resumed = try await sample {
            let point = CGPoint(x: start.x + 20, y: start.y + 8)
            try post(.otherMouseDragged, point)
            try post(.otherMouseUp, point)
            _ = try await displacement(from: settledAnchor, x: 20, y: 8)
            try await clock.sleep(for: .milliseconds(80))
        }
        return ["dispatchedBurstMoves": moves, "heldDeltaX": held.x, "heldDeltaY": held.y,
                "releasedDeltaX": released.x, "releasedDeltaY": released.y,
                "idle": capture.statistics(idle), "burst": capture.statistics(burst),
                "settled": capture.statistics(settled), "resumed": capture.statistics(resumed)]
    }

    private func record(panels: [String], window: CGRect, capture: IdleWindowStream) async throws -> [String: Any] {
        let settling = clock.now
        try await clock.sleep(until: settling.advanced(by: panels.count == 1 ? .seconds(4) : .seconds(5)))
        let settled = settling.duration(to: clock.now).components
        let settleMs = Double(settled.seconds) * 1000 + Double(settled.attoseconds) / 1e15
        let point = CGPoint(x: window.minX + 16, y: window.minY + 155)
        guard let previousPointer = CGEvent(source: nil)?.location,
              CGWarpMouseCursorPosition(point) == .success else {
            throw IdleProbeError("cannot place the pointer over the owned blank Canvas margin")
        }
        defer { _ = CGWarpMouseCursorPosition(previousPointer) }
        try await clock.sleep(for: .milliseconds(150))
        var hit: AXUIElement?
        var owner: pid_t = 0
        guard foreground, AXUIElementCopyElementAtPosition(app, Float(point.x), Float(point.y), &hit) == .success,
              let hit, AXUIElementGetPid(hit, &owner) == .success, owner == pid else {
            throw IdleProbeError("the wheel target is outside the private Canvas")
        }
        let idle = try await sample { try await clock.sleep(for: .seconds(2)) }
        guard foreground, let before = tabFrame(panels[0]) else {
            throw IdleProbeError("the anchor panel left the foreground Canvas")
        }
        let active = try await sample {
            let beginning = clock.now
            for index in 0..<100 {
                guard foreground, let pointer = CGEvent(source: nil)?.location,
                      hypot(pointer.x - point.x, pointer.y - point.y) < 2,
                      let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                          wheel1: index % 20 < 11 ? 3 : -3, wheel2: 0, wheel3: 0) else {
                    throw IdleProbeError("the signed Canvas lost physical input ownership")
                }
                wheel.location = point
                wheel.post(tap: .cghidEventTap)
                try await clock.sleep(until: beginning.advanced(by: .milliseconds((index + 1) * 20)))
            }
        }
        try await clock.sleep(for: .milliseconds(350))
        let held = capture.statistics(active)
        let recovery = try await sample { try await clock.sleep(for: .seconds(2)) }
        guard foreground, let after = tabFrame(panels[0]), panels.allSatisfy({ name in
            guard let tab = self.tabFrame(name) else { return false }
            return !tab.isEmpty && window.intersects(tab)
        }) else { throw IdleProbeError("one of the measured panels left the foreground Canvas") }
        return ["mountedPanels": panels, "settlementMs": settleMs, "canvasDeltaY": after.minY - before.minY,
                "idle": capture.statistics(idle), "active": held, "recovery": capture.statistics(recovery),
                "heldActiveCompleteFramesPreserved": held == capture.statistics(active)]
    }

    private func shareableWindow(matching frame: CGRect) async throws -> SCWindow {
        let deadline = clock.now.advanced(by: .seconds(4))
        var ownedFrames: [CGRect] = []
        while clock.now < deadline {
            let visible = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            let owned = visible.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }
            ownedFrames = owned.map(\.frame)
            let matches = owned.filter {
                abs($0.frame.minX - frame.minX) <= 2 && abs($0.frame.minY - frame.minY) <= 2 &&
                    abs($0.frame.width - frame.width) <= 2 && abs($0.frame.height - frame.height) <= 2
            }
            if matches.count == 1, let ready = matches.first { return ready }
            try await clock.sleep(for: .milliseconds(50))
        }
        throw IdleProbeError("could not isolate the signed Canvas framebuffer: AX \(frame), owned \(ownedFrames)")
    }

    private func focusedWindow() -> AXUIElement? {
        guard let value = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        return (value as! AXUIElement)
    }

    private func frame(_ window: AXUIElement) -> CGRect? {
        guard let position = attribute(window, kAXPositionAttribute), let size = attribute(window, kAXSizeAttribute),
              CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else { return nil }
        var point = CGPoint.zero
        var extent = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
              AXValueGetValue(size as! AXValue, .cgSize, &extent) else { return nil }
        return CGRect(origin: point, size: extent)
    }

    private var foreground: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    }

    private func button(_ label: String) -> AXUIElement? { control(label, role: kAXButtonRole) }

    private func control(_ label: String, role: String) -> AXUIElement? {
        matching(role: role) { $0 == label }
    }

    private func matching(role: String, _ predicate: (String) -> Bool) -> AXUIElement? {
        controls().first { attribute($0, kAXRoleAttribute) as? String == role && labels($0).contains(where: predicate) }
    }

    private func labels(_ element: AXUIElement) -> [String] {
        [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].compactMap { attribute(element, $0) as? String }
    }

    private func controls() -> [AXUIElement] {
        guard let value = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(value) == AXUIElementGetTypeID() else { return [] }
        var pending = [value as! AXUIElement]
        var visited = Set<AXUIElement>()
        var result: [AXUIElement] = []
        while let element = pending.popLast(), visited.count < 1500 {
            var owner: pid_t = 0
            guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
                  visited.insert(element).inserted else { continue }
            result.append(element)
            pending.append(contentsOf: (attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []).reversed())
        }
        return result
    }

    private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }

    private func enabled(_ element: AXUIElement) -> Bool {
        (attribute(element, kAXEnabledAttribute) as? NSNumber)?.boolValue ?? true
    }

    private func press(_ target: AXUIElement) throws {
        guard foreground, enabled(target),
              AXUIElementPerformAction(target, kAXPressAction as CFString) == .success else {
            throw IdleProbeError("the signed window did not press \(labels(target))")
        }
    }

    private func wait<T>(_ duration: Duration, _ what: String, _ result: () -> T?) async throws -> T {
        let deadline = clock.now.advanced(by: duration)
        while clock.now < deadline {
            if let value = result() { return value }
            try await clock.sleep(for: .milliseconds(20))
        }
        throw IdleProbeError("did not observe \(what)")
    }
}
