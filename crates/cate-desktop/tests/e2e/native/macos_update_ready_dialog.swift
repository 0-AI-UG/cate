import AppKit
import ApplicationServices
import Darwin
import Foundation

private struct UpdateDialogProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct UpdateReadyDialogProbe {
    @MainActor
    static func main() async {
        do {
            let result = try await verify()
            let bytes = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
            print(String(decoding: bytes, as: UTF8.self))
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func verify() async throws -> [String: Bool] {
        let args = Array(CommandLine.arguments.dropFirst())
        guard args.count == 8, ["escape", "cancel"].contains(args[0]) else {
            throw UpdateDialogProbeError("expected scenario, executable, workspace, data, engines, key, home, and log")
        }
        let session = CGSessionCopyCurrentDictionary() as? [String: Any]
        guard session?["CGSSessionScreenIsLocked"] as? Bool != true,
              AXIsProcessTrusted(), CGPreflightPostEventAccess() else {
            throw UpdateDialogProbeError("update-dialog test requires an unlocked console, Accessibility and keyboard access")
        }
        guard FileManager.default.createFile(atPath: args[7], contents: nil) else {
            throw UpdateDialogProbeError("could not create fixture desktop log")
        }
        let log = try FileHandle(forWritingTo: URL(fileURLWithPath: args[7]))
        defer { try? log.close() }
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: args[1])
        desktop.arguments = ["--workspace", args[2]]
        desktop.currentDirectoryURL = URL(fileURLWithPath: args[6], isDirectory: true)
        desktop.environment = [
            "HOME": args[6], "PATH": "/usr/bin:/bin",
            "CATE_DESKTOP_DATA_ROOT": args[3],
            "CATE_DESKTOP_ENGINE_ROOT": args[4],
            "CATE_DESKTOP_RELEASE_KEY": args[5],
        ]
        desktop.standardInput = FileHandle.nullDevice
        desktop.standardOutput = log
        desktop.standardError = log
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
        try boundMessaging(app)
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(35))
        let initial = try await desktopControl(
            "Later", role: kAXButtonRole, app: app, pid: pid,
            until: deadline, activate: true, maximumWait: .seconds(23))
        guard try updateButton("Restart now", in: app, pid: pid) != nil else {
            throw UpdateDialogProbeError("the private native update dialog did not expose Restart now")
        }
        if args[0] == "escape" {
            let focused = attribute(app, kAXFocusedUIElementAttribute)
            let focusLater = focused.map { CFEqual($0, initial.element) } == true
                || attribute(initial.element, kAXFocusedAttribute) as? Bool == true
            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
            try await clock.sleep(for: .milliseconds(500))
            let escaped = try updateButton("Later", in: app, pid: pid) == nil
            if !escaped {
                try press(initial.element, until: deadline, name: "Later")
                let _: Bool = try await waitFor(
                    until: deadline, failure: "explicit Later did not dismiss the real dialog"
                ) { try updateButton("Later", in: app, pid: pid) == nil ? true : nil }
            }
            return ["initialFocusLater": focusLater, "escaped": escaped, "laterDismisses": true,
                    "processLive": desktop.isRunning]
        }

        try await pressShortcut(
            12, app: app, pid: pid, until: deadline)
        let quitCancel: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the ordinary private Cate quit confirmation never appeared"
        ) { try cancelButton(app, pid: pid) }
        try press(quitCancel, until: deadline, name: "Cancel ordinary quit")
        let restart = try await desktopControl(
            "Restart now", role: kAXButtonRole, app: app, pid: pid,
            until: deadline, activate: true)
        try click(restart.element, pid: pid)

        let waitUntil = min(deadline, clock.now.advanced(by: .seconds(6)))
        while clock.now < waitUntil && desktop.isRunning {
            if try cancelButton(app, pid: pid) != nil {
                let later = try updateButton("Later", in: app, pid: pid)
                let busy = try updateButton("Restarting", in: app, pid: pid)
                let disabled = later.map { attribute($0, kAXEnabledAttribute) as? Bool == false } == true
                    && busy.map { attribute($0, kAXEnabledAttribute) as? Bool == false } == true
                try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
                try await clock.sleep(for: .milliseconds(250))
                let protected = try cancelButton(app, pid: pid) != nil && disabled
                if let stillPending = try cancelButton(app, pid: pid) {
                    try press(stillPending, until: deadline, name: "Cancel restart")
                }
                let restoredRestart = try await desktopControl(
                    "Restart now", role: kAXButtonRole, app: app, pid: pid, until: deadline)
                let restoredLater = try await desktopControl(
                    "Later", role: kAXButtonRole, app: app, pid: pid, until: deadline)
                return ["normalQuitCancel": true, "restartConfirmation": true,
                        "escapeProtected": protected,
                        "restoredAfterCancel": CFEqual(restoredRestart.window, restoredLater.window)]
            }
            try await clock.sleep(for: .milliseconds(50))
        }
        return ["normalQuitCancel": true, "restartConfirmation": false, "escapeProtected": false,
                "restoredAfterCancel": false, "processLive": desktop.isRunning,
                "readyDialogStillVisible": try updateButton("Later", in: app, pid: pid) != nil]
    }

    private static func updateButton(_ label: String, in app: AXUIElement, pid: Int32) throws -> AXUIElement? {
        let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
        for window in windows where owns(window, pid: pid) {
            if let button = try unique(in: window, pid: pid, role: kAXButtonRole, label: label) {
                return button
            }
        }
        return nil
    }

    private static func cancelButton(_ app: AXUIElement, pid: Int32) throws -> AXUIElement? {
        let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
        for window in windows where owns(window, pid: pid) {
            if let cancel = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Cancel"),
               try unique(in: window, pid: pid, role: kAXButtonRole, label: "Quit") != nil {
                return cancel
            }
        }
        return nil
    }

    private static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var result: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &result) == .success ? result : nil
    }

    private static func owns(_ element: AXUIElement, pid: Int32) -> Bool {
        var owner: pid_t = 0
        return AXUIElementGetPid(element, &owner) == .success && owner == pid
    }

    private static func boundMessaging(_ element: AXUIElement) throws {
        guard AXUIElementSetMessagingTimeout(element, 1) == .success else {
            throw UpdateDialogProbeError("could not bound the fixture Accessibility calls")
        }
    }

    private static func children(_ element: AXUIElement) -> [AXUIElement] {
        var count: CFIndex = 0
        guard AXUIElementGetAttributeValueCount(element, kAXChildrenAttribute as CFString, &count) == .success else {
            return attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
        }
        var children: [AXUIElement] = []
        for offset in stride(from: 0, to: min(count, 256), by: 8) {
            var values: CFArray?
            guard AXUIElementCopyAttributeValues(element, kAXChildrenAttribute as CFString,
                                                 offset, min(8, count - offset), &values) == .success,
                  let page = values as? [AXUIElement] else {
                return attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? children
            }
            children.append(contentsOf: page)
        }
        return children
    }

    private static func unique(in window: AXUIElement, pid: Int32, role: String,
                               label: String) throws -> AXUIElement? {
        var pending = [window]
        var visited = 0
        var match: AXUIElement?
        while let element = pending.popLast(), visited < 1024 {
            visited += 1
            guard owns(element, pid: pid) else { continue }
            if attribute(element, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   attribute(element, $0) as? String == label
               }) {
                guard match == nil else {
                    throw UpdateDialogProbeError("more than one candidate for \(label) in the private window")
                }
                match = element
            }
            pending.append(contentsOf: children(element))
        }
        return match
    }

    private static func focusedWindow(_ app: AXUIElement, pid: Int32) -> AXUIElement? {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let value = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        let window = value as! AXUIElement
        return owns(window, pid: pid) ? window : nil
    }

    private static func waitFor<T>(until deadline: ContinuousClock.Instant, failure: String,
                                   _ check: () throws -> T?) async throws -> T {
        let clock = ContinuousClock()
        while clock.now < deadline {
            if let value = try check() { return value }
            try await clock.sleep(for: .milliseconds(50))
        }
        throw UpdateDialogProbeError(failure)
    }

    private static func desktopControl(_ label: String, role: String, app: AXUIElement, pid: Int32,
                                       until deadline: ContinuousClock.Instant, activate: Bool = false,
                                       maximumWait: Duration = .seconds(6)) async throws
        -> (window: AXUIElement, element: AXUIElement) {
        let clock = ContinuousClock()
        return try await waitFor(until: min(deadline, clock.now.advanced(by: maximumWait)),
                                 failure: "no focused private Cate window exposed \(label)") {
            guard let window = focusedWindow(app, pid: pid) else {
                if activate { _ = NSRunningApplication(processIdentifier: pid)?.activate() }
                return nil
            }
            guard let target = try unique(in: window, pid: pid, role: role, label: label),
                  attribute(target, kAXEnabledAttribute) as? Bool == true else { return nil }
            return (window, target)
        }
    }

    private static func press(_ button: AXUIElement, until deadline: ContinuousClock.Instant,
                              name: String) throws {
        guard let pid = NSWorkspace.shared.frontmostApplication?.processIdentifier,
              owns(button, pid: pid),
              ContinuousClock().now < deadline,
              AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
            throw UpdateDialogProbeError("could not press \(name) in the private Cate window")
        }
    }

    private static func click(_ button: AXUIElement, pid: Int32) throws {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              owns(button, pid: pid),
              let position = attribute(button, kAXPositionAttribute),
              CFGetTypeID(position) == AXValueGetTypeID(),
              let bounds = attribute(button, kAXSizeAttribute),
              CFGetTypeID(bounds) == AXValueGetTypeID() else {
            throw UpdateDialogProbeError("the private Restart now button has no owned native position")
        }
        var point = CGPoint.zero
        var size = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
              AXValueGetValue(bounds as! AXValue, .cgSize, &size), size.width > 0, size.height > 0 else {
            throw UpdateDialogProbeError("the private Restart now button is outside the visible window")
        }
        point.x += size.width / 2
        point.y += size.height / 2
        var hit: AXUIElement?
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(),
                                               Float(point.x), Float(point.y), &hit) == .success,
              let hit, owns(hit, pid: pid) else {
            throw UpdateDialogProbeError("Restart now is covered by a different native window")
        }
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: point, mouseButton: .left) else {
                throw UpdateDialogProbeError("could not create native restart pointer input")
            }
            event.post(tap: .cghidEventTap)
        }
    }

    private static func pressShortcut(_ code: CGKeyCode, flags: CGEventFlags = .maskCommand,
                                      app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant) async throws {
        let _: AXUIElement = try await waitFor(until: deadline, failure: "the private Cate window lost keyboard focus") {
            focusedWindow(app, pid: pid)
        }
        for down in [true, false] {
            guard focusedWindow(app, pid: pid) != nil,
                  let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw UpdateDialogProbeError("cannot post a key to the focused private app")
            }
            event.flags = flags
            event.post(tap: .cghidEventTap)
        }
    }
}
