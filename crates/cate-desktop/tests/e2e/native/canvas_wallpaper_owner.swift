import AppKit
import ApplicationServices
import Darwin
import Foundation
import ImageIO
import ScreenCaptureKit

private struct WallpaperProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct CanvasWallpaperOwnerProbe {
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
              args[4] == "settings" || CGPreflightScreenCaptureAccess() else {
            throw WallpaperProbeError("the signed Canvas test needs native input and window capture permission")
        }
        let previous = NSWorkspace.shared.frontmostApplication
        defer { _ = previous?.activate() }

        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let home = root.appendingPathComponent("home", isDirectory: true)
        let engines = root.appendingPathComponent("engines", isDirectory: true)
        let device = root.appendingPathComponent("d/device", isDirectory: true)
        let sources = root.appendingPathComponent("sources", isDirectory: true)
        for directory in [home, engines, device, sources] {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
        }
        try Data(#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#.utf8)
            .write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)
        if args[4] == "bundled" {
            try report(await bundled(args, root: root, device: device))
            return
        }
        let image = sources.appendingPathComponent("wall.PNG")
        let text = sources.appendingPathComponent("notes.txt")
        try Data("unsupported private source\n".utf8).write(to: text)
        let png = try makePNG(image)

        var result: [String: Any] = [
            "pngWidth": png.width, "pngHeight": png.height, "pngMime": "image/png",
            "unsupportedTextDecoded": CGImageSourceCreateWithURL(text as CFURL, nil)
                .flatMap { CGImageSourceCreateImageAtIndex($0, 0, nil) } != nil,
        ]
        if args[4] == "settings" {
            result.merge(try await withDesktop(args, root: root) { try await $0.settings() }) { _, measured in measured }
        } else {
            let baseline = try await withDesktop(args, root: root) { probe in
                let before = try await probe.capture()
                try await probe.clock.sleep(for: .milliseconds(150))
                let repeated = try await probe.capture()
                guard before.size == repeated.size else {
                    throw WallpaperProbeError("baseline Canvas bounds unexpectedly changed")
                }
                return (before, changed(before.samples, repeated.samples))
            }
            let prefs = device.appendingPathComponent("canvas-settings.json")
            let selection: [String: Any] = [
                "canvasBackgroundImagePath": image.path, "canvasBackgroundImageOpacity": 1.0,
                "snapToGrid": false, "placementPicker": true,
            ]
            try JSONSerialization.data(withJSONObject: selection).write(to: prefs, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: prefs.path)
            let after = try await withDesktop(args, root: root) { try await $0.capture() }
            guard baseline.0.size == after.size else {
                throw WallpaperProbeError("the selected and baseline Canvas sizes differ")
            }
            let saved = try JSONSerialization.jsonObject(with: Data(contentsOf: prefs)) as? [String: Any]
            result["selectedPathPreserved"] = saved?["canvasBackgroundImagePath"] as? String == image.path
                && saved?["canvasBackgroundImageOpacity"] as? Double == 1
            result["sampledCanvasPixels"] = after.samples.count
            result["backgroundSamplesStableWithoutWallpaper"] = baseline.1 == 0
            result["changedCanvasPixels"] = changed(baseline.0.samples, after.samples)
            result["newWallpaperColoredPixels"] = zip(baseline.0.samples, after.samples).filter { before, after in
                !hasWallpaperColor(before) && hasWallpaperColor(after)
            }.count
            result["canvasWidth"] = baseline.0.size.width
            result["canvasHeight"] = baseline.0.size.height
        }
        result["managedDirectoryPresent"] = ["d/canvas-backgrounds", "d/device/canvas-backgrounds"]
            .contains { FileManager.default.fileExists(atPath: root.appendingPathComponent($0).path) }
        try report(result)
    }

    private static func report(_ result: [String: Any]) throws {
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private static func bundled(_ args: [String], root: URL, device: URL) async throws -> [String: Any] {
        let baseline = try await withDesktop(args, root: root) { try await $0.stableCapture() }
        let prefs = device.appendingPathComponent("canvas-settings.json")
        var differences: [String: [String: Int]] = [:]
        var previous = ["none": baseline]
        for id in ["hillside", "lighthouse", "snowy-pass"] {
            let selection: [String: Any] = [
                "canvasBackgroundImagePath": "builtin:\(id)", "canvasBackgroundImageOpacity": 1.0,
                "snapToGrid": false, "placementPicker": true,
            ]
            try JSONSerialization.data(withJSONObject: selection).write(to: prefs, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: prefs.path)
            let captured = try await withDesktop(args, root: root) { try await $0.stableCapture() }
            guard captured.size == baseline.size else {
                throw WallpaperProbeError("the bundled \(id) capture changed Canvas bounds")
            }
            differences[id] = previous.mapValues { changed($0.samples, captured.samples) }
            previous[id] = captured
        }
        return ["sampledCanvasPixels": baseline.samples.count, "differences": differences]
    }

    private static func makePNG(_ url: URL) throws -> CGImage {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let bitmap = CGContext(data: nil, width: 16, height: 16, bitsPerComponent: 8,
                                     bytesPerRow: 64, space: space,
                                     bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
              let writer = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
            throw WallpaperProbeError("could not create the private synthetic PNG")
        }
        bitmap.setFillColor(red: 0.96, green: 0.04, blue: 0.8, alpha: 1)
        bitmap.fill(CGRect(x: 0, y: 0, width: 16, height: 16))
        guard let authored = bitmap.makeImage() else { throw WallpaperProbeError("could not create PNG pixels") }
        CGImageDestinationAddImage(writer, authored, nil)
        guard CGImageDestinationFinalize(writer),
              let reader = CGImageSourceCreateWithURL(url as CFURL, nil),
              CGImageSourceGetType(reader) as String? == "public.png",
              let image = CGImageSourceCreateImageAtIndex(reader, 0, nil) else {
            throw WallpaperProbeError("the synthetic wallpaper did not decode as PNG")
        }
        return image
    }

    private static func withDesktop<T>(_ args: [String], root: URL,
                                       _ measure: (CanvasWallpaperOwnerProbe) async throws -> T) async throws -> T {
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw WallpaperProbeError("could not create the private desktop log")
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
            throw WallpaperProbeError("could not bound the fixture Accessibility calls")
        }
        let probe = CanvasWallpaperOwnerProbe(pid: pid, app: app)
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

    private func settings() async throws -> [String: Any] {
        try key(43, flags: .maskCommand)
        try await type("Canvas", into: "Search settings")
        try await press("Canvas")
        let _: Bool = try await wait(.seconds(5), "the mounted Canvas settings controls") {
            self.button("Hide Canvas Settings") != nil &&
                self.control("Snap to grid", role: kAXCheckBoxRole) != nil &&
                self.control("Recommend where new panels go", role: kAXCheckBoxRole) != nil ? true : nil
        }
        let labels = controls().flatMap(self.labels)
        let chooser = ["Choose…", "Choose Image", "Choose Background Image", "Select Background Image", "Custom"]
        return ["canvasSettingsMounted": true, "customChooserVisible": chooser.contains(where: { button($0) != nil }),
                "backgroundSectionVisible": labels.contains("Background image"),
                "bundledSwatchVisible": labels.contains("Lighthouse") || labels.contains("Snowy Pass")]
    }

    private struct Samples {
        let size: CGSize
        let samples: [[Int]]
    }

    private func stableCapture() async throws -> Samples {
        var previous = try await capture()
        for _ in 0..<4 {
            try await clock.sleep(for: .milliseconds(500))
            let next = try await capture()
            guard previous.size == next.size else {
                throw WallpaperProbeError("the fixture Canvas bounds changed between captures")
            }
            if Self.changed(previous.samples, next.samples) == 0 { return next }
            previous = next
        }
        throw WallpaperProbeError("the fixture Canvas pixels did not settle")
    }

    private func capture() async throws -> Samples {
        if button("Hide Sidebar") != nil { try await press("Hide Sidebar") }
        let frame: CGRect = try await wait(.seconds(5), "the owned Canvas with the sidebar closed") {
            guard self.foreground, self.button("Show Sidebar") != nil, let window = self.focusedWindow(),
                  let rect = self.frame(window) else { return nil }
            return rect
        }
        let owned = try await shareableWindow(matching: frame)
        let filter = SCContentFilter(desktopIndependentWindow: owned)
        let config = SCStreamConfiguration()
        config.width = Int(owned.frame.width)
        config.height = Int(owned.frame.height)
        config.ignoreShadowsSingleWindow = true
        config.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let bitmap = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                                     bytesPerRow: image.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let raw = bitmap.data else { throw WallpaperProbeError("could not decode the signed Canvas colors") }
        bitmap.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = raw.assumingMemoryBound(to: UInt8.self)
        let samples = [0.17, 0.27, 0.37, 0.47, 0.57, 0.67, 0.77, 0.87].flatMap { x in
            [0.59, 0.64, 0.69, 0.74, 0.79, 0.84].map { y in
                let column = Int(x * Double(image.width))
                let row = Int(y * Double(image.height))
                let offset = 4 * (row * image.width + column)
                return (0..<3).map { Int(bytes[offset + $0]) }
            }
        }
        return Samples(size: owned.frame.size, samples: samples)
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
        throw WallpaperProbeError("could not isolate the signed Canvas framebuffer: AX \(frame), owned \(ownedFrames)")
    }

    private static func changed(_ lhs: [[Int]], _ rhs: [[Int]]) -> Int {
        zip(lhs, rhs).filter { before, after in
            zip(before, after).contains { abs($0 - $1) > 5 }
        }.count
    }

    private static func hasWallpaperColor(_ rgb: [Int]) -> Bool {
        rgb[0] - rgb[1] > 70 && rgb[2] - rgb[1] > 55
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

    private func press(_ label: String) async throws {
        let target = try await wait(.seconds(5), label) { self.button(label) }
        try press(target)
    }

    private func press(_ target: AXUIElement) throws {
        guard foreground, enabled(target),
              AXUIElementPerformAction(target, kAXPressAction as CFString) == .success else {
            throw WallpaperProbeError("the signed window did not press \(labels(target))")
        }
    }

    private func type(_ text: String, into label: String) async throws {
        let field = try await wait(.seconds(5), label) { self.control(label, role: kAXTextFieldRole) }
        guard foreground, AXUIElementSetAttributeValue(field, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success else {
            throw WallpaperProbeError("the signed input could not focus \(label)")
        }
        try key(0, flags: .maskCommand) // Select All
        for var character in text.utf16 {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true) else {
                throw WallpaperProbeError("could not send the signed fixture's synthetic query")
            }
            event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
            event.postToPid(pid)
        }
        let _: AXUIElement = try await wait(.seconds(4), "the exact synthetic text in \(label)") {
            guard let input = self.control(label, role: kAXTextFieldRole),
                  self.attribute(input, kAXValueAttribute) as? String == text else { return nil }
            return input
        }
    }

    private func key(_ code: CGKeyCode, flags: CGEventFlags) throws {
        guard foreground else { throw WallpaperProbeError("the signed fixture lost native focus") }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw WallpaperProbeError("could not emit the signed fixture's shortcut")
            }
            event.flags = flags
            event.postToPid(pid)
        }
    }

    private func wait<T>(_ duration: Duration, _ what: String, _ result: () -> T?) async throws -> T {
        let deadline = clock.now.advanced(by: duration)
        while clock.now < deadline {
            if let value = result() { return value }
            try await clock.sleep(for: .milliseconds(20))
        }
        throw WallpaperProbeError("did not observe \(what)")
    }
}
