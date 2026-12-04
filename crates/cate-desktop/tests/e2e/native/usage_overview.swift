import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

private struct UsageProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
struct UsageOverviewProbe {
    @MainActor
    static func main() async {
        do {
            try await verify()
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func verify() async throws {
        let arguments = CommandLine.arguments
        guard arguments.count == 6 else {
            throw UsageProbeError("expected a signed executable, fixture root, workspace, data, and release key")
        }
        guard AXIsProcessTrusted(), CGPreflightScreenCaptureAccess(), CGPreflightPostEventAccess() else {
            throw UsageProbeError("Usage verification needs Accessibility, input, and window capture")
        }

        let root = URL(fileURLWithPath: arguments[2], isDirectory: true)
        let home = root.appendingPathComponent("private-desktop-home", isDirectory: true)
        let engines = root.appendingPathComponent("private-desktop-engines", isDirectory: true)
        for directory in [home, engines] {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                     attributes: [.posixPermissions: 0o700])
        }
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw UsageProbeError("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }

        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: arguments[1])
        desktop.currentDirectoryURL = root
        desktop.arguments = ["--workspace", arguments[3]]
        desktop.environment = [
            "HOME": home.path,
            "PATH": "/usr/bin:/bin",
            "CATE_DESKTOP_DATA_ROOT": arguments[4],
            "CATE_DESKTOP_ENGINE_ROOT": engines.path,
            "CATE_DESKTOP_RELEASE_KEY": arguments[5],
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
                desktop.waitUntilExit()
            }
        }

        let pid = desktop.processIdentifier
        let app = AXUIElementCreateApplication(pid)
        guard AXUIElementSetMessagingTimeout(app, 1) == .success else {
            throw UsageProbeError("could not bound desktop Accessibility calls")
        }
        let clock = ContinuousClock()
        let activationDeadline = clock.now.advanced(by: .seconds(4))
        while NSWorkspace.shared.frontmostApplication?.processIdentifier != pid
            && clock.now < activationDeadline {
            _ = NSRunningApplication(processIdentifier: pid)?.activate()
            try await clock.sleep(for: .milliseconds(50))
        }
        do {
            try await seePainted(["Usage Fixture Canvas"], pid: pid,
                                 until: clock.now.advanced(by: .seconds(12)))
        } catch {
            dumpWindow(app)
            let lines = try await paintedLines(pid: pid)
            trace("Initial painted window: \(lines.prefix(12))")
            throw error
        }
        trace("The private native workspace painted its Usage Fixture Canvas")
        let deadline = clock.now.advanced(by: .seconds(25))
        try await press("Usage", in: app, desktop: desktop, until: deadline, revealSidebar: true)
        try await press("Tokens", in: app, desktop: desktop, until: deadline, pointer: true)
        let tokenSummary = ["3M", "Codex", "Claude Code"]
        try await seePainted(tokenSummary, pid: pid, until: deadline, app: app)
        trace("The native Tokens view displayed 3M, Codex, and Claude Code")
        let modelRows = ["claude-e2e-model", "codex-e2e-model"]
        try scrollUsage(in: app, pid: pid, pixels: -720)
        try await seePainted(modelRows, pid: pid, until: deadline, app: app)
        trace("The native Tokens view displayed both model rows")
        let limitsDeadline = clock.now.advanced(by: .seconds(20))
        try scrollUsage(in: app, pid: pid, pixels: 720)
        try await seePainted(["Model prices", "Cost Tokens Limits"], pid: pid, until: limitsDeadline)
        try await press("Limits", in: app, desktop: desktop, until: limitsDeadline, pointer: true)
        let limits = ["75%", "60%"]
        try await seePainted(limits, pid: pid, until: limitsDeadline, app: app)
        let evidence = try JSONSerialization.data(withJSONObject: ["canvas": "Usage Fixture Canvas", "tokens": tokenSummary + modelRows, "limits": limits],
                                                  options: [.sortedKeys])
        print(String(decoding: evidence, as: UTF8.self))
    }

    @MainActor
    private static func press(_ label: String, in app: AXUIElement, desktop: Process,
                              until deadline: ContinuousClock.Instant,
                              revealSidebar: Bool = false, pointer: Bool = false) async throws {
        let clock = ContinuousClock()
        let pid = desktop.processIdentifier
        while clock.now < deadline {
            guard desktop.isRunning else {
                throw UsageProbeError("the signed desktop exited with status \(desktop.terminationStatus) before the \(label) action")
            }
            if NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
                _ = NSRunningApplication(processIdentifier: pid)?.activate()
            } else if let button = labelled(label, in: app, role: kAXButtonRole) {
                if pointer {
                    try click(button)
                    return
                }
                if AXUIElementPerformAction(button, kAXPressAction as CFString) == .success {
                    return
                }
            } else if revealSidebar, let sidebar = labelled("Show Sidebar", in: app, role: kAXButtonRole) {
                _ = AXUIElementPerformAction(sidebar, kAXPressAction as CFString)
            }
            try await clock.sleep(for: .milliseconds(50))
        }
        let familiar = ["Open Folder", "Usage Fixture Canvas", "Settings", "Add Terminal",
                        "Show Sidebar", "Hide Sidebar", "Usage overview", "Usage", "Tokens", "Limits"]
        let visible = familiar.filter { labelled($0, in: app) != nil }
        let windows = (attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []).count
        let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
        dumpWindow(app)
        throw UsageProbeError("the signed desktop did not accept \(label); frontmost=\(frontmost), Accessibility windows=\(windows), visible controls=\(visible)")
    }

    private static func center(_ element: AXUIElement) throws -> CGPoint {
        guard let position = attribute(element, kAXPositionAttribute),
              CFGetTypeID(position) == AXValueGetTypeID(),
              let size = attribute(element, kAXSizeAttribute), CFGetTypeID(size) == AXValueGetTypeID() else {
            throw UsageProbeError("the Usage segmented control has no accessible bounds")
        }
        var point = CGPoint.zero
        var dimensions = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
              AXValueGetValue(size as! AXValue, .cgSize, &dimensions),
              dimensions.width > 0, dimensions.height > 0 else {
            throw UsageProbeError("the Usage segmented control is not visible for pointer input")
        }
        return CGPoint(x: point.x + dimensions.width / 2, y: point.y + dimensions.height / 2)
    }

    private static func click(_ element: AXUIElement) throws {
        let point = try center(element)
        for eventType in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard let event = CGEvent(mouseEventSource: nil, mouseType: eventType,
                                      mouseCursorPosition: point, mouseButton: .left) else {
                throw UsageProbeError("could not create Usage pointer input")
            }
            event.post(tap: .cghidEventTap)
        }
    }

    @MainActor
    private static func scrollUsage(in app: AXUIElement, pid: pid_t, pixels: Int32) throws {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let dialog = labelled("Usage", in: app, role: kAXWindowRole),
              let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: pixels, wheel2: 0, wheel3: 0) else {
            throw UsageProbeError("the owned native Usage dialog is not available for scrolling")
        }
        let point = try center(dialog)
        var target: AXUIElement?
        var owner: pid_t = 0
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(),
                                               Float(point.x), Float(point.y), &target) == .success,
              let target, AXUIElementGetPid(target, &owner) == .success, owner == pid else {
            throw UsageProbeError("the scroll point is outside the private Usage window")
        }
        wheel.location = point
        wheel.post(tap: .cghidEventTap)
    }

    private static func seePainted(_ expected: [String], pid: pid_t,
                                   until deadline: ContinuousClock.Instant, app: AXUIElement? = nil) async throws {
        let clock = ContinuousClock()
        let normalize = { (value: String) in
            value.replacingOccurrences(of: "ЗМ", with: "3M")
                .filter { $0.isLetter || $0.isNumber || $0 == "%" }.lowercased()
        }
        var missing = expected
        var lastLines: [String] = []
        while clock.now < deadline {
            let lines = try await paintedLines(pid: pid)
            if !lines.isEmpty {
                lastLines = lines
                let phrases = lines.flatMap { line in
                    let words = line.split(whereSeparator: \.isWhitespace)
                    return words.indices.flatMap { start in
                        (1...min(3, words.count - start)).map { width in
                            words[start..<(start + width)].joined(separator: " ")
                        }
                    }
                }
                let recognized = Set((lines + phrases).map(normalize))
                missing = expected.filter { expected in
                    !recognized.contains(normalize(expected))
                        && app.flatMap { labelled(expected, in: $0) } == nil
                }
                if missing.isEmpty { return }
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        if let app { dumpWindow(app) }
        trace("Painted Usage text: \(lastLines.prefix(32))")
        throw UsageProbeError("the Usage overview did not display \(missing)")
    }

    private static func paintedLines(pid: pid_t) async throws -> [String] {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let window = content.windows.first(where: { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }) else {
            return []
        }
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
        return (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
    }

    private static func windowRoots(_ app: AXUIElement) -> [AXUIElement] {
        if let focused = attribute(app, kAXFocusedWindowAttribute), CFGetTypeID(focused) == AXUIElementGetTypeID() {
            return [focused as! AXUIElement]
        }
        return attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
    }

    private static func children(_ element: AXUIElement) -> [AXUIElement] {
        var count: CFIndex = 0
        guard AXUIElementGetAttributeValueCount(element, kAXChildrenAttribute as CFString, &count) == .success else {
            return attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
        }
        var result: [AXUIElement] = []
        for offset in stride(from: 0, to: min(count, 256), by: 8) {
            var values: CFArray?
            guard AXUIElementCopyAttributeValues(element, kAXChildrenAttribute as CFString,
                                                 offset, min(8, count - offset), &values) == .success,
                  let page = values as? [AXUIElement] else {
                return attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? result
            }
            result.append(contentsOf: page)
        }
        return result
    }

    private static func dumpWindow(_ app: AXUIElement) {
        var pending = windowRoots(app).map { (element: $0, depth: 0) }
        var visited: [AXUIElement] = []
        while !pending.isEmpty && visited.count < 36 {
            let item = pending.removeFirst()
            if visited.contains(where: { CFEqual($0, item.element) }) { continue }
            visited.append(item.element)
            let role = attribute(item.element, kAXRoleAttribute) as? String ?? "-"
            let names = [kAXTitleAttribute, kAXDescriptionAttribute].compactMap {
                (attribute(item.element, $0) as? String).map { String($0.prefix(85)) }
            }
            let descendants = children(item.element)
            trace("Usage AX depth=\(item.depth) \(role), labels=\(names), children=\(descendants.count)")
            pending.append(contentsOf: descendants.map { (element: $0, depth: item.depth + 1) })
        }
    }

    private static func trace(_ message: String) {
        FileHandle.standardError.write(Data("\(message)\n".utf8))
    }

    private static func labelled(_ label: String, in app: AXUIElement, role: String? = nil) -> AXUIElement? {
        var pending = windowRoots(app)
        var visited: [AXUIElement] = []
        while let element = pending.popLast(), visited.count < 2048 {
            if visited.contains(where: { CFEqual($0, element) }) { continue }
            visited.append(element)
            if role == nil || attribute(element, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   (attribute(element, $0) as? String) == label
               }) {
                return element
            }
            pending.append(contentsOf: children(element))
        }
        return nil
    }

    private static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var result: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &result) == .success ? result : nil
    }
}
