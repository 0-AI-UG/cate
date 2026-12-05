import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

private struct AvailabilityProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct AvailabilitySettingsProbe {
    private static let clock = ContinuousClock()

    static func main() async {
        do {
            let evidence = try JSONSerialization.data(withJSONObject: try await verify(), options: [.sortedKeys])
            print(String(decoding: evidence, as: UTF8.self))
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    private static func verify() async throws -> [String: Bool] {
        let args = Array(CommandLine.arguments.dropFirst())
        guard args.count == 4, AXIsProcessTrusted(), CGPreflightScreenCaptureAccess() else {
            throw AvailabilityProbeError("expected private executable, root, key, workspace and an accessible console")
        }
        let root = URL(fileURLWithPath: args[1], isDirectory: true)
        let data = root.appendingPathComponent("d")
        let device = data.appendingPathComponent("device")
        let home = root.appendingPathComponent("home")
        let engines = root.appendingPathComponent("engines")
        let manager = FileManager.default
        for path in [device, home, engines] {
            try manager.createDirectory(at: path, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        }
        let state = #"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#
        try Data(state.utf8).write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)
        let log = root.appendingPathComponent("desktop.log")
        guard manager.createFile(atPath: log.path, contents: nil) else {
            throw AvailabilityProbeError("could not create private Availability diagnostics")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: args[0])
        desktop.currentDirectoryURL = home
        desktop.environment = [
            "HOME": home.path, "PATH": "/usr/bin:/bin", "CATE_DESKTOP_DATA_ROOT": data.path,
            "CATE_DESKTOP_ENGINE_ROOT": engines.path, "CATE_DESKTOP_RELEASE_KEY": args[2],
        ]
        desktop.arguments = ["--workspace", args[3]]
        desktop.standardInput = FileHandle.nullDevice
        desktop.standardOutput = output
        desktop.standardError = output
        try desktop.run()
        defer { stop(desktop) }

        let pid = desktop.processIdentifier
        let deadline = clock.now.advanced(by: .seconds(32))
        try await activate(pid, until: deadline)
        let initial: String = try await wait(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                             "the private workspace did not mount") {
            ["Keep Restricted", "Open Workspace…"].first { control($0, pid: pid) != nil }
        }
        if initial == "Keep Restricted" { try await press(initial, pid: pid, until: deadline) }
        try await openShare(pid, until: deadline)
        _ = try await control("Hide Share", pid: pid, until: deadline)
        do {
            _ = try await control("Revoke", pid: pid, until: deadline)
        } catch {
            let view = try await screenshot(pid).map { try readText($0) } ?? "no private window"
            throw AvailabilityProbeError("\(error): \(view)")
        }
        try await press("Hide Share", pid: pid, until: deadline)

        try await openAvailability(pid, until: deadline)
        let loading = "Waiting for workspace lifetime settings…"
        _ = try await control(loading, role: kAXStaticTextRole, pid: pid, until: deadline)
        let error = try await paint("Could not read workspace lifetime settings", pid: pid, until: deadline)
        let waitingAfterError = error.contains("waiting for workspace lifetime settings")
        let retry = control("Retry", pid: pid, enabled: false) != nil
        try Data().write(to: root.appendingPathComponent("release-lifetime-observation"), options: .atomic)
        if retry { try await press("Retry", pid: pid, until: deadline) }
        _ = try await control("Workspace can stop when idle.", role: kAXStaticTextRole, pid: pid, until: deadline)
        let initialPolicy = try await paint("Workspace can stop when idle", pid: pid, until: deadline)
        _ = try await control("30 Minutes", pid: pid, until: deadline)
        try await press("Disable Command Retention", pid: pid, until: deadline)
        _ = try await control("Saving workspace lifetime setting…", role: kAXStaticTextRole, pid: pid, until: deadline)
        let saving = control("Keep Workspace Available", pid: pid, enabled: false)
        let disabled = saving.map { attribute($0, kAXEnabledAttribute) as? Bool == false } == true
        _ = try await control("Enable Command Retention", pid: pid, until: deadline)
        _ = try await control("Disable Attentive Keep-Awake", pid: pid, until: deadline)
        try await press("Keep Workspace Available", pid: pid, until: deadline)
        _ = try await control("Workspace stays available between sessions.", role: kAXStaticTextRole, pid: pid, until: deadline)
        try await press("Allow Workspace to Stop When Idle", pid: pid, until: deadline)
        _ = try await control("Workspace can stop when idle.", role: kAXStaticTextRole, pid: pid, until: deadline)
        try await press("Hide Power", pid: pid, until: deadline)

        try Data().write(to: root.appendingPathComponent("empty-device-roster"), options: .atomic)
        try await openShare(pid, until: deadline)
        _ = try await paint("No devices have Direct access", pid: pid, until: deadline)
        try await press("Hide Share", pid: pid, until: deadline)
        try await openAvailability(pid, until: deadline)
        _ = try await control("Disable Command Retention", pid: pid, until: deadline)
        _ = try await control("Enable Attentive Keep-Awake", pid: pid, until: deadline)
        _ = try await control("Keep-awake is unavailable on this machine.", role: kAXStaticTextRole,
                              pid: pid, until: deadline)
        let current = try await paint("Workspace can stop when idle", pid: pid, until: deadline)
        let laptopPresets = ["finish running work", "keep available", "stop with cate"]
            .compactMap { initialPolicy.range(of: $0)?.lowerBound }
        return [
            "laptopModePresent": initialPolicy.contains("running on") && initialPolicy.contains("stays awake"),
            "laptopPresetsPresent": laptopPresets.count == 3 && laptopPresets == laptopPresets.sorted(),
            "serverModePresent": current.contains("running on") && current.contains("(server)"),
            "recommendedPresetPresent": current.contains("keep available (recommended)"),
            "pairedDeviceWarning": initialPolicy.contains("cannot connect once the workspace stops"),
            "stayAvailableAffordance": initialPolicy.contains("stay available"),
            "customTriggersPresent": current.contains("set by hand") && current.contains("settings.json"),
            "inlineShareAffordance": current.contains("share workspace") ||
                control("Share workspace…", pid: pid, enabled: false) != nil,
            "runtimeVersionVisible": initialPolicy.contains("cate 9.9.9"),
            "runtimeErrorDetailVisible": error.contains("runtime unreachable"),
            "loadingRemovedOnError": !waitingAfterError,
            "explicitRetryAffordance": retry,
            "automaticErrorVisible": true,
            "loadingVisible": true,
            "recoveredAutomatically": !retry,
            "commandRetentionChanged": true,
            "alwaysAvailableChanged": true,
            "manualKeepAwakeUnavailable": true,
            "manualKeepAwakeInitiallySupported": true,
            "customCommandOnlyPolicyObserved": true,
            "savingDisablesControls": disabled,
            "pairedDeviceInShare": true,
            "emptyDevicesInShare": true,
        ]
    }

    private static func openAvailability(_ pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        for label in ["Settings", "Runtime settings", "Power"] {
            try await press(label, pid: pid, until: deadline)
        }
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
            throw AvailabilityProbeError("private desktop did not run Share Workspace…")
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

    private static func press(_ label: String, pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        let button = try await control(label, pid: pid, until: deadline)
        var owner: pid_t = 0
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              AXUIElementGetPid(button, &owner) == .success, owner == pid,
              AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
            throw AvailabilityProbeError("private desktop did not accept Availability action \(label)")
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
        throw AvailabilityProbeError(failure)
    }

    private static func paint(_ fragment: String, pid: Int32, until deadline: ContinuousClock.Instant) async throws -> String {
        let stop = min(deadline, clock.now.advanced(by: .seconds(10)))
        var known = ""
        while clock.now < stop {
            if let image = try await screenshot(pid) {
                let text = try readText(image)
                if text.contains(fragment.lowercased()) { return text }
                known = text
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        throw AvailabilityProbeError("private window did not paint \(fragment): \(known)")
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

}
