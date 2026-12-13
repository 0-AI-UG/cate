import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit

private struct DragRuntimeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

private struct DragDocument: Decodable {
    let sequence: UInt64
    let document: Document

    struct Document: Decodable {
        let canvases: [String: Canvas]
        let windows: [String: Window]
    }

    struct Canvas: Decodable {
        let nodes: [String: Node]
    }

    struct Node: Decodable {
        let rect: Rect
    }

    struct Window: Decodable {}

    struct Rect: Decodable, Equatable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double
    }
}

@main
@MainActor
private struct CanvasDragRuntimeProbe {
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
        let mode = args.dropFirst(5).first ?? "drag"
        guard (5...6).contains(args.count),
              ["drag", "held-pan", "terminal-gesture", "terminal-tab-focus", "terminal-open-focus"].contains(mode),
              AXIsProcessTrusted(), CGPreflightPostEventAccess() else {
            throw DragRuntimeError("the signed drag fixture needs native input permission")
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
        try Data(#"{"snapToGrid":false,"placementPicker":false}"#.utf8)
            .write(to: device.appendingPathComponent("canvas-settings.json"), options: .atomic)
        let result = try await withDesktop(args, root: root) {
            let durable = URL(fileURLWithPath: args[4])
            if mode == "terminal-gesture" { return try await $0.exerciseTerminalPan(durable: durable) }
            if mode == "terminal-tab-focus" || mode == "terminal-open-focus" {
                let workspace = URL(fileURLWithPath: args[3], isDirectory: true)
                return try await $0.exerciseTerminalFocus(workspace: workspace, clickTab: mode == "terminal-tab-focus")
            }
            return try await $0.exercise(durable: durable, mode: mode)
        }
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private static func withDesktop<T>(_ args: [String], root: URL,
                                       _ measure: (CanvasDragRuntimeProbe) async throws -> T) async throws -> T {
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw DragRuntimeError("could not create the private desktop log")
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
            throw DragRuntimeError("could not bound the fixture Accessibility calls")
        }
        let probe = CanvasDragRuntimeProbe(pid: pid, app: app)
        var retry = probe.clock.now
        let _: AXUIElement = try await probe.wait(.seconds(14), "the mounted private Canvas") {
            if !probe.foreground, probe.clock.now >= retry {
                _ = NSRunningApplication(processIdentifier: pid)?.activate()
                retry = probe.clock.now.advanced(by: .milliseconds(500))
            }
            return probe.foreground ? probe.button("Reset Zoom") : nil
        }
        return try await measure(probe)
    }

    private func tabBar() -> AXUIElement? {
        guard let tab = control("Left Fixture Panel", role: kAXRadioButtonRole),
              let parent = attribute(tab, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { return nil }
        return (parent as! AXUIElement)
    }

    private func post(_ kind: CGEventType, at point: CGPoint, in window: AXUIElement,
                      button: CGMouseButton = .left, warp: Bool = true) throws {
        guard foreground, focusedWindow().map({ CFEqual($0, window) }) == true,
              !warp || CGWarpMouseCursorPosition(point) == .success,
              let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                  mouseCursorPosition: point, mouseButton: button) else {
            throw DragRuntimeError("the signed fixture lost its pointer or foreground window at \(point)")
        }
        event.flags = []
        event.post(tap: .cghidEventTap)
    }

    private func exercise(durable: URL, mode: String) async throws -> [String: Any] {
        if let hide = button("Hide Sidebar") { try press(hide) }
        try await clock.sleep(for: .seconds(1))
        let (window, bounds, original, grab): (AXUIElement, CGRect, CGRect, CGPoint) = try await wait(
            .seconds(7), "a safe drag strip inside the owned left Canvas node"
        ) {
            guard self.foreground, let window = self.focusedWindow(), let bounds = self.frame(window),
                  let bar = self.tabBar(), let barBounds = self.frame(bar) else { return nil }
            let children = (self.attribute(bar, kAXChildrenAttribute) as? [AXUIElement]) ?? []
            let add = children.first { self.labels($0).contains("New Tab") }
            guard let add, let addBounds = self.frame(add) else { return nil }
            let grab = CGPoint(x: addBounds.maxX + 16, y: barBounds.midY)
            guard barBounds.contains(grab), bounds.insetBy(dx: 4, dy: 4).contains(grab) else { return nil }
            return (window, bounds, barBounds, grab)
        }
        guard let priorPointer = CGEvent(source: nil)?.location else {
            throw DragRuntimeError("the console pointer was unavailable")
        }
        let system = AXUIElementCreateSystemWide()
        var hit: AXUIElement?
        var owner: pid_t = 0
        guard AXUIElementCopyElementAtPosition(system, Float(grab.x), Float(grab.y), &hit) == .success,
              let hit, AXUIElementGetPid(hit, &owner) == .success, owner == pid else {
            throw DragRuntimeError("the original strip is occluded or outside the signed owner")
        }
        let destination = CGPoint(x: grab.x + 30, y: grab.y + 215)
        let secondMove = CGPoint(x: grab.x + 55, y: grab.y + 165)
        guard bounds.insetBy(dx: 10, dy: 10).contains(destination),
              bounds.insetBy(dx: 10, dy: 10).contains(secondMove) else {
            throw DragRuntimeError("the private window cannot fit the local pointer path")
        }
        let display = CGDisplayBounds(CGMainDisplayID())
        let outside = [
            [CGPoint(x: bounds.minX - 25, y: grab.y + 12), CGPoint(x: bounds.minX - 45, y: grab.y + 38)],
            [CGPoint(x: bounds.maxX + 25, y: grab.y + 12), CGPoint(x: bounds.maxX + 45, y: grab.y + 38)],
        ].first { pair in pair.allSatisfy { !bounds.contains($0) && display.contains($0) } }
        guard let outside else { throw DragRuntimeError("the isolated display has no usable margin outside the Canvas") }

        var heldAt: CGPoint?
        defer {
            if let heldAt {
                if mode == "held-pan" {
                    try? post(.otherMouseUp, at: heldAt, in: window, button: .center, warp: false)
                } else {
                    try? post(.leftMouseUp, at: heldAt, in: window)
                }
            }
            _ = CGWarpMouseCursorPosition(priorPointer)
        }
        func pause() async throws { try await clock.sleep(for: .milliseconds(260)) }
        func bytes() throws -> Data { try Data(contentsOf: durable) }
        func read() throws -> DragDocument { try JSONDecoder().decode(DragDocument.self, from: bytes()) }
        let initialBytes = try bytes()
        let initial = try read()
        guard let initialNode = initial.document.canvases["fixture-canvas"]?.nodes["left"],
              initial.document.windows.count == 1 else {
            throw DragRuntimeError("the private durable Canvas is missing its source node")
        }
        func unchanged(_ message: String) throws {
            guard try bytes() == initialBytes else { throw DragRuntimeError(message) }
        }
        func expectBar(_ message: String, matching comparison: (CGRect) -> Bool) async throws {
            do {
                let _: CGRect = try await wait(.seconds(3), message) {
                    guard let bar = self.tabBar(), let rect = self.frame(bar), comparison(rect) else { return nil }
                    return rect
                }
            } catch {
                let measured = self.tabBar().flatMap(self.frame)
                throw DragRuntimeError("\(error). Original \(original), current \(String(describing: measured)), grab \(grab)")
            }
        }
        func restored(_ message: String) async throws {
            try await expectBar(message) { abs($0.minX - original.minX) <= 2 && abs($0.minY - original.minY) <= 2 }
        }
        func localPreview(_ message: String, at point: CGPoint) async throws {
            try await expectBar(message) {
                abs($0.minX - original.minX - (point.x - grab.x)) <= 3
                    && abs($0.minY - original.minY - (point.y - grab.y)) <= 3
            }
        }
        func down() async throws {
            try post(.mouseMoved, at: grab, in: window)
            try post(.leftMouseDown, at: grab, in: window)
            heldAt = grab
            try await clock.sleep(for: .milliseconds(70))
        }
        func drag(to point: CGPoint) throws {
            try post(.leftMouseDragged, at: point, in: window)
            heldAt = point
        }
        func up(at point: CGPoint) throws {
            try post(.leftMouseUp, at: point, in: window)
            heldAt = nil
        }

        if mode == "held-pan" {
            let start = CGPoint(x: grab.x, y: grab.y + 24)
            let first = CGPoint(x: start.x + 36, y: start.y + 23)
            let second = CGPoint(x: start.x + 71, y: start.y + 47)
            var panHit: AXUIElement?
            guard bounds.insetBy(dx: 10, dy: 10).contains(second),
                  AXUIElementCopyElementAtPosition(system, Float(start.x), Float(start.y), &panHit) == .success,
                  let panHit, AXUIElementGetPid(panHit, &owner) == .success, owner == pid else {
                throw DragRuntimeError("the private Canvas cannot fit the held pan path")
            }
            func panAt(_ point: CGPoint, message: String) async throws {
                try await expectBar(message) {
                    abs($0.minX - original.minX - (point.x - start.x)) <= 3
                        && abs($0.minY - original.minY - (point.y - start.y)) <= 3
                }
            }

            try post(.otherMouseDown, at: start, in: window, button: .center)
            heldAt = start
            let _: Bool = try await wait(.seconds(1), "the physical middle button pressed") {
                CGEventSource.buttonState(.combinedSessionState, button: .center) ? true : nil
            }
            try post(.otherMouseDragged, at: first, in: window, button: .center, warp: false)
            heldAt = first
            try await panAt(first, message: "the first held middle-button pan is visible")
            // The legacy idle watchdog's one-second grace is exceeded five times.
            try await clock.sleep(for: .seconds(5))
            try await panAt(first, message: "the first pan remains visible through the held idle interval")
            guard CGEventSource.buttonState(.combinedSessionState, button: .center) else {
                throw DragRuntimeError("macOS no longer reported the physical middle button held after the first idle interval")
            }
            try post(.otherMouseDragged, at: second, in: window, button: .center, warp: false)
            heldAt = second
            try await panAt(second, message: "the same held pan accepts a new move after five idle seconds")
            try await clock.sleep(for: .seconds(5))
            guard CGEventSource.buttonState(.combinedSessionState, button: .center) else {
                throw DragRuntimeError("macOS no longer reported the physical middle button held after the second idle interval")
            }
            try post(.otherMouseUp, at: second, in: window, button: .center, warp: false)
            heldAt = nil
            let _: Bool = try await wait(.seconds(1), "the physical middle button released") {
                CGEventSource.buttonState(.combinedSessionState, button: .center) ? nil : true
            }
            try post(.mouseMoved, at: start, in: window)
            try await pause()
            try await panAt(second, message: "release settles the pan and further mouse movement leaves it unchanged")
            try unchanged("the held pan wrote the shared document")
            return ["heldPanSurvivedIdleIntervals": 2, "releaseSettledPan": true, "documentUnchanged": true]
        }

        try post(.mouseMoved, at: destination, in: window)
        try up(at: destination)
        try await pause()
        try await restored("an unarmed move and release keep the source geometry")
        try unchanged("an unarmed move or release changed the document")

        try await down()
        try drag(to: destination)
        try await localPreview("the held Canvas node follows the first local pointer", at: destination)
        try drag(to: secondMove)
        try await localPreview("the same held Canvas node follows the next local pointer", at: secondMove)
        try unchanged("an armed local preview changed the durable layout")
        try drag(to: grab)
        try await restored("return to the grab point clears the current move target")
        try unchanged("clearing the held target changed the durable layout")
        try up(at: grab)
        try await pause()
        try unchanged("a release with a cleared target committed a layout change")

        try await down()
        try drag(to: destination)
        try await localPreview("a valid Canvas move exists before Escape", at: destination)
        try key(53, flags: [])
        try await restored("Escape clears the active target before mouse-up")
        try drag(to: secondMove)
        try up(at: secondMove)
        try await pause()
        try await restored("late move and release after Escape cannot restart a gesture")
        try unchanged("the canceled gesture committed after a later move and release")

        try await down()
        try drag(to: secondMove)
        try await localPreview("the source node is armed before the outside Escape", at: secondMove)
        try drag(to: outside[0])
        try await pause()
        try key(53, flags: [])
        try await restored("Escape outside the window clears the held source preview")
        try drag(to: destination)
        try up(at: destination)
        try await pause()
        try await restored("late reentry and release cannot restore a canceled outside gesture")
        try unchanged("outside Escape failed to suppress a later owned target")

        try await down()
        try drag(to: secondMove)
        try await localPreview("the cross-boundary gesture starts on the source Canvas", at: secondMove)
        for point in outside {
            try drag(to: point)
            try await pause()
            try unchanged("outside motion changed the durable layout before any release")
        }
        try drag(to: destination)
        try await localPreview("the held pointer reenters and acquires the local target again", at: destination)
        try unchanged("the reentered target committed before release")
        try up(at: destination)
        let moved: DragDocument = try await wait(.seconds(5), "exactly one native release revision") {
            let current = try? read()
            guard let current, current.sequence > initial.sequence else { return nil }
            return current
        }
        guard moved.sequence == initial.sequence + 1,
              let movedNode = moved.document.canvases["fixture-canvas"]?.nodes["left"],
              movedNode.rect != initialNode.rect, movedNode.rect.width == initialNode.rect.width,
              movedNode.rect.height == initialNode.rect.height, moved.document.windows.count == 1 else {
            throw DragRuntimeError("release did not commit exactly one move of the original Canvas node")
        }
        try await localPreview("the dropped Canvas node holds its final local position", at: destination)
        let committed = try bytes()
        try post(.mouseMoved, at: secondMove, in: window)
        try up(at: secondMove)
        try await pause()
        try await localPreview("the completed gesture ignores further move and release events", at: destination)
        guard try bytes() == committed else { throw DragRuntimeError("after END, a later release committed again") }
        return ["unarmedPreserved": true, "armedMotionPreviewed": true, "targetClearedOnReturn": true,
                "noTargetReleasePreserved": true, "escapeClearedHeldTarget": true,
                "canceledMoveAndEndPreserved": true, "outsideEscapePreserved": true, "outsideMovesPreserved": true,
                "reentryRestoredLocalTarget": true, "outsideSamples": outside.count,
                "commitClearedPreview": true, "lateMoveAndEndPreserved": true,
                "revisionDelta": moved.sequence - initial.sequence]
    }

    private func exerciseTerminalPan(durable: URL) async throws -> [String: Any] {
        guard #available(macOS 15.2, *), CGPreflightScreenCaptureAccess() else {
            throw DragRuntimeError("the zoomed Terminal gesture needs native cropped screen capture")
        }
        if let hide = button("Hide Sidebar") { try press(hide) }
        let terminal = "Focus terminal"
        let original: CGRect = try await wait(.seconds(8), "the live Terminal surface") {
            self.button(terminal).flatMap(self.frame)
        }
        guard let reset = button("Reset Zoom"), let window = focusedWindow(),
              let priorPointer = CGEvent(source: nil)?.location else {
            throw DragRuntimeError("the private window did not expose its zoom control or pointer")
        }
        guard (attribute(reset, kAXValueAttribute) as? String) == "100%" else {
            throw DragRuntimeError("the fixture did not start at 100% Canvas zoom")
        }
        // Preserve the enlarged geometry that the pointer path exercises.
        let zoomPercent = 200
        for percent in stride(from: 110, through: zoomPercent, by: 10) {
            guard let zoomIn = button("Zoom In") else {
                throw DragRuntimeError("the Canvas zoom card did not expose Zoom In")
            }
            try press(zoomIn)
            let shown = "\(percent)%"
            let _: Bool = try await wait(.seconds(4), "the Canvas zoom settling at \(shown)") {
                self.button("Reset Zoom").flatMap { self.attribute($0, kAXValueAttribute) as? String } == shown
                    ? true : nil
            }
            try await ContinuousClock().sleep(for: .milliseconds(200))
        }
        let zoom = Double(zoomPercent) / 100
        let body: CGRect = try await wait(.seconds(5), "the zoomed native Terminal geometry") {
            guard let bounds = self.button(terminal).flatMap(self.frame),
                  abs(bounds.width - zoom * original.width) <= 1 else { return nil }
            return bounds
        }
        guard let visible = frame(window)?.intersection(body), visible.width > 145,
              visible.height > 82 else {
            throw DragRuntimeError("the zoomed Terminal does not fit the fixture pointer path")
        }
        let start = CGPoint(x: visible.minX + 25, y: visible.minY + 45)
        let first = CGPoint(x: start.x + 10, y: start.y)
        let end = CGPoint(x: start.x + 58, y: start.y)
        let sample = CGPoint(x: start.x + 26, y: start.y)
        let system = AXUIElementCreateSystemWide()
        var heldAt: CGPoint?
        defer {
            if let heldAt { try? post(.leftMouseUp, at: heldAt, in: window) }
            _ = CGWarpMouseCursorPosition(priorPointer)
        }
        func send(_ event: CGEventType, at location: CGPoint) throws {
            try post(event, at: location, in: window)
            heldAt = event == .leftMouseUp ? nil : location
        }
        func color(at center: CGPoint) async throws -> [UInt8] {
            var hit: AXUIElement?
            var owner: pid_t = 0
            let region = CGRect(x: center.x.rounded() - 2, y: center.y.rounded() - 2, width: 4, height: 4)
            guard foreground, frame(window)?.contains(region) == true,
                  AXUIElementCopyElementAtPosition(system, Float(center.x), Float(center.y), &hit) == .success,
                  let hit, AXUIElementGetPid(hit, &owner) == .success, owner == pid else {
                throw DragRuntimeError("the Terminal sample is outside the owned window")
            }
            let image = try await SCScreenshotManager.captureImage(in: region)
            guard foreground, let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
                  let bitmap = CGContext(data: nil, width: 1, height: 1, bitsPerComponent: 8,
                                         bytesPerRow: 4, space: colorSpace,
                                         bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
                  let pixels = bitmap.data?.assumingMemoryBound(to: UInt8.self) else {
                throw DragRuntimeError("the owned Terminal sample was unavailable")
            }
            bitmap.draw(image, in: CGRect(x: 0, y: 0, width: 1, height: 1))
            return Array(UnsafeBufferPointer(start: pixels, count: 3))
        }
        func difference(_ lhs: [UInt8], _ rhs: [UInt8]) -> Int {
            zip(lhs, rhs).map { abs(Int($0.0) - Int($0.1)) }.max() ?? 0
        }
        func awaitColor(at center: CGPoint, message: String, matching: ([UInt8]) -> Bool) async throws {
            let deadline = clock.now.advanced(by: .seconds(4))
            while clock.now < deadline {
                if matching(try await color(at: center)) { return }
                try await clock.sleep(for: .milliseconds(50))
            }
            throw DragRuntimeError("did not observe \(message)")
        }
        let fixtureColor: [UInt8] = [18, 31, 53]
        try await awaitColor(at: sample, message: "the PTY's fixture background") {
            difference($0, fixtureColor) <= 4
        }
        let neutral = try await color(at: sample)
        let before = try Data(contentsOf: durable)
        try post(.mouseMoved, at: start, in: window)
        try send(.leftMouseDown, at: start)
        try send(.leftMouseDragged, at: end)
        try send(.leftMouseUp, at: end)
        try await awaitColor(at: sample, message: "the normal Terminal selection highlight") {
            difference($0, neutral) >= 12
        }
        try send(.leftMouseDown, at: start)
        try send(.leftMouseUp, at: start)
        try await awaitColor(at: sample, message: "cleared Terminal selection") { difference($0, neutral) <= 4 }

        guard let hand = button("Hand tool") ?? button("Hand Tool") else {
            throw DragRuntimeError("the signed Canvas has no Hand tool")
        }
        try press(hand)
        func panFrame(to destination: CGPoint) async throws {
            let offset = destination.x - start.x
            let _: CGRect = try await wait(.seconds(4), "the Terminal pan moving by \(offset) points") {
                guard let after = self.button(terminal).flatMap(self.frame),
                      abs(after.minX - body.minX - offset) <= 1,
                      abs(after.minY - body.minY) <= 1 else { return nil }
                return after
            }
        }
        try post(.mouseMoved, at: start, in: window)
        try send(.leftMouseDown, at: start)
        try send(.leftMouseDragged, at: first)
        try await panFrame(to: first)
        try send(.leftMouseDragged, at: end)
        try await panFrame(to: end)
        let translated = CGPoint(x: sample.x + end.x - start.x, y: sample.y)
        guard difference(try await color(at: translated), neutral) <= 4 else {
            throw DragRuntimeError("the held Canvas pan painted a Terminal selection")
        }
        try send(.leftMouseUp, at: end)
        let _: Bool = try await wait(.seconds(2), "the left button released") {
            CGEventSource.buttonState(.combinedSessionState, button: .left) ? nil : true
        }
        try await panFrame(to: end)
        guard difference(try await color(at: translated), neutral) <= 4,
              try Data(contentsOf: durable) == before else {
            throw DragRuntimeError("releasing the Canvas pan selected Terminal text or changed the document")
        }
        return ["zoom": zoom, "selectionControl": true, "rawFirstDelta": 10,
                "panDidNotSelect": true, "documentUnchanged": true]
    }

    private func exerciseTerminalFocus(workspace: URL, clickTab: Bool) async throws -> [String: Any] {
        let receipt = workspace.appendingPathComponent(".hold-focus-pty-bytes")
        guard button("Focus terminal") == nil, !FileManager.default.fileExists(atPath: receipt.path),
              let add = button("Add Terminal") else {
            throw DragRuntimeError("an empty Terminal slot and its native creation action were required")
        }
        try press(add)
        let terminal: AXUIElement = try await wait(.seconds(8), "the new writable Terminal and its private PTY") {
            guard FileManager.default.fileExists(atPath: receipt.path) else { return nil }
            return self.button("Focus terminal")
        }
        if clickTab { try press(terminal) }
        try key(0, flags: [], character: 97)
        let _: Bool = try await wait(.seconds(3), "the first key in the newly attached Terminal") {
            (try? String(contentsOf: receipt, encoding: .utf8)) == "a" ? true : nil
        }

        if clickTab {
            guard let window = focusedWindow(),
                  let tab = matching(role: kAXRadioButtonRole, { $0 == "Terminal" || $0.hasPrefix("Terminal ") }),
                  let bounds = frame(tab), bounds.width > 20,
                  let priorPointer = CGEvent(source: nil)?.location else {
                throw DragRuntimeError("the active Terminal tab was unavailable for a native click")
            }
            let point = CGPoint(x: bounds.minX + 10, y: bounds.midY)
            defer { _ = CGWarpMouseCursorPosition(priorPointer) }
            try post(.leftMouseDown, at: point, in: window)
            try post(.leftMouseUp, at: point, in: window)
            try await clock.sleep(for: .milliseconds(50))
            try key(11, flags: [], character: 98)
            let _: Bool = try await wait(.seconds(3), "the Terminal retaining the key after its tab click") {
                (try? String(contentsOf: receipt, encoding: .utf8)) == "ab" ? true : nil
            }
        }

        // Command-F moves keyboard ownership to the Terminal's search field.
        try key(3, flags: .maskCommand)
        let field: AXUIElement = try await wait(.seconds(4), "the competing Terminal search input") {
            self.control("Terminal search text", role: kAXTextFieldRole)
        }
        guard let initial = attribute(field, kAXValueAttribute) as? String else {
            throw DragRuntimeError("the Terminal search input had no text value")
        }
        try await clock.sleep(for: .milliseconds(100))
        try key(25, flags: [], character: 57)
        let _: Bool = try await wait(.seconds(3), "the competing input accepting the next key") {
            guard let value = self.attribute(field, kAXValueAttribute) as? String,
                  value != initial, value.contains("9") else { return nil }
            return true
        }
        let received = try String(contentsOf: receipt, encoding: .utf8)
        guard received == (clickTab ? "ab" : "a") else {
            throw DragRuntimeError("the Terminal took input after the user moved keyboard ownership")
        }
        return ["terminalReceived": received, "competingInputRetainedFocus": true]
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
            throw DragRuntimeError("the signed window did not press \(labels(target))")
        }
    }

    private func key(_ code: CGKeyCode, flags: CGEventFlags, character: UInt16? = nil) throws {
        guard foreground else { throw DragRuntimeError("the signed fixture lost native focus") }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw DragRuntimeError("could not emit the signed fixture's shortcut")
            }
            event.flags = flags
            if down, var character {
                event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
            }
            event.postToPid(pid)
        }
    }

    private func wait<T>(_ duration: Duration, _ what: String, _ result: () -> T?) async throws -> T {
        let deadline = clock.now.advanced(by: duration)
        while clock.now < deadline {
            if let value = result() { return value }
            try await clock.sleep(for: .milliseconds(20))
        }
        throw DragRuntimeError("did not observe \(what)")
    }
}
