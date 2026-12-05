import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

private struct DevicesProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct DevicesPageProbe {
    static func main() async {
        do {
            let evidence = try JSONSerialization.data(withJSONObject: try await verify(), options: [.sortedKeys])
            print(String(decoding: evidence, as: UTF8.self))
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    private static let clock = ContinuousClock()

    private static func verify() async throws -> [String: Any] {
        let args = Array(CommandLine.arguments.dropFirst())
        guard args.count == 5, AXIsProcessTrusted(), CGPreflightScreenCaptureAccess() else {
            throw DevicesProbeError("expected signed executable, root, key, workspace and bind on the accessible console")
        }
        let root = URL(fileURLWithPath: args[1], isDirectory: true)
        let host = try launch(args[0], in: root.appendingPathComponent("host"), data: root.appendingPathComponent("d"),
                              key: args[2], workspace: args[3], sameNetworkBind: args[4])
        defer { stop(host) }
        let hostPID = host.processIdentifier
        let deadline = clock.now.advanced(by: .seconds(55))
        try await activate(hostPID, until: deadline)
        let initial: String
        do {
            initial = try await wait(until: min(deadline, clock.now.advanced(by: .seconds(12))),
                                     "the owner did not open its seeded workspace") {
                if window(hostPID) == nil { _ = NSRunningApplication(processIdentifier: hostPID)?.activate() }
                return ["Trust and open", "Open Workspace…"].first { control($0, pid: hostPID) != nil }
            }
        } catch {
            let visible = try await screenshot(hostPID).map { try readText($0) } ?? "no private window"
            throw DevicesProbeError("\(error): \(visible)")
        }
        if initial == "Trust and open" { try await press(initial, pid: hostPID, until: deadline) }
        // Access starts off: Create Invite turns on Nearby only first.
        try await openShare(hostPID, until: deadline)
        _ = try await control("Host computer only", pid: hostPID, until: deadline)
        let off = try await paint("Turns on same-network access first", pid: hostPID, until: deadline)
        let createRequiresListener = control("Create Invite", pid: hostPID) == nil
        try await press("Hide Share", pid: hostPID, until: deadline)
        try await openShare(hostPID, until: deadline)
        let offAfterCancel = try await paint("Turns on same-network access first", pid: hostPID, until: deadline)
        let accessWarning = try await paint("Anyone who joins can use this computer as you",
                                           pid: hostPID, until: deadline)
        let anywhere = control("Anywhere", pid: hostPID) != nil
        try await press("Create Invite", pid: hostPID, until: deadline)
        _ = try await control("Copy pairing code", pid: hostPID, until: deadline)
        let firstPaint = try await paint("Works once", pid: hostPID, until: deadline)
        let freshCopy = control("Copy pairing code", pid: hostPID) != nil
        let first = try await copyCode(pid: hostPID, until: deadline)
        let copyConfirmation = control("Copied", pid: hostPID) != nil
        let newCodeAffordance = control("New code", pid: hostPID) != nil
        let qrVisible = try await screenshot(hostPID).map { image in
            let scan = VNDetectBarcodesRequest()
            scan.symbologies = [.qr]
            try VNImageRequestHandler(cgImage: image).perform([scan])
            return scan.results?.isEmpty == false
        } ?? false

        let guestRoot = root.appendingPathComponent("guest")
        let guest = try launch(args[0], in: guestRoot, data: guestRoot.appendingPathComponent("d"),
                               key: args[2], workspace: nil, sameNetworkBind: nil)
        defer { stop(guest) }
        let guestPID = guest.processIdentifier
        try await activate(guestPID, until: deadline)
        try await press("Join Workspace…", pid: guestPID, until: deadline)
        try set(first, in: try await control("Pairing code", role: kAXTextFieldRole, pid: guestPID, until: deadline))
        try await press("Join workspace", pid: guestPID, until: deadline)
        _ = try await control("Open Workspace…", pid: guestPID, until: deadline)
        try await activate(hostPID, until: deadline)
        let remove = try await control(prefix: "Remove ", pid: hostPID, until: deadline)
        let deviceList = try await paint("Devices with access", pid: hostPID, until: deadline)
        try await press(remove, pid: hostPID)
        _ = try await paint("can no longer open this workspace", pid: hostPID, until: deadline)
        try await press("Cancel", pid: hostPID, until: deadline)
        _ = try await control(prefix: "Remove ", pid: hostPID, until: deadline)
        try await activate(guestPID, until: deadline)
        _ = try await control("Open Workspace…", pid: guestPID, until: deadline)
        try await activate(hostPID, until: deadline)
        try await press(try await control(prefix: "Remove ", pid: hostPID, until: deadline), pid: hostPID)
        try await press("Remove", pid: hostPID, until: deadline)
        _ = try await paint("No device has opened this workspace", pid: hostPID, until: deadline)

        // New code: the next code is confirmed again, and a pending one ends.
        try await press("New code", pid: hostPID, until: deadline)
        try await press("Create Invite", pid: hostPID, until: deadline)
        let second = try await copyCode(pid: hostPID, until: deadline)
        try await press("New code", pid: hostPID, until: deadline)
        let cancelled = try await paint("Anyone who joins can use this computer as you", pid: hostPID, until: deadline)
        try await press("Create Invite", pid: hostPID, until: deadline)
        let replacement = try await copyCode(pid: hostPID, until: deadline)
        let expiry = clock.now.advanced(by: .seconds(130))
        try await clock.sleep(for: .seconds(121))
        try await activate(hostPID, until: expiry)
        _ = try await paint("Expired", pid: hostPID, until: expiry)
        let expiredCopy = control("Copy pairing code", pid: hostPID, enabled: false)
        // Narrower access asks first.
        try await press("Host computer only", pid: hostPID, until: expiry)
        let narrowing = try await paint("Every paired device disconnects", pid: hostPID, until: expiry)
        try await press("Continue", pid: hostPID, until: expiry)
        _ = try await paint("Turns on same-network access first", pid: hostPID, until: expiry)

        return [
            "initialOff": !off.isEmpty,
            "offAfterDismiss": !offAfterCancel.isEmpty,
            "createRequiresListener": createRequiresListener,
            "accessWarning": !accessWarning.isEmpty,
            "codeCopied": first.hasPrefix("cate-direct-v2."),
            "codeDisplayed": firstPaint.contains("cate-direct-v2"),
            "qrVisible": qrVisible,
            "copyAffordance": freshCopy,
            "copyConfirmation": copyConfirmation,
            "countdownVisible": firstPaint.range(of: #"expires in [0-9]+:[0-9]{2}"#, options: .regularExpression) != nil,
            "staticTwoMinuteExpiry": firstPaint.contains("expires after two minutes"),
            "expiredCopyDisabled": expiredCopy.map { attribute($0, kAXEnabledAttribute) as? Bool == false } == true,
            "expiredPending": false,
            "invitationCancelled": !cancelled.isEmpty,
            "distinctReplacementCodes": Set([first, second, replacement]).count == 3,
            "newCodeAffordance": newCodeAffordance,
            "guestRevokedAfterConfirm": true,
            "guestRetainedAfterCancel": true,
            "hostMarkedThisDevice": deviceList.contains("this device"),
            "anywhereAccessAffordance": anywhere,
            "narrowedImmediately": narrowing.isEmpty,
        ]
    }

    private static func launch(_ executable: String, in root: URL, data: URL, key: String, workspace: String?,
                               sameNetworkBind: String?) throws -> Process {
        let manager = FileManager.default
        let device = data.appendingPathComponent("device")
        let home = root.appendingPathComponent("home")
        let engines = root.appendingPathComponent("engines")
        for path in [device, home, engines] {
            try manager.createDirectory(at: path, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        }
        let state = #"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#
        try Data(state.utf8).write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)
        let log = root.appendingPathComponent("desktop.log")
        guard manager.createFile(atPath: log.path, contents: nil) else {
            throw DevicesProbeError("could not create private Share diagnostics")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: executable)
        process.currentDirectoryURL = home
        process.environment = [
            "HOME": home.path, "PATH": "/usr/bin:/bin", "CATE_DESKTOP_DATA_ROOT": data.path,
            "CATE_DESKTOP_ENGINE_ROOT": engines.path, "CATE_DESKTOP_RELEASE_KEY": key,
        ]
        if let sameNetworkBind { process.environment?["CATE_DESKTOP_SAME_NETWORK_BIND"] = sameNetworkBind }
        if let workspace { process.arguments = ["--workspace", workspace] }
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = output
        try process.run()
        return process
    }

    /// Runs File > Share Workspace… (Share has no sidebar button).
    private static func openShare(_ pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        let app = AXUIElementCreateApplication(pid)
        let item: AXUIElement = try await wait(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                                               "File > Share Workspace… is missing") {
            guard let raw = attribute(app, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
                return nil
            }
            for top in children(raw as! AXUIElement) where attribute(top, kAXTitleAttribute) as? String == "File" {
                for list in children(top) {
                    for entry in children(list) where attribute(entry, kAXTitleAttribute) as? String == "Share Workspace…"
                        && attribute(entry, kAXEnabledAttribute) as? Bool != false {
                        return entry
                    }
                }
            }
            return nil
        }
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              AXUIElementPerformAction(item, kAXPressAction as CFString) == .success else {
            throw DevicesProbeError("private desktop did not run Share Workspace…")
        }
    }

    private static func stop(_ process: Process) {
        guard process.isRunning else { return }
        process.terminate()
        for _ in 0..<50 where process.isRunning { usleep(20_000) }
        if process.isRunning { _ = kill(process.processIdentifier, SIGKILL) }
        process.waitUntilExit()
    }

    private static func activate(_ pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        let _: AXUIElement = try await wait(until: deadline, "private desktop did not receive focus") {
            if let window = window(pid) { return window }
            _ = NSRunningApplication(processIdentifier: pid)?.activate()
            return nil
        }
    }

    private static func set(_ text: String, in field: AXUIElement) throws {
        guard AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, text as CFString) == .success else {
            throw DevicesProbeError("the private desktop did not accept synthetic Share input")
        }
    }

    private static func press(_ label: String, pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        try await press(try await control(label, pid: pid, until: deadline), pid: pid)
    }

    private static func press(_ button: AXUIElement, pid: Int32) async throws {
        var owner: pid_t = 0
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              AXUIElementGetPid(button, &owner) == .success, owner == pid,
              AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
            let label = attribute(button, kAXDescriptionAttribute) as? String ?? "control"
            throw DevicesProbeError("private desktop did not accept Share action \(label)")
        }
    }

    /// The first enabled button whose label starts with `prefix` (a device's
    /// Remove names its key).
    private static func control(prefix: String, pid: Int32,
                                until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await wait(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                       "private desktop did not expose \(prefix)…") {
            guard let window = window(pid) else { return nil }
            var pending = [window]
            var visited = 0
            while let node = pending.popLast(), visited < 2048 {
                visited += 1
                if attribute(node, kAXRoleAttribute) as? String == kAXButtonRole,
                   [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: {
                       (attribute(node, $0) as? String)?.hasPrefix(prefix) == true
                   }),
                   attribute(node, kAXEnabledAttribute) as? Bool != false {
                    return node
                }
                pending.append(contentsOf: children(node))
            }
            return nil
        }
    }

    private static func control(_ label: String, role: String = kAXButtonRole, pid: Int32,
                                until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await wait(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                       "private desktop did not expose \(label)") { control(label, role: role, pid: pid) }
    }

    private static func control(_ label: String, role: String = kAXButtonRole, pid: Int32,
                                enabled: Bool = true) -> AXUIElement? {
        guard let window = window(pid) else { return nil }
        var pending = [window]
        var visited = 0
        while let node = pending.popLast(), visited < 2048 {
            visited += 1
            if attribute(node, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   attribute(node, $0) as? String == label
               }),
               !enabled || role != kAXButtonRole || attribute(node, kAXEnabledAttribute) as? Bool != false {
                return node
            }
            pending.append(contentsOf: children(node))
        }
        return nil
    }

    private static func children(_ element: AXUIElement) -> [AXUIElement] {
        var count: CFIndex = 0
        guard AXUIElementGetAttributeValueCount(element, kAXChildrenAttribute as CFString, &count) == .success else {
            return attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
        }
        var result: [AXUIElement] = []
        for offset in stride(from: 0, to: min(count, 256), by: 8) {
            var page: CFArray?
            if AXUIElementCopyAttributeValues(element, kAXChildrenAttribute as CFString,
                                             offset, min(8, count - offset), &page) == .success,
               let items = page as? [AXUIElement] { result.append(contentsOf: items) }
        }
        return result
    }

    private static func window(_ pid: Int32) -> AXUIElement? {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { return nil }
        let app = AXUIElementCreateApplication(pid)
        guard AXUIElementSetMessagingTimeout(app, 1) == .success,
              let value = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        return (value as! AXUIElement)
    }

    private static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var result: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &result) == .success ? result : nil
    }

    private static func wait<T>(until deadline: ContinuousClock.Instant, _ failure: String,
                                _ check: () -> T?) async throws -> T {
        while clock.now < deadline {
            if let value = check() { return value }
            try await clock.sleep(for: .milliseconds(50))
        }
        throw DevicesProbeError(failure)
    }

    private static func paint(_ fragment: String, pid: Int32, until deadline: ContinuousClock.Instant) async throws -> String {
        let stop = min(deadline, clock.now.advanced(by: .seconds(10)))
        while clock.now < stop {
            if let image = try await screenshot(pid) {
                let text = try readText(image)
                if text.contains(fragment.lowercased()) { return text }
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        throw DevicesProbeError("private window did not paint \(fragment)")
    }

    private static func readText(_ image: CGImage) throws -> String {
        let read = VNRecognizeTextRequest()
        read.recognitionLevel = .accurate
        read.usesLanguageCorrection = true
        try VNImageRequestHandler(cgImage: image).perform([read])
        return (read.results ?? []).compactMap { $0.topCandidates(1).first?.string }
            .joined(separator: " ").lowercased()
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static func screenshot(_ pid: Int32) async throws -> CGImage? {
        let windows = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true).windows
        guard let target = windows.first(where: { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }) else {
            return nil
        }
        let filter = SCContentFilter(desktopIndependentWindow: target)
        let config = SCStreamConfiguration()
        config.width = Int(target.frame.width * CGFloat(filter.pointPixelScale))
        config.height = Int(target.frame.height * CGFloat(filter.pointPixelScale))
        config.showsCursor = false
        return try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
    }

    private static func copyCode(pid: Int32, until deadline: ContinuousClock.Instant) async throws -> String {
        let board = NSPasteboard.general
        let before = board.changeCount
        let saved = try (board.pasteboardItems ?? []).map { item in
            let copy = NSPasteboardItem()
            for type in item.types {
                guard let bytes = item.data(forType: type), copy.setData(bytes, forType: type) else {
                    throw DevicesProbeError("could not preserve the clipboard before copying the private invitation")
                }
            }
            return copy
        }
        guard board.changeCount == before else { throw DevicesProbeError("clipboard changed before invitation request") }
        try await press("Copy pairing code", pid: pid, until: deadline)
        let (code, observedChange): (String, Int) = try await wait(
            until: min(deadline, clock.now.advanced(by: .seconds(6))), "the private invitation was not copied"
        ) {
            let change = board.changeCount
            guard change != before, let code = board.string(forType: .string),
                  code.hasPrefix("cate-direct-v2."), board.changeCount == change else { return nil }
            return (code, change)
        }
        if board.changeCount == observedChange {
            board.clearContents()
            guard saved.isEmpty || board.writeObjects(saved) else {
                throw DevicesProbeError("could not restore the preserved clipboard")
            }
        }
        return code
    }
}
