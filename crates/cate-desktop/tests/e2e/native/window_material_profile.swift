import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit

private struct MaterialError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct WindowMaterialProbe {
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
        guard args.count == 5, AXIsProcessTrusted(), CGPreflightScreenCaptureAccess(),
              let engine = pid_t(args[4]), engine > 1 else {
            throw MaterialError("the signed profile needs Accessibility and controlled WindowServer capture")
        }
        let original = NSWorkspace.shared.frontmostApplication
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        let screen = CGDisplayBounds(CGMainDisplayID())
        guard let visible = NSScreen.screens.first?.visibleFrame else {
            throw MaterialError("could not resolve the primary display's visible frame")
        }
        let width = min(1400, visible.width.rounded(.down) - 32)
        let height = min(950, visible.height.rounded(.down) - 2)
        let frame = CGRect(x: (visible.midX - width / 2).rounded(),
                           y: (screen.maxY - visible.midY - height / 2).rounded(),
                           width: width, height: height)
        let backdropFrame = frame.insetBy(dx: -16, dy: 0)
        guard screen.contains(backdropFrame) else {
            throw MaterialError("the active display cannot present the requested comparison with a control strip")
        }
        let cocoaFrame = CGRect(x: backdropFrame.minX, y: screen.maxY - backdropFrame.maxY,
                                width: backdropFrame.width, height: backdropFrame.height)
        let backdrop = NSWindow(contentRect: cocoaFrame, styleMask: .borderless,
                                backing: .buffered, defer: false)
        backdrop.isReleasedWhenClosed = false
        backdrop.ignoresMouseEvents = true
        backdrop.hasShadow = false
        backdrop.backgroundColor = .white
        backdrop.orderFrontRegardless()
        defer { backdrop.close(); _ = original?.activate() }

        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw MaterialError("could not create the private desktop log")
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
            throw MaterialError("could not bound the fixture Accessibility calls")
        }
        let probe = WindowMaterialProbe(pid: pid, app: app)
        let report = try await probe.measure(requested: frame, backdrop: backdrop, screen: screen, engine: engine)
        let json = try JSONSerialization.data(withJSONObject: report, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private func measure(requested: CGRect, backdrop: NSWindow, screen: CGRect,
                         engine: pid_t) async throws -> [String: Any] {
        var retry = clock.now
        let window: AXUIElement = try await wait(.seconds(14), "the active Canvas with its sidebar") {
            if !self.foreground, self.clock.now >= retry {
                _ = NSRunningApplication(processIdentifier: self.pid)?.activate()
                retry = self.clock.now.advanced(by: .milliseconds(500))
            }
            guard self.foreground, let window = self.focusedWindow(),
                  self.hasCanvasAndSidebar(window) else { return nil }
            return window
        }
        var position = requested.origin
        guard let positionValue = AXValueCreate(.cgPoint, &position),
              AXUIElementSetAttributeValue(window, kAXPositionAttribute as CFString, positionValue) == .success else {
            throw MaterialError("the active fixture window rejected the centered profile position")
        }
        let _: CGRect = try await wait(.seconds(3), "the common on-screen capture origin") {
            guard let actual = self.rect(window), abs(actual.minX - requested.minX) <= 2,
                  abs(actual.minY - requested.minY) <= 2 else { return nil }
            return actual
        }
        var size = requested.size
        guard let sizeValue = AXValueCreate(.cgSize, &size),
              AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, sizeValue) == .success else {
            throw MaterialError("the active fixture window rejected the common profile geometry")
        }
        let frame: CGRect
        do {
            frame = try await wait(.seconds(5), "the common native window rectangle") {
                guard let actual = self.rect(window), actual.size == requested.size,
                      abs(actual.minX - requested.minX) <= 2, abs(actual.minY - requested.minY) <= 2 else { return nil }
                return actual
            }
        } catch {
            throw MaterialError("\(error); requested \(requested), display \(screen), " +
                                "observed \(String(describing: rect(window)))")
        }
        let backdropFrame = frame.insetBy(dx: -16, dy: 0)
        let cocoaFrame = CGRect(x: backdropFrame.minX, y: screen.maxY - backdropFrame.maxY,
                                width: backdropFrame.width, height: backdropFrame.height)
        backdrop.setFrame(cocoaFrame, display: true)
        let backdropID = CGWindowID(backdrop.windowNumber)
        let interval = clock.now
        try await clock.sleep(for: .seconds(6))
        let idle = interval.duration(to: clock.now)
        let desktopBytes = try physicalBytes(pid)
        let engineBytes = try physicalBytes(engine)
        let ordered = try windows(frame: frame, backdropID: backdropID)
        let sidebar = CGPoint(x: frame.minX + 41, y: frame.minY + frame.height * 0.75)
        let canvas = CGPoint(x: frame.minX + frame.width * 0.61, y: sidebar.y)
        let outside = CGPoint(x: frame.maxX + 8, y: frame.midY)
        let samples = [(sidebar, [ordered.window, backdropID]), (canvas, [ordered.window, backdropID]),
                       (outside, [backdropID])]
        let original = try await sample(samples)
        backdrop.backgroundColor = .black
        backdrop.display()
        try await clock.sleep(for: .milliseconds(350))
        _ = try windows(frame: frame, backdropID: backdropID)
        let swapped = try await sample(samples)
        guard foreground, rect(window) == frame, hasCanvasAndSidebar(window) else {
            throw MaterialError("the Canvas or its fixture sidebar changed during the paired native captures")
        }
        let deltas = zip(original, swapped).map { first, second in
            zip(first, second).map { abs($0 - $1) }.max() ?? 0
        }
        var result: [String: Any] = [
            "width": Int(frame.width), "height": Int(frame.height), "windowX": frame.minX, "windowY": frame.minY,
            "idleMs": milliseconds(idle),
            "desktopPhysicalBytes": desktopBytes, "enginePhysicalBytes": engineBytes,
            "sidebarDelta": deltas[0], "canvasDelta": deltas[1], "controlBackdropDelta": deltas[2],
            "sidebarBefore": original[0], "sidebarAfter": swapped[0],
            "systemReducesTransparency": NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency,
        ]
        if let memory = ordered.backingBytes { result["windowServerBackingBytes"] = memory }
        return result
    }

    private func windows(frame: CGRect, backdropID: CGWindowID)
        throws -> (window: CGWindowID, backingBytes: UInt64?) {
        let listed = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                               kCGNullWindowID) as? [[String: Any]] ?? []
        let owned = listed.enumerated().filter {
            $0.element[kCGWindowOwnerPID as String] as? pid_t == pid
                && $0.element[kCGWindowLayer as String] as? Int == 0
        }
        guard owned.count == 1, let (index, record) = owned.first,
              let id = record[kCGWindowNumber as String] as? CGWindowID,
              let bounds = record[kCGWindowBounds as String] as? [String: Any],
              CGRect(dictionaryRepresentation: bounds as CFDictionary) == frame,
              let backdropIndex = listed.firstIndex(where: {
                  $0[kCGWindowNumber as String] as? CGWindowID == backdropID
                      && $0[kCGWindowOwnerPID as String] as? pid_t == getpid()
              }), index < backdropIndex else {
            throw MaterialError("WindowServer did not confirm the same owned window above the owned color backdrop")
        }
        return (id, record[kCGWindowMemoryUsage as String] as? UInt64)
    }

    private func sample(_ regions: [(CGPoint, [CGWindowID])]) async throws -> [[Double]] {
        guard #available(macOS 15.2, *) else {
            throw MaterialError("this profile requires the native cropped-display capture API")
        }
        var samples: [[Double]] = []
        for (center, expected) in regions {
            let rect = CGRect(x: center.x.rounded() - 4, y: center.y.rounded() - 4, width: 8, height: 8)
            guard applicationWindows(over: rect).prefix(expected.count).elementsEqual(expected) else {
                throw MaterialError("a foreign application window intersected the owned 8×8 sample at \(center)")
            }
            let image = try await SCScreenshotManager.captureImage(in: rect)
            guard applicationWindows(over: rect).prefix(expected.count).elementsEqual(expected) else {
                throw MaterialError("the owned 8×8 sample changed windows during capture")
            }
            samples.append(try channels(image))
        }
        return samples
    }

    private func applicationWindows(over rect: CGRect) -> [CGWindowID] {
        let records = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                kCGNullWindowID) as? [[String: Any]] ?? []
        return records.compactMap { record in
            guard let bounds = record[kCGWindowBounds as String] as? [String: Any],
                  let frame = CGRect(dictionaryRepresentation: bounds as CFDictionary),
                  record[kCGWindowLayer as String] as? Int == 0,
                  (record[kCGWindowAlpha as String] as? Double ?? 1) > 0,
                  frame.intersects(rect) else { return nil }
            return record[kCGWindowNumber as String] as? CGWindowID
        }
    }

    private func channels(_ image: CGImage) throws -> [Double] {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let bitmap = CGContext(data: nil, width: 8, height: 8, bitsPerComponent: 8, bytesPerRow: 32,
                                     space: space, bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let bytes = bitmap.data?.assumingMemoryBound(to: UInt8.self) else {
            throw MaterialError("could not sample the scoped WindowServer framebuffer")
        }
        bitmap.draw(image, in: CGRect(x: 0, y: 0, width: 8, height: 8))
        return (0..<3).map { channel in
            Double((0..<64).reduce(0) { $0 + Int(bytes[$1 * 4 + channel]) }) / 64
        }
    }

    private func physicalBytes(_ target: pid_t) throws -> UInt64 {
        var info = rusage_info_v4()
        let status = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                proc_pid_rusage(target, RUSAGE_INFO_V4, $0)
            }
        }
        guard status == 0, info.ri_phys_footprint > 0 else {
            throw MaterialError("could not sample an owned process's Darwin physical footprint")
        }
        return info.ri_phys_footprint
    }

    private var foreground: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    }

    private func focusedWindow() -> AXUIElement? {
        guard let window = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(window) == AXUIElementGetTypeID() else { return nil }
        return (window as! AXUIElement)
    }

    private func hasCanvasAndSidebar(_ window: AXUIElement) -> Bool {
        var pending = [window]
        var wanted: Set<String> = ["Hide Sidebar", "Set Canvas Zoom"]
        while let element = pending.popLast(), !wanted.isEmpty {
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole {
                for name in [kAXTitleAttribute, kAXDescriptionAttribute] {
                    if let label = attribute(element, name) as? String { wanted.remove(label) }
                }
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return wanted.isEmpty
    }

    private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }

    private func rect(_ element: AXUIElement) -> CGRect? {
        guard let origin = attribute(element, kAXPositionAttribute), let size = attribute(element, kAXSizeAttribute),
              CFGetTypeID(origin) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else { return nil }
        var point = CGPoint.zero
        var extent = CGSize.zero
        guard AXValueGetValue(origin as! AXValue, .cgPoint, &point),
              AXValueGetValue(size as! AXValue, .cgSize, &extent) else { return nil }
        return CGRect(origin: point, size: extent)
    }

    private func wait<T>(_ duration: Duration, _ what: String, _ value: () -> T?) async throws -> T {
        let deadline = clock.now.advanced(by: duration)
        while clock.now < deadline {
            if let result = value() { return result }
            try await clock.sleep(for: .milliseconds(20))
        }
        throw MaterialError("did not observe \(what)")
    }

    private func milliseconds(_ duration: Duration) -> Double {
        Double(duration.components.seconds) * 1000 + Double(duration.components.attoseconds) / 1e15
    }
}
