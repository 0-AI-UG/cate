import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

private struct NamingProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct PairedWorkspaceNamingProbe {
    static func main() async {
        do {
            let result = try await verify()
            let evidence = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
            print(String(decoding: evidence, as: UTF8.self))
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    private static func verify() async throws -> [String: Any] {
        let args = Array(CommandLine.arguments.dropFirst())
        guard args.count == 10,
              ["folder", "rename", "machine", "join-success", "join-pending", "join-cancel", "sidebar-connection",
               "sidebar-bulk-delete"].contains(args[0]) else {
            throw NamingProbeError("expected scenario, runtime name, scope label, app, data, engines, key, home, invitation, and log")
        }
        let session = CGSessionCopyCurrentDictionary() as? [String: Any]
        guard session?["CGSSessionScreenIsLocked"] as? Bool != true,
              AXIsProcessTrusted(), CGPreflightScreenCaptureAccess(), CGPreflightPostEventAccess() else {
            throw NamingProbeError("paired naming requires the unlocked console, Accessibility, capture and pointer access")
        }
        guard FileManager.default.createFile(atPath: args[9], contents: nil) else {
            throw NamingProbeError("could not write private desktop diagnostics")
        }
        let log = try FileHandle(forWritingTo: URL(fileURLWithPath: args[9]))
        defer { try? log.close() }
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: args[3])
        desktop.currentDirectoryURL = URL(fileURLWithPath: args[7], isDirectory: true)
        desktop.environment = [
            "HOME": args[7], "PATH": "/usr/bin:/bin", "CATE_DESKTOP_DATA_ROOT": args[4],
            "CATE_DESKTOP_ENGINE_ROOT": args[5], "CATE_DESKTOP_RELEASE_KEY": args[6],
        ]
        if ["sidebar-connection", "sidebar-bulk-delete"].contains(args[0]) {
            desktop.arguments = ["--workspace", args[1]]
        }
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
        guard AXUIElementSetMessagingTimeout(app, 1) == .success else {
            throw NamingProbeError("could not bound the private app's Accessibility calls")
        }
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(50))
        try await activate(app, pid: pid, until: deadline)
        if args[0] == "sidebar-connection" {
            return try await verifySidebarConnection(app, pid: pid, local: args[1], offline: args[2], until: deadline)
        }
        if args[0] == "sidebar-bulk-delete" {
            return try await verifySidebarBulkDelete(app, pid: pid, initial: args[1], remaining: args[2], until: deadline)
        }
        guard let picker = window(app, pid: pid) else {
            throw NamingProbeError("private Join started outside the initial picker window")
        }
        let joinWorkspace = try await control("Join Workspace…", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try press(joinWorkspace, pid: pid)
        let input = try await control("Pairing code", role: kAXTextFieldRole, app: app, pid: pid, until: deadline)
        if args[0] == "join-cancel" {
            let back = try await control("Cancel", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try press(back, pid: pid)
            for entry in ["Open Folder…", "Add an SSH machine…", "Join Workspace…"] {
                _ = try await control(entry, role: kAXButtonRole, app: app, pid: pid, until: deadline)
            }
            return [
                "pickerRestored": true,
                "samePickerWindow": window(app, pid: pid).map { CFEqual(picker, $0) } == true,
                "joinStillVisible": labelled("Pairing code", role: kAXTextFieldRole, app: app, pid: pid) != nil,
            ]
        }
        if args[0] == "join-pending" {
            let alternate = URL(fileURLWithPath: args[8]).deletingLastPathComponent().appendingPathComponent("stalled.txt")
            return try await verifyPendingJoin(app, pid: pid, input: input, stalled: alternate, until: deadline)
        }
        let code = try String(contentsOfFile: args[8], encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
        let prefilled = retains(code, in: input)
        if !prefilled { try setInput(input, text: code) }
        let join = try await control("Join workspace", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try press(join, pid: pid)
        _ = try await control("Open Workspace…", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let row = try await waitFor(until: deadline, "the admitted Direct workspace did not appear in the sidebar") {
            labelled(args[1], role: kAXButtonRole, app: app, pid: pid)
                ?? labelled(args[2], role: kAXButtonRole, app: app, pid: pid)
        }
        if args[0] == "join-success" {
            return [
                "initialFieldPrefilled": prefilled,
                "joined": true,
                "pickerClosed": labelled("Open Folder…", role: kAXButtonRole, app: app, pid: pid) == nil
                    && labelled("Pairing code", role: kAXTextFieldRole, app: app, pid: pid) == nil,
            ]
        }
        if args[0] == "machine" {
            guard let machine = ProcessInfo.processInfo.environment["CATE_PAIRED_NAMING_MACHINE"],
                  !machine.isEmpty else { throw NamingProbeError("the private runtime did not supply a machine name") }
            return try await verifyMachine(machine, app: app, pid: pid,
                                           workspaceLabels: [args[1], args[2]], until: deadline)
        }
        let visible = try await namedRows(pid: pid, expected: args[1], until: deadline)
        var result: [String: Any] = [
            "runtimeFolderVisible": visible.contains(args[1]),
            "scopeFallbackVisible": visible.contains { $0.lowercased().hasPrefix("direct workspace ") },
            "visibleNames": visible,
            "joined": true,
        ]
        if args[0] == "folder" { return result }

        try click(row, pid: pid, right: true)
        _ = try await control("Close Workspace", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        result["workspaceMenuOpened"] = true
        guard let menu = labelled("Workspace Menu", role: kAXMenuRole, app: app, pid: pid) else {
            throw NamingProbeError("the open context menu was not the selected workspace's menu")
        }
        let actions = children(menu).compactMap { element -> String? in
            guard attribute(element, kAXRoleAttribute) as? String == kAXMenuItemRole else { return nil }
            return (attribute(element, kAXTitleAttribute) ?? attribute(element, kAXDescriptionAttribute)) as? String
        }
        result["workspaceMenuActions"] = actions
        let rename = labelled("Rename Workspace", role: kAXMenuItemRole, app: app, pid: pid)
        result["renameAvailable"] = rename != nil
        result["customNameVisibleAfterReopen"] = false
        guard let rename else { return result }

        try click(rename, pid: pid)
        let field = try await control("Workspace name", role: kAXTextFieldRole, app: app, pid: pid, until: deadline)
        let custom = "My project"
        guard AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, custom as CFString) == .success else {
            throw NamingProbeError("the selected paired workspace name did not accept editing")
        }
        try key(36, app: app, pid: pid)
        _ = try await namedRows(pid: pid, expected: custom, until: deadline, requireExpected: true)
        // Closing the only workspace shows Welcome, whose picker lists it.
        try click(try await control(custom, role: kAXButtonRole, app: app, pid: pid, until: deadline), pid: pid, right: true)
        try click(try await control("Close Workspace", role: kAXMenuItemRole, app: app, pid: pid, until: deadline), pid: pid)
        let saved = try await waitFor(until: deadline, "the guest's saved workspace did not reappear") {
            labelled(custom, role: kAXButtonRole, app: app, pid: pid)
                ?? labelled(args[2], role: kAXButtonRole, app: app, pid: pid)
        }
        try press(saved, pid: pid)
        _ = try await control("Open Workspace…", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        result["customNameVisibleAfterReopen"] = try await namedRows(
            pid: pid, expected: custom, until: deadline, requireExpected: true
        ).contains(custom)
        return result
    }

    private static func verifyMachine(_ machine: String, app: AXUIElement, pid: Int32,
                                      workspaceLabels: [String], until deadline: ContinuousClock.Instant) async throws
        -> [String: Bool] {
        let name = machine.lowercased()
        // The narrow sidebar pill can truncate a long host name. The picker
        // has room for the whole name.
        let sidebarName = String(name.prefix(8))
        func workspaceRow() async throws -> AXUIElement {
            try await waitFor(until: deadline, "the paired workspace row did not appear") {
                workspaceLabels.lazy.compactMap { labelled($0, role: kAXButtonRole, app: app, pid: pid) }.first
            }
        }
        _ = try await waitForPaint(pid: pid, until: deadline, matching: { $0.contains(sidebarName) })
        try click(try await workspaceRow(), pid: pid, right: true)
        try click(try await control("Close Workspace", role: kAXMenuItemRole, app: app, pid: pid, until: deadline), pid: pid)
        _ = try await waitForPaint(pid: pid, until: deadline, matching: { $0.contains(name) })
        try press(try await workspaceRow(), pid: pid)
        _ = try await control("Open Workspace…", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        _ = try await waitForPaint(pid: pid, until: deadline, matching: { $0.contains(sidebarName) })
        return ["sidebarComputerVisible": true, "pickerComputerVisible": true, "reopenedComputerVisible": true]
    }

    private static func verifyPendingJoin(
        _ app: AXUIElement, pid: Int32, input: AXUIElement, stalled: URL, until deadline: ContinuousClock.Instant
    ) async throws -> [String: Bool] {
        let clock = ContinuousClock()
        let malformed = "not-a-cate-invitation"
        try setInput(input, text: malformed)
        try press(try await control("Join workspace", role: kAXButtonRole, app: app, pid: pid, until: deadline), pid: pid)
        _ = try await waitForPaint(pid: pid, until: deadline, matching: { $0.contains("invalid direct pairing invitation") })
        let afterMalformed = try await control("Pairing code", role: kAXTextFieldRole, app: app, pid: pid, until: deadline)
        let malformedRetained = retains(malformed, in: afterMalformed)
        let code = try String(contentsOf: stalled, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
        try setInput(afterMalformed, text: code)
        try press(try await control("Join workspace", role: kAXButtonRole, app: app, pid: pid, until: deadline), pid: pid)

        let pendingDeadline = min(deadline, clock.now.advanced(by: .seconds(5)))
        let _: Bool = try await waitFor(until: pendingDeadline, "the authenticating Join did not enter pending state") {
            let field = labelled("Pairing code", role: kAXTextFieldRole, app: app, pid: pid)
            return field == nil || field.map { attribute($0, kAXEnabledAttribute) as? Bool == false } == true
                ? true : nil
        }
        let pending = labelled("Pairing code", role: kAXTextFieldRole, app: app, pid: pid)
        let disabled = pending.map { attribute($0, kAXEnabledAttribute) as? Bool == false } == true
        let progress = try await waitForPaint(pid: pid, until: pendingDeadline, matching: {
            $0.contains("connecting to the workspace") || $0.contains("joining")
        })

        let retry = try await control("Pairing code", role: kAXTextFieldRole, app: app, pid: pid, until: deadline)
        let failure = try await waitForPaint(pid: pid, until: deadline, matching: {
            $0.contains("workspace connection failed (timeout)") && $0.contains("direct handshake deadline")
        })
        let retained = retains(code, in: retry)
        if !retained {
            try press(try await control("Join workspace", role: kAXButtonRole, app: app, pid: pid, until: deadline), pid: pid)
            _ = try await waitForPaint(pid: pid, until: deadline, matching: { $0.contains("enter an invitation code") })
        }
        return [
            "malformedErrorVisible": true,
            "malformedCodeRetained": malformedRetained,
            "openingProgressVisible": !progress.isEmpty,
            "sameRowWhilePending": pending != nil,
            "pendingFieldDisabled": disabled,
            "failureErrorVisible": !failure.isEmpty,
            "retainedCodeAfterFailure": retained,
        ]
    }

    private static func setInput(_ field: AXUIElement, text: String) throws {
        guard AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, text as CFString) == .success else {
            throw NamingProbeError("the private guest rejected its fixture code entry")
        }
    }

    private static func verifySidebarConnection(_ app: AXUIElement, pid: Int32, local: String,
                                                offline: String, until deadline: ContinuousClock.Instant) async throws -> [String: Any] {
        let initial: String = try await waitFor(until: deadline, "the private local workspace did not open") {
            ["Trust and open", "Usage"].first { labelled($0, role: kAXButtonRole, app: app, pid: pid) != nil }
        }
        if initial == "Trust and open" {
            try press(try await control(initial, role: kAXButtonRole, app: app, pid: pid, until: deadline), pid: pid)
        }
        _ = try await control(local, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        // The expanded workspace lists its panels, the root Canvas first.
        let ready = (try? await control("Reveal Canvas", role: kAXButtonRole, app: app, pid: pid,
                                        until: deadline)) != nil
        if let collapse = labelled("Collapse workspace", role: kAXButtonRole, app: app, pid: pid) {
            try press(collapse, pid: pid)
        }
        let expand = labelled("Expand workspace", role: kAXButtonRole, app: app, pid: pid)
        var expandRevealsCanvas = false
        if let expand {
            try press(expand, pid: pid)
            _ = try await control("Reveal Canvas", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            expandRevealsCanvas = true
        }

        let row = try await control(offline, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let offlineLabel = "Not reachable: Its machine may be off or offline."
        let status = labelled(offlineLabel, role: kAXButtonRole, app: app, pid: pid)
        let offlineHelp = status.map { attribute($0, kAXHelpAttribute) as? String == offlineLabel } == true
        if let status {
            try press(status, pid: pid)
        } else {
            try click(row, pid: pid, right: true)
            let select = try await control("Select Workspace", role: kAXMenuItemRole,
                                           app: app, pid: pid, until: deadline)
            do {
                try press(select, pid: pid)
            } catch {
                try click(select, pid: pid)
            }
        }
        let connecting = try await waitForPaint(pid: pid, until: deadline, matching: {
            $0.contains("connecting to the workspace")
        })
        let connectingDot = labelled("Connecting", role: kAXButtonRole, app: app, pid: pid) != nil
        let openingSidebar = labelled(offline, role: kAXButtonRole, app: app, pid: pid) != nil
        let retry = try await control("Try again", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let waiting = try await waitForPaint(pid: pid, until: deadline, matching: {
            $0.contains("workspace runtime did not respond in time") || $0.contains("could not reach the workspace runtime")
        })
        try press(retry, pid: pid)
        let retrying = try await waitForPaint(pid: pid, until: deadline, matching: {
            $0.contains("connecting to the workspace")
        })
        return [
            "connectedTreeVisible": ready,
            "expandRevealsCanvas": expandRevealsCanvas,
            "offlineRowOpensTarget": !waiting.isEmpty,
            "offlineStatusDot": status != nil,
            "selectedViaWorkspaceMenu": status == nil,
            "offlineStatusHelp": offlineHelp,
            "connectingScreenVisible": !connecting.isEmpty,
            "connectingStatusDot": connectingDot,
            "openingSidebarVisible": openingSidebar,
            "retryReopensConnection": !retrying.isEmpty,
        ]
    }

    private static func verifySidebarBulkDelete(_ app: AXUIElement, pid: Int32, initial: String,
                                                remaining: String, until deadline: ContinuousClock.Instant) async throws -> [String: Bool] {
        let clock = ContinuousClock()
        let neighbour = URL(fileURLWithPath: initial).deletingLastPathComponent()
            .appendingPathComponent("Sidebar Adjacent Workspace").path
        let first = try await control(initial, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let other = try await control(neighbour, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        _ = try await control(remaining, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        guard attribute(first, kAXSelectedAttribute) as? Bool == true else {
            throw NamingProbeError("the first fixture workspace was not selected before bulk close")
        }
        try click(first, pid: pid, flags: .maskCommand)
        try await clock.sleep(for: .milliseconds(80))
        try click(other, pid: pid, flags: .maskCommand)
        try await clock.sleep(for: .milliseconds(80))
        try click(other, pid: pid, right: true)
        _ = try await control("Close 2 Workspaces", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        try key(53, app: app, pid: pid)
        let _: Bool = try await waitFor(until: deadline, "Escape did not dismiss the selection menu") {
            labelled("Close 2 Workspaces", role: kAXMenuItemRole, app: app, pid: pid) == nil ? true : nil
        }
        try key(117, app: app, pid: pid) // Forward Delete, the legacy Delete key.
        let closureDeadline = min(deadline, clock.now.advanced(by: .seconds(12)))
        let _: Bool = try await waitFor(until: closureDeadline, "Delete did not close the selected rows and show the next workspace") {
            guard labelled(initial, role: kAXButtonRole, app: app, pid: pid) == nil,
                  labelled(neighbour, role: kAXButtonRole, app: app, pid: pid) == nil,
                  let next = labelled(remaining, role: kAXButtonRole, app: app, pid: pid),
                  attribute(next, kAXSelectedAttribute) as? Bool == true else { return nil }
            return true
        }
        return ["closedSelectedRows": true, "selectedNextWorkspace": true]
    }

    private static func retains(_ code: String, in field: AXUIElement) -> Bool {
        guard let value = attribute(field, kAXValueAttribute) as? String else { return false }
        return value == code || (value.count == code.count && value.allSatisfy { "•●*".contains($0) })
    }

    private static func activate(_ app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        let _: AXUIElement = try await waitFor(until: deadline, "the signed guest did not create its own focused window") {
            if let window = window(app, pid: pid) { return window }
            _ = NSRunningApplication(processIdentifier: pid)?.activate()
            return nil
        }
    }

    private static func waitFor<T>(until deadline: ContinuousClock.Instant, _ failure: String,
                                   _ check: () -> T?) async throws -> T {
        let clock = ContinuousClock()
        while clock.now < deadline {
            if let value = check() { return value }
            try await clock.sleep(for: .milliseconds(50))
        }
        throw NamingProbeError(failure)
    }

    private static func control(_ label: String, role: String, app: AXUIElement, pid: Int32,
                                until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(until: deadline, "the signed guest did not expose \(label)") {
            guard let element = labelled(label, role: role, app: app, pid: pid),
                  role != kAXButtonRole || attribute(element, kAXEnabledAttribute) as? Bool != false else {
                return nil
            }
            return element
        }
    }

    private static func labelled(_ label: String, role: String, app: AXUIElement, pid: Int32) -> AXUIElement? {
        guard let window = window(app, pid: pid) else { return nil }
        var nodes = [window]
        var visited = 0
        while let node = nodes.popLast(), visited < 2048 {
            visited += 1
            if attribute(node, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   attribute(node, $0) as? String == label
               }) { return node }
            nodes.append(contentsOf: children(node))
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
            var items: CFArray?
            guard AXUIElementCopyAttributeValues(element, kAXChildrenAttribute as CFString,
                                                 offset, min(8, count - offset), &items) == .success,
                  let page = items as? [AXUIElement] else {
                return attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? result
            }
            result.append(contentsOf: page)
        }
        return result
    }

    private static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var result: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &result) == .success ? result : nil
    }

    private static func window(_ app: AXUIElement, pid: Int32) -> AXUIElement? {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let value = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        let window = value as! AXUIElement
        return owns(window, pid: pid) ? window : nil
    }

    private static func owns(_ element: AXUIElement, pid: Int32) -> Bool {
        var owner: pid_t = 0
        return AXUIElementGetPid(element, &owner) == .success && owner == pid
    }

    private static func press(_ element: AXUIElement, pid: Int32) throws {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              owns(element, pid: pid),
              AXUIElementPerformAction(element, kAXPressAction as CFString) == .success else {
            throw NamingProbeError("a private guest Accessibility press was not accepted")
        }
    }

    private static func click(_ element: AXUIElement, pid: Int32, right: Bool = false,
                              flags: CGEventFlags = []) throws {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid, owns(element, pid: pid),
              let location = attribute(element, kAXPositionAttribute), CFGetTypeID(location) == AXValueGetTypeID(),
              let bounds = attribute(element, kAXSizeAttribute), CFGetTypeID(bounds) == AXValueGetTypeID() else {
            throw NamingProbeError("the selected workspace control has no visible native location")
        }
        var point = CGPoint.zero
        var size = CGSize.zero
        guard AXValueGetValue(location as! AXValue, .cgPoint, &point),
              AXValueGetValue(bounds as! AXValue, .cgSize, &size), size.width > 0, size.height > 0 else {
            throw NamingProbeError("the selected workspace control has no visible native bounds")
        }
        point.x += size.width / 2
        point.y += size.height / 2
        var hit: AXUIElement?
        guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(),
                                               Float(point.x), Float(point.y), &hit) == .success,
              let hit, owns(hit, pid: pid) else {
            throw NamingProbeError("the private workspace control is blocked by a different native window")
        }
        let events: [CGEventType] = right ? [.rightMouseDown, .rightMouseUp] : [.leftMouseDown, .leftMouseUp]
        for type in events {
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                      mouseButton: right ? .right : .left) else {
                throw NamingProbeError("could not construct pointer input for the selected workspace")
            }
            event.flags = flags
            event.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
            event.post(tap: .cghidEventTap)
        }
    }

    private static func key(_ code: CGKeyCode, app: AXUIElement, pid: Int32) throws {
        for down in [true, false] {
            guard window(app, pid: pid) != nil,
                  let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw NamingProbeError("the paired workspace lost keyboard focus")
            }
            event.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
            event.post(tap: .cghidEventTap)
        }
    }

    private static func namedRows(pid: Int32, expected: String,
                                  until deadline: ContinuousClock.Instant, requireExpected: Bool = false) async throws -> [String] {
        let clock = ContinuousClock()
        var fallbackObservedAt: ContinuousClock.Instant?
        while clock.now < deadline {
            let lines = try await paintedLines(pid: pid)
            let expectedVisible = lines.contains { $0.caseInsensitiveCompare(expected) == .orderedSame }
            let paintedFallback = lines.first { $0.lowercased().hasPrefix("direct workspace ") }
            if expectedVisible {
                return [expected] + [paintedFallback].compactMap { $0 }
            }
            if !requireExpected, let paintedFallback {
                if fallbackObservedAt == nil { fallbackObservedAt = clock.now }
                if let first = fallbackObservedAt, first.advanced(by: .seconds(2)) <= clock.now {
                    return [paintedFallback]
                }
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        throw NamingProbeError("the signed guest did not paint the workspace name in its owned window")
    }

    private static func waitForPaint(pid: Int32, until deadline: ContinuousClock.Instant,
                                     matching: (String) -> Bool) async throws -> String {
        let clock = ContinuousClock()
        var known = ""
        while clock.now < deadline {
            let lines = try await paintedLines(pid: pid)
            let text = lines.joined(separator: " ").lowercased()
            if matching(text) { return text }
            known = lines.filter { $0.count < 90 && !$0.lowercased().contains("cate-direct") }
                .joined(separator: " ").lowercased()
            try await clock.sleep(for: .milliseconds(100))
        }
        throw NamingProbeError("private Join did not paint the expected state: \(known)")
    }

    private static func paintedLines(pid: Int32) async throws -> [String] {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let target = content.windows.first(where: { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }) else {
            return []
        }
        let filter = SCContentFilter(desktopIndependentWindow: target)
        let config = SCStreamConfiguration()
        config.width = Int(target.frame.width * CGFloat(filter.pointPixelScale))
        config.height = Int(target.frame.height * CGFloat(filter.pointPixelScale))
        config.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        try VNImageRequestHandler(cgImage: image).perform([request])
        return (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
    }
}
