import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit

private struct TerritoryFixtureError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct WorktreeTerritoryProbe {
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
        guard args.count == 6, AXIsProcessTrusted(), CGPreflightPostEventAccess(),
              CGPreflightScreenCaptureAccess() else {
            throw TerritoryFixtureError("the fixture needs native input and window capture permission")
        }
        let original = NSWorkspace.shared.frontmostApplication
        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let home = root.appendingPathComponent("home", isDirectory: true)
        let engines = root.appendingPathComponent("engines", isDirectory: true)
        let data = root.appendingPathComponent("d", isDirectory: true)
        let device = data.appendingPathComponent("device", isDirectory: true)
        for dir in [home, engines, device] {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
        }
        try Data(#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#.utf8)
            .write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw TerritoryFixtureError("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: args[1])
        desktop.arguments = ["--workspace", args[4]]
        desktop.environment = ["HOME": home.path, "PATH": "/usr/bin:/bin",
                               "CATE_DESKTOP_DATA_ROOT": data.path, "CATE_DESKTOP_ENGINE_ROOT": engines.path,
                               "CATE_DESKTOP_RELEASE_KEY": args[3]]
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
            _ = original?.activate()
        }
        let pid = desktop.processIdentifier
        let app = AXUIElementCreateApplication(pid)
        guard AXUIElementSetMessagingTimeout(app, 0.25) == .success else {
            throw TerritoryFixtureError("could not bound the fixture Accessibility calls")
        }
        let probe = WorktreeTerritoryProbe(pid: pid, app: app)
        let result = try await probe.measure(root: root, mode: args[5])
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private func measure(root: URL, mode: String) async throws -> [String: Any] {
        var nextActivation = clock.now
        let _: Bool = try await wait(.seconds(14), "the mounted primary Canvas") {
            if !self.foreground, self.clock.now >= nextActivation {
                _ = NSRunningApplication(processIdentifier: self.pid)?.activate()
                nextActivation = self.clock.now.advanced(by: .milliseconds(500))
            }
            return self.foreground && self.control("Set Canvas Zoom", role: kAXButtonRole) != nil ? true : nil
        }
        if control("Hide Sidebar", role: kAXButtonRole) != nil { try press("Hide Sidebar") }
        try key(18, flags: .maskCommand) // Zoom to Fit
        try await clock.sleep(for: .milliseconds(450))
        var before = try await wait(.seconds(5), "the initial visible worktree panel grid") { self.scene() }
        if mode == "pocket" { return try await measurePocket(root: root, before: before) }
        let displayRoute = mode == "display-scale" ? try displayRoute(for: before) : nil
        var secondBaseline: [[Int]] = []
        if let route = displayRoute {
            let second = try await moveWindow(from: before, to: route.secondOrigin)
            secondBaseline = try await colors(in: second.window, at: corridorPoints(in: second.window),
                                              scale: route.secondScale)
            before = try await moveWindow(from: before, to: route.firstOrigin)
        }
        let samplePoints = try corridorPoints(in: before.window)
        let baseline = try await colors(in: before.window, at: samplePoints, scale: displayRoute?.firstScale)
        try Data().write(to: root.appendingPathComponent("sampled-primary-canvas"), options: .atomic)
        let ready = root.appendingPathComponent("managed-territories-ready").path
        let _: Bool = try await wait(.seconds(20), "the confirmed real managed checkouts") {
            FileManager.default.fileExists(atPath: ready) &&
                self.control("New Terminal in Worktree", role: kAXButtonRole) != nil ? true : nil
        }
        try press("New Terminal in Worktree")
        let _: Bool = try await wait(.seconds(4), "all three Ready managed checkout entries") {
            (1...3).allSatisfy { group in
                self.controls(role: kAXMenuItemRole).contains { self.label(of: $0).hasPrefix("New Terminal in territory-\(group)") }
            } ? true : nil
        }
        try key(53) // close the menu without changing Canvas focus
        try await clock.sleep(for: .milliseconds(350))
        guard let grouped = scene(), grouped.window == before.window, grouped.anchor == before.anchor else {
            throw TerritoryFixtureError("group publication unexpectedly changed the captured Canvas geometry")
        }
        let after = try await colors(in: grouped.window, at: samplePoints, scale: displayRoute?.firstScale)
        var result: [String: Any] = [
            "mountedTerminals": mountedTerminals(in: grouped.window), "sampledBackgroundPixels": samplePoints.count,
            "changedBackgroundPixels": changedPixels(baseline, after),
        ]
        if let route = displayRoute {
            let second = try await moveWindow(from: grouped, to: route.secondOrigin)
            let secondColors = try await colors(in: second.window, at: corridorPoints(in: second.window),
                                               scale: route.secondScale)
            let returned = try await moveWindow(from: grouped, to: route.firstOrigin)
            let returnedColors = try await colors(in: returned.window, at: corridorPoints(in: returned.window),
                                                 scale: route.firstScale)
            result["displayScales"] = [route.firstScale, route.secondScale, route.firstScale]
            result["changedBackgroundPixelsOnSecondDisplay"] = changedPixels(secondBaseline, secondColors)
            result["changedBackgroundPixelsAfterReturning"] = changedPixels(baseline, returnedColors)
        } else if mode == "gestures" {
            let usageBefore = try usage()
            guard let pointer = CGEvent(source: nil)?.location else {
                throw TerritoryFixtureError("could not save the native pointer before gestures")
            }
            defer { _ = CGWarpMouseCursorPosition(pointer) }
            let panSent = try wheel(window: grouped.window, delta: -36, flags: [])
            let panned = try await wait(.seconds(3), "physical pan of the managed nodes") {
                guard let current = self.scene(), current.anchor.width == grouped.anchor.width,
                      abs(current.anchor.minY - grouped.anchor.minY) >= 8 else { return nil as Scene? }
                return current
            }
            let panMs = milliseconds(panSent.duration(to: clock.now))
            let zoomSent = try wheel(window: panned.window, delta: 32, flags: .maskControl)
            let zoomed = try await wait(.seconds(3), "physical zoom of the managed nodes") {
                guard let current = self.scene(), abs(current.anchor.width / panned.anchor.width - 1) > 0.05 else {
                    return nil as Scene?
                }
                return current
            }
            let usageAfter = try usage()
            result["canvasPanPoints"] = panned.anchor.minY - grouped.anchor.minY
            result["canvasPanObservedMs"] = panMs
            result["canvasZoomObservedMs"] = milliseconds(zoomSent.duration(to: clock.now))
            result["canvasZoomWidthRatio"] = zoomed.anchor.width / panned.anchor.width
            result["desktopPhysicalBytes"] = usageAfter.footprint
            result["desktopCPUMs"] = Double(usageAfter.cpu - usageBefore.cpu) / 1e6
        } else if mode == "node-moves" {
            result.merge(try await observeNodeMoves(root: root), uniquingKeysWith: { _, measured in measured })
        }
        return result
    }

    private func measurePocket(root: URL, before: Scene) async throws -> [String: Any] {
        guard let opposite = tabbar(8), mountedTerminals(in: before.window) == 8,
              before.window.contains(opposite) else {
            throw TerritoryFixtureError("the signed Canvas did not show all eight ring nodes")
        }
        let xSpan = opposite.midX - before.anchor.midX
        let ySpan = opposite.minY - before.anchor.minY
        guard xSpan > 120, ySpan > 120 else {
            throw TerritoryFixtureError("the initial ring has no observable projected cavity")
        }
        let pocket = [0.44, 0.47, 0.50, 0.53, 0.56].flatMap { x in
            [0.52, 0.55, 0.58, 0.61, 0.64].map { y in
                CGPoint(x: before.anchor.midX + xSpan * x, y: before.anchor.minY + ySpan * y)
            }
        }
        let exterior = [0.24, 0.36, 0.48, 0.60, 0.72].map { y in
            CGPoint(x: before.anchor.minX - xSpan * 0.12, y: before.anchor.minY + ySpan * y)
        }
        let points = pocket + exterior
        let baseline = try await colors(in: before.window, at: points)
        try Data().write(to: root.appendingPathComponent("sampled-primary-canvas"), options: .atomic)

        let isolated = root.appendingPathComponent("isolated-territory-ready").path
        let _: Bool = try await wait(.seconds(16), "the isolated managed member and checkout menu") {
            FileManager.default.fileExists(atPath: isolated) &&
                self.control("New Terminal in Worktree", role: kAXButtonRole) != nil ? true : nil
        }
        try press("New Terminal in Worktree")
        let _: Bool = try await wait(.seconds(4), "the single Ready managed checkout shown by Desktop") {
            self.controls(role: kAXMenuItemRole).contains {
                self.label(of: $0).hasPrefix("New Terminal in territory-1")
            } ? true : nil
        }
        try key(53)
        try await clock.sleep(for: .milliseconds(350))
        let single = try await colors(in: before.window, at: points)
        try Data().write(to: root.appendingPathComponent("isolated-territory-sampled"), options: .atomic)

        let ready = root.appendingPathComponent("managed-territories-ready").path
        let _: Bool = try await wait(.seconds(10), "the complete eight-node managed ring binding") {
            FileManager.default.fileExists(atPath: ready) ? true : nil
        }
        try await clock.sleep(for: .milliseconds(350))
        guard let grouped = scene(), grouped.window == before.window, grouped.anchor == before.anchor,
              tabbar(8) == opposite, mountedTerminals(in: before.window) == 8 else {
            throw TerritoryFixtureError("ring publication unexpectedly changed the captured geometry")
        }
        let ring = try await colors(in: before.window, at: points)
        func changes(_ after: [[Int]], indices: Range<Int>) -> Int {
            indices.filter { index in
                zip(baseline[index], after[index]).contains { abs($0 - $1) > 5 }
            }.count
        }
        return [
            "mountedTerminals": 8, "sampledPocketPixels": pocket.count, "sampledExteriorPixels": exterior.count,
            "changedPocketPixelsWithAnIsolatedPanel": changes(single, indices: 0..<pocket.count),
            "changedPocketPixelsWithARing": changes(ring, indices: 0..<pocket.count),
            "changedExteriorPixelsWithARing": changes(ring, indices: pocket.count..<points.count),
        ]
    }

    private func observeNodeMoves(root: URL) async throws -> [String: Any] {
        guard let before = tabbar(10), let anchor = tabbar(1),
              let sameRow = tabbar(9), let sameColumn = tabbar(14) else {
            throw TerritoryFixtureError("the managed node sweep lacks its initial geometry")
        }
        let scaleX = (before.minX - sameRow.minX) / 260
        let scaleY = (sameColumn.minY - before.minY) / 210
        let usageBefore = try usage()
        let started = clock.now
        try Data().write(to: root.appendingPathComponent("node-sweep-ready"), options: .atomic)
        for step in 0...90 {
            let angle = Double(step) / 90 * 2 * Double.pi
            let dx = step == 90 ? 0 : cos(angle) * 160 * scaleX
            let dy = step == 90 ? 0 : sin(angle) * 130 * scaleY
            do {
                let _: CGRect = try await wait(.seconds(3), "published managed node geometry at step \(step)") {
                    guard let frame = self.tabbar(10), abs(frame.minX - before.minX - dx) <= 1.25,
                          abs(frame.minY - before.minY - dy) <= 1.25, self.tabbar(1) == anchor else { return nil }
                    return frame
                }
            } catch {
                throw TerritoryFixtureError("\(error); expected \(before.offsetBy(dx: dx, dy: dy)), " +
                                            "node \(String(describing: tabbar(10))), anchor \(anchor) " +
                                            "to \(String(describing: tabbar(1)))")
            }
            try Data().write(to: root.appendingPathComponent("node-sweep-\(step)-visible"), options: .atomic)
        }
        let elapsed = milliseconds(started.duration(to: clock.now))
        let usageAfter = try usage()
        return ["observedNodePositions": 91, "nodeSweepAXElapsedMs": elapsed,
                "desktopPhysicalBytes": usageAfter.footprint,
                "desktopCPUMs": Double(usageAfter.cpu - usageBefore.cpu) / 1e6]
    }

    private struct Scene {
        let window: CGRect
        let anchor: CGRect
    }

    private struct DisplayRoute {
        let firstOrigin: CGPoint
        let firstScale: CGFloat
        let secondOrigin: CGPoint
        let secondScale: CGFloat
    }

    private func displayRoute(for scene: Scene) throws -> DisplayRoute {
        let displays = NSScreen.screens.compactMap { screen -> (bounds: CGRect, scale: CGFloat)? in
            guard let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber,
                  CGDisplayIsInMirrorSet(number.uint32Value) == 0 else { return nil }
            return (CGDisplayBounds(number.uint32Value), screen.backingScaleFactor)
        }
        guard let first = displays.first(where: { $0.bounds.contains(scene.window) }),
              let second = displays.first(where: {
                  $0.scale != first.scale && $0.bounds.width >= scene.window.width + 16
                      && $0.bounds.height >= scene.window.height + 80
              }) else {
            throw TerritoryFixtureError("the scale case needs two non-mirrored displays of different backing scales that fit the fixture window")
        }
        return DisplayRoute(
            firstOrigin: scene.window.origin, firstScale: first.scale,
            secondOrigin: CGPoint(x: second.bounds.midX - scene.window.width / 2,
                                  y: second.bounds.midY - scene.window.height / 2),
            secondScale: second.scale
        )
    }

    private func moveWindow(from baseline: Scene, to origin: CGPoint) async throws -> Scene {
        var position = origin
        guard foreground, let raw = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(raw) == AXUIElementGetTypeID(),
              let value = AXValueCreate(.cgPoint, &position),
              AXUIElementSetAttributeValue(raw as! AXUIElement, kAXPositionAttribute as CFString, value) == .success
        else { throw TerritoryFixtureError("could not move the private territory fixture window") }
        return try await wait(.seconds(4), "the moved Canvas with unchanged logical geometry") {
            guard let current = self.scene(),
                  abs(current.window.minX - origin.x) < 1, abs(current.window.minY - origin.y) < 1,
                  current.window.size == baseline.window.size,
                  current.anchor.size == baseline.anchor.size,
                  abs((current.anchor.minX - current.window.minX)
                      - (baseline.anchor.minX - baseline.window.minX)) < 1,
                  abs((current.anchor.minY - current.window.minY)
                      - (baseline.anchor.minY - baseline.window.minY)) < 1 else { return nil }
            return current
        }
    }

    private func changedPixels(_ before: [[Int]], _ after: [[Int]]) -> Int {
        zip(before, after).filter { (base, ready) in
            zip(base, ready).contains { abs($0.0 - $0.1) > 5 }
        }.count
    }

    private var foreground: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    }

    private func scene() -> Scene? {
        guard foreground, let raw = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(raw) == AXUIElementGetTypeID(), let window = rect(raw as! AXUIElement),
              let anchor = tabbar(1), window.contains(anchor) else { return nil }
        return Scene(window: window, anchor: anchor)
    }

    private func tabbar(_ index: Int) -> CGRect? {
        let name = String(format: "Territory T%02d", index)
        guard let tab = control(name, role: kAXRadioButtonRole),
              let parent = attribute(tab, kAXParentAttribute), CFGetTypeID(parent) == AXUIElementGetTypeID(),
              let frame = rect(parent as! AXUIElement), frame.width > 0 else { return nil }
        return frame
    }

    private func mountedTerminals(in window: CGRect) -> Int {
        (1...20).filter { tabbar($0).map { window.contains($0) } == true }.count
    }

    private func corridorPoints(in window: CGRect) throws -> [CGPoint] {
        var points: [CGPoint] = []
        for index in 2...4 {
            guard let first = tabbar(index), let second = tabbar(index + 4), window.contains(first),
                  window.contains(second), second.minY - first.minY > 24 else {
                throw TerritoryFixtureError("the managed fixture does not expose the original same-column node gap")
            }
            let step = second.minY - first.minY
            for x in [0.20, 0.35, 0.50, 0.65, 0.80] {
                for y in [0.69, 0.73, 0.77, 0.81] {
                    points.append(CGPoint(x: first.minX + first.width * x, y: first.minY + step * y))
                }
            }
        }
        return points
    }

    private func colors(in window: CGRect, at points: [CGPoint], scale: CGFloat? = nil) async throws -> [[Int]] {
        let visible = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        let matching = visible.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }
        guard matching.count == 1, let owned = matching.first, owned.frame.size == window.size,
              points.allSatisfy({ window.contains($0) }) else {
            throw TerritoryFixtureError("could not isolate the signed Canvas framebuffer")
        }
        let filter = SCContentFilter(desktopIndependentWindow: owned)
        if let scale, CGFloat(filter.pointPixelScale) != scale {
            throw TerritoryFixtureError("Canvas capture scale \(filter.pointPixelScale) differs from its display scale \(scale)")
        }
        let config = SCStreamConfiguration()
        config.width = Int(window.width * (scale ?? 1))
        config.height = Int(window.height * (scale ?? 1))
        config.ignoreShadowsSingleWindow = true
        config.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        if scale != nil, image.width != config.width || image.height != config.height {
            throw TerritoryFixtureError("Canvas capture lost the new display's pixel dimensions")
        }
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let bitmap = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                                     bytesPerRow: image.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let raw = bitmap.data else { throw TerritoryFixtureError("could not sample the Canvas colors") }
        bitmap.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = raw.assumingMemoryBound(to: UInt8.self)
        return points.map { point in
            let x = Int((point.x - window.minX) / window.width * CGFloat(image.width))
            let y = Int((point.y - window.minY) / window.height * CGFloat(image.height))
            let offset = 4 * (y * image.width + x)
            return (0..<3).map { Int(bytes[offset + $0]) }
        }
    }

    private func wheel(window: CGRect, delta: Int32, flags: CGEventFlags) throws -> ContinuousClock.Instant {
        let point = CGPoint(x: window.minX + 16, y: window.minY + 120)
        guard foreground, owns(point),
              CGWarpMouseCursorPosition(point) == .success,
              let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: delta, wheel2: 0, wheel3: 0) else {
            throw TerritoryFixtureError("could not post a physical wheel to the owned native Canvas")
        }
        wheel.location = point
        wheel.flags = flags
        let sent = clock.now
        wheel.post(tap: .cghidEventTap)
        return sent
    }

    private func owns(_ point: CGPoint) -> Bool {
        let system = AXUIElementCreateSystemWide()
        var hit: AXUIElement?
        var owner: pid_t = 0
        return AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success
            && hit.map { AXUIElementGetPid($0, &owner) == .success && owner == pid } == true
    }

    private func usage() throws -> (cpu: UInt64, footprint: UInt64) {
        var info = rusage_info_v4()
        let status = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) }
        }
        guard status == 0, info.ri_phys_footprint > 0 else {
            throw TerritoryFixtureError("could not sample the owned Desktop resource usage")
        }
        return (info.ri_user_time + info.ri_system_time, info.ri_phys_footprint)
    }

    private func key(_ code: CGKeyCode, flags: CGEventFlags = []) throws {
        guard foreground else { throw TerritoryFixtureError("the native Canvas lost focus") }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw TerritoryFixtureError("could not create the native Canvas shortcut")
            }
            event.flags = flags
            event.postToPid(pid)
        }
    }

    private func press(_ name: String) throws {
        guard foreground, let target = control(name, role: kAXButtonRole),
              AXUIElementPerformAction(target, kAXPressAction as CFString) == .success else {
            throw TerritoryFixtureError("the native Canvas did not accept \(name)")
        }
    }

    private func control(_ name: String, role: String) -> AXUIElement? {
        controls(role: role).first { label(of: $0) == name }
    }

    private func controls(role: String) -> [AXUIElement] {
        var pending = [app]
        var visited = Set<AXUIElement>()
        var found: [AXUIElement] = []
        while let element = pending.popLast(), visited.count < 1500 {
            var owner: pid_t = 0
            guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
                  visited.insert(element).inserted else { continue }
            if attribute(element, kAXRoleAttribute) as? String == role { found.append(element) }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            if CFEqual(element, app) {
                pending.append(contentsOf: attribute(element, kAXWindowsAttribute) as? [AXUIElement] ?? [])
            }
        }
        return found
    }

    private func label(of element: AXUIElement) -> String {
        (attribute(element, kAXTitleAttribute) as? String).flatMap { $0.isEmpty ? nil : $0 }
            ?? attribute(element, kAXDescriptionAttribute) as? String ?? ""
    }

    private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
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

    private func wait<T>(_ duration: Duration, _ what: String, _ value: () -> T?) async throws -> T {
        let deadline = clock.now.advanced(by: duration)
        while clock.now < deadline {
            if let result = value() { return result }
            try await clock.sleep(for: .milliseconds(10))
        }
        throw TerritoryFixtureError("the native Canvas did not expose \(what)")
    }

    private func milliseconds(_ duration: Duration) -> Double {
        Double(duration.components.seconds) * 1000 + Double(duration.components.attoseconds) / 1e15
    }
}
