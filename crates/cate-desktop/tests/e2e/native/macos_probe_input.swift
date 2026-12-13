import AppKit
import ApplicationServices
import Carbon
import CoreGraphics
import Foundation
import Vision

@available(macOS 14.0, *)
@MainActor enum MacOSProbeInput {
    struct Result: Encodable {
        let pid: Int32
        let action: String
        let observedCount: Int
        let accessibleCounter: Bool
    }

    struct DesktopResult: Encodable {
        let pid: Int32
        let action: String
        let cancelAction: String
        let dialogObserved: Bool
        let returnedToWorkspaceWindow: Bool
    }

    static func verify(pid: Int32, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(8))
        let app = AXUIElementCreateApplication(pid)
        var didActivate = false
        var sawFocusedWindow = false
        var sawButton = false
        while clock.now < deadline {
            if !didActivate, let process = NSRunningApplication(processIdentifier: pid) {
                try DisplayState().requireInputSession()
                didActivate = process.activate()
            }
            if let window = focusedWindow(app, pid: pid) {
                sawFocusedWindow = true
                let accessibleCounter = try hasCounter(in: window, pid: pid, count: 0)
                let foundButton = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Increment probe")
                sawButton = sawButton || foundButton != nil
                guard let button = foundButton else {
                    try await clock.sleep(for: .milliseconds(100))
                    continue
                }
                let before = report.appendingPathComponent("before.png")
                try await MacOSWindowProbe.capture(pid: pid, to: before, emitSummary: false, until: deadline)
                trace("captured before input")
                guard try await hasRenderedCounter(in: before, count: 0) else {
                    throw ProbeError("the captured fixture did not render its zero counter before input")
                }
                trace("verified rendered zero counter")
                try DisplayState().requireInputSession()
                guard let current = focusedWindow(app, pid: pid), CFEqual(current, window),
                      let target = try unique(in: current, pid: pid, role: kAXButtonRole, label: "Increment probe"),
                      CFEqual(target, button),
                      try (!accessibleCounter || hasCounter(in: current, pid: pid, count: 0)) else {
                    throw ProbeError("the focused fixture window or counter changed before input")
                }
                let timeoutStatus = AXUIElementSetMessagingTimeout(target, 1)
                guard timeoutStatus == .success else {
                    throw ProbeError("could not bound the Accessibility press (AXError \(timeoutStatus.rawValue))")
                }
                let started = clock.now
                guard started.advanced(by: .seconds(1)) < deadline else {
                    throw ProbeError("the input deadline leaves no time for an Accessibility press")
                }
                trace("pressing the focused Accessibility button")
                let status = AXUIElementPerformAction(target, kAXPressAction as CFString)
                trace("Accessibility press returned AXError \(status.rawValue) after \(started.duration(to: clock.now))")
                guard status == .success else {
                    throw ProbeError("the owned probe button did not confirm the Accessibility press (AXError \(status.rawValue))")
                }
                while clock.now < deadline {
                    guard let current = focusedWindow(app, pid: pid), CFEqual(current, window) else {
                        throw ProbeError("the fixture lost focus after the Accessibility press")
                    }
                    let after = report.appendingPathComponent("after.png")
                    try await MacOSWindowProbe.capture(pid: pid, to: after, emitSummary: false, until: deadline)
                    if try await hasRenderedCounter(in: after, count: 1) {
                        guard clock.now < deadline else {
                            throw ProbeError("the rendered counter was verified after the input deadline")
                        }
                        guard let captured = focusedWindow(app, pid: pid), CFEqual(captured, window),
                              try (!accessibleCounter || hasCounter(in: captured, pid: pid, count: 1)) else {
                            throw ProbeError("the focused fixture window or counter changed during capture")
                        }
                        try MacOSWindowProbe.printJSON(Result(pid: pid, action: "AXPress", observedCount: 1,
                                                             accessibleCounter: accessibleCounter))
                        return
                    }
                    try await clock.sleep(for: .milliseconds(100))
                }
                throw ProbeError("the native press did not yield the expected counter value")
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        throw ProbeError("the owned probe was not ready for input (activation requested: \(didActivate), focused window: \(sawFocusedWindow), increment button: \(sawButton))")
    }

    static func verifyRuntimeLifecycle(pid: Int32, report: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(40))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        func press(_ label: String, activate: Bool = false, maximumWait: Duration = .seconds(6)) async throws {
            let control = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline, activate: activate, maximumWait: maximumWait)
            try Self.press(control.element, until: deadline, name: label)
        }

        // The initial fixture shell starts a foreground sleep. The replacement
        // runtime opens an ordinary idle shell.
        _ = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("runtime-busy.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: ["CATEPTYREADY"], matchWords: true)
        try await press("Settings")
        try await press("Runtime settings")
        try await press("Power")
        try await press("Stop Workspace…")
        _ = try await desktopControl("Still running: sleep. It ends for everyone in the workspace.",
            role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await press("Cancel")
        try await press("Stop Workspace…")
        try await press("Stop workspace")
        let start = "Open Workspace"
        _ = try await desktopControl(start, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("runtime-stopped.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: [])
        try await press(start)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("runtime-restarted.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: ["Fixture Canvas", "Fixture Terminal"])
        try await press("Settings", maximumWait: .seconds(12))
        try await press("Runtime settings")
        try await press("Power")
        try await press("Stop Workspace…")
        try await waitForIdleWorkspaceStop(app: app, pid: pid, until: deadline)
        try MacOSWindowProbe.printJSON([
            "busyStopConfirmed": true, "cancellationExercised": true, "workspaceRestarted": true,
            "idleStopSkippedConfirmation": true,
        ])
    }

    static func waitForIdleWorkspaceStop(app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        let _: Bool = try await waitFor(until: deadline, failure: "the idle workspace did not stop") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            if try unique(in: window, pid: pid, role: kAXButtonRole, label: "Stop workspace") != nil {
                throw ProbeError("Stop Workspace asked a question while no work was running")
            }
            return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Open Workspace") != nil ? true : nil
        }
    }

    static func verifyRemotePicker(pid: Int32, report: URL, workspace: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(55))
        let app = AXUIElementCreateApplication(pid)
        let bridge = workspace.deletingLastPathComponent().appendingPathComponent("remote-bridge-started")
        try boundMessaging(app)

        func press(_ label: String) async throws {
            let control = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                until: deadline, activate: true, maximumWait: .seconds(14))
            try Self.press(control.element, until: deadline, name: label)
        }

        func connectTyped() async throws {
            try await press("Add an SSH machine…")
            try await replaceDesktopText("SSH command", role: kAXTextFieldRole, from: "", to: "fixture",
                app: app, pid: pid, until: deadline, activate: true)
            try await press("Connect")
        }

        // Return in a focused field of the machine folder dialog.
        func submit(_ label: String) async throws {
            let field = try await desktopControl(label, role: kAXTextFieldRole, app: app, pid: pid,
                until: deadline, activate: true)
            guard AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString,
                kCFBooleanTrue) == .success else {
                throw ProbeError("the \(label) field did not accept native focus")
            }
            try await ContinuousClock().sleep(for: .milliseconds(200))
            try postKey(36, app: app, window: field.window, pid: pid)
        }

        func waitForFolderPath(_ path: String) async throws {
            _ = try await desktopControl("Folder path", role: kAXTextFieldRole, app: app, pid: pid,
                until: deadline, activate: true, expectedValue: path, maximumWait: .seconds(10))
        }

        func typeFixtureResponse() async throws {
            let field = try await desktopControl("SSH response", role: kAXTextFieldRole, app: app, pid: pid,
                until: deadline, activate: true)
            guard attribute(field.element, kAXSubroleAttribute) as? String == "AXSecureTextField" else {
                throw ProbeError("the SSH response field did not present as a secure input")
            }
            let focused = AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
            guard focused == .success else {
                throw ProbeError("the secure SSH field did not accept native focus")
            }
            let focusDeadline = min(deadline, ContinuousClock().now.advanced(by: .seconds(6)))
            let _: Bool = try await waitFor(until: focusDeadline, failure: "the secure SSH field was not focused") {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, field.window),
                      let current = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "SSH response"),
                      attribute(current, kAXFocusedAttribute) as? Bool == true else { return nil }
                return true
            }
            // This credential exists only in the isolated fixture. Type it through the secure field.
            try postKey(15, character: 0x72, app: app, window: field.window, pid: pid, traceKey: false)
            try await ContinuousClock().sleep(for: .milliseconds(200))
        }

        func answerFixturePrompts() async throws {
            try await press("Confirm SSH Request")
            try await typeFixtureResponse()
            try await press("Submit SSH Response")
        }

        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_MACHINE_PROMPT_ONLY"] == "1" {
            let root = workspace.deletingLastPathComponent()
            let stages = root.appendingPathComponent("remote-prompt-stages")
            func waitForPrompt(_ prompt: String) async throws {
                _ = try await desktopControl(prompt, role: kAXStaticTextRole, app: app, pid: pid,
                    until: deadline, activate: true)
            }
            func waitForStage(_ expected: String) async throws {
                let _: Bool = try await waitFor(
                    until: min(deadline, ContinuousClock().now.advanced(by: .seconds(5))),
                    failure: "the SSH fixture did not receive \(expected)"
                ) {
                    guard let reply = try? String(contentsOf: stages, encoding: .utf8) else { return nil }
                    guard !reply.contains("unexpectedly answered") && !reply.contains("nonempty")
                        && !reply.contains("mismatch") else {
                        throw ProbeError("the SSH fixture received an unexpected response")
                    }
                    return reply.hasSuffix(expected + "\n") ? true : nil
                }
            }

            try await connectTyped()
            try await waitForPrompt("Fixture alpha response")
            try await typeFixtureResponse()
            try Data().write(to: root.appendingPathComponent("start-beta"), options: .withoutOverwriting)
            try await waitForStage("beta waiting")
            _ = try await desktopControl("Fixture alpha response", role: kAXStaticTextRole, app: app, pid: pid,
                until: deadline)
            try Data().write(to: root.appendingPathComponent("withdraw-alpha"), options: .withoutOverwriting)

            try await waitForPrompt("Fixture beta response")
            // A successful submission delivers the untouched masked field's exact value.
            try await press("Submit SSH Response")
            try await waitForStage("beta empty")

            try await waitForPrompt("Fixture beta control")
            try await typeFixtureResponse()
            try await press("Submit SSH Response")
            try await waitForStage("control matched")
            return
        }

        try await connectTyped()
        _ = try await desktopControl("Confirm SSH Request", role: kAXButtonRole, app: app, pid: pid,
            until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("remote-ssh-confirm.png"),
            emitSummary: false, until: deadline, desktop: true,
            expectedLabels: ["SSH Authentication", "Verify the fixture SSH host key"])
        try await press("Cancel SSH Connection")
        // The machine folder dialog shows the cancelled setup; Try again
        // reaches the machine anew.
        try await press("Try again")
        try await answerFixturePrompts()
        do {
            _ = try await desktopControl(workspace.lastPathComponent, role: kAXButtonRole, app: app, pid: pid,
                until: deadline, activate: true, maximumWait: .seconds(14))
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("remote-ssh-picker-failure.png"),
                emitSummary: false, until: deadline, desktop: true, expectedLabels: [])
            throw error
        }
        try await press("Cancel")
        guard !FileManager.default.fileExists(atPath: bridge.path) else {
            throw ProbeError("browse and cancellation started a workspace bridge")
        }

        // The machine that answered is listed under Other computers.
        try await press("fixture")
        try await answerFixturePrompts()
        // One click selects a folder into the path field; Return lists it.
        try await press(workspace.lastPathComponent)
        try await waitForFolderPath(workspace.path)
        try await submit("Folder path")
        _ = try await desktopControl("No folders here.", role: kAXStaticTextRole, app: app, pid: pid,
            until: deadline, activate: true, maximumWait: .seconds(10))
        let newFolder = workspace.appendingPathComponent("Created Folder")
        try await press("New Folder")
        try await replaceDesktopText("New folder name", role: kAXTextFieldRole, from: "", to: newFolder.lastPathComponent,
            app: app, pid: pid, until: deadline, activate: true)
        try await submit("New folder name")
        try await waitForFolderPath(newFolder.path)
        var isDirectory = ObjCBool(false)
        guard FileManager.default.fileExists(atPath: newFolder.path, isDirectory: &isDirectory), isDirectory.boolValue,
            !FileManager.default.fileExists(atPath: bridge.path) else {
            throw ProbeError("creating a folder did not stay in the remote picker")
        }
        try await press("Up one folder")
        _ = try await desktopControl(newFolder.lastPathComponent, role: kAXButtonRole, app: app, pid: pid,
            until: deadline, activate: true, maximumWait: .seconds(10))
        try await waitForFolderPath(workspace.path)
        try await press("Open")
        try await press("Trust and open")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("remote-workspace.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: ["Files"])
        let searchFile = workspace.appendingPathComponent("restricted-name-fixture.txt")
        let searchFileText = "Read from the restricted workspace fixture\n"
        try Data(searchFileText.utf8).write(to: searchFile, options: .withoutOverwriting)
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        try await replaceDesktopText("Filter files", role: kAXTextFieldRole, from: "", to: "restricted-name-fixture",
            app: app, pid: pid, until: deadline)
        try await press(searchFile.lastPathComponent)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
            until: deadline, expectedValue: searchFileText)
        try await press("Reveal Canvas")
        try await press("Settings")
        try await press("Runtime settings")
        try await press("Power")
        try await press("Stop Workspace…")
        try await waitForIdleWorkspaceStop(app: app, pid: pid, until: deadline)
        try MacOSWindowProbe.printJSON(["promptCanceled": true, "scopedAuthentication": true,
            "cancellationStayedInPicker": true, "remoteFolderCreated": true, "remoteWorkspaceOpened": true,
            "restrictedContentSearchDisabled": true, "restrictedNameSearchOpenedFile": true, "runtimeStopped": true])
    }

    static func verifyWorkspaceHistory(pid: Int32, report: URL, workspace: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(22))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        // The sidebar's workspace menu closes a workspace; Welcome's picker
        // then lists it under Recent workspaces with its Remove action.
        let name = workspace.lastPathComponent
        let forget = "Remove \(name)"
        let proof = workspace.appendingPathComponent("history-fixture.txt")
        let original = Data("workspace history preserves this file\n".utf8)
        try original.write(to: proof, options: .withoutOverwriting)

        func closeWorkspace() async throws {
            let row = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, activate: true)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1, let windowID = windows.first, let bounds = screenBounds(row.element) else {
                throw ProbeError("the sidebar workspace row was not visible in its owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: row.window,
                                                  windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: row.window, windowID: windowID,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             mouseButton: .right, deadline: deadline)
            let close = try await desktopControl("Close Workspace", role: kAXMenuItemRole, app: app, pid: pid,
                                                 until: deadline)
            try press(close.element, until: deadline, name: "Close Workspace")
        }

        try await closeWorkspace()
        let forgetControl = try await desktopControl(forget, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let checkRowLayout = ProcessInfo.processInfo.environment["CATE_NATIVE_WORKSPACE_PICKER_ROW_LAYOUT"] == "1"
        let rowLayout: ((CGImage, CGRect) throws -> Bool)?
        if checkRowLayout {
            let recentControl = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline)
            guard CFEqual(recentControl.window, forgetControl.window),
                  let recentFrame = screenBounds(recentControl.element),
                  let forgetFrame = screenBounds(forgetControl.element),
                  abs(recentFrame.midY - forgetFrame.midY) <= 2,
                  recentFrame.maxX <= forgetFrame.minX else {
                throw ProbeError("the Remove action was not beside its own recent workspace row")
            }
            rowLayout = { image, window in
                guard window.contains(recentFrame), window.contains(forgetFrame) else { return false }
                let aboveRow = (min(recentFrame.minY, forgetFrame.minY) - window.minY) / window.height
                guard aboveRow > 0, aboveRow < 1 else { return false }
                let headingRegion = CGRect(x: 0, y: 1 - aboveRow, width: 1, height: aboveRow)
                return try MacOSWindowProbe.desktopLabels(
                    in: image, expected: ["Recent workspaces"], matchWords: false, textRegion: headingRegion
                ).contains("Recent workspaces")
            }
        } else {
            rowLayout = nil
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("recent-workspace.png"),
                                          emitSummary: false, until: deadline, desktop: true,
                                          expectedLabels: ["Recent workspaces"], pixelWitness: rowLayout)
        try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Settings", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await closeWorkspace()
        try await pressDesktopControl(forget, app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "the forgotten workspace remained listed") {
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: name) == nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: forget) == nil else { return nil }
            return true
        }
        guard try Data(contentsOf: proof) == original else {
            throw ProbeError("workspace history changed the project file")
        }
        var result = [
            "closedToRecents": true, "restored": true, "forgotten": true, "projectFilePreserved": true,
        ]
        if checkRowLayout { result["forgetAlignedWithRecentRow"] = true }
        try MacOSWindowProbe.printJSON(result)
    }

    static func verifyNotificationFocus(pid: Int32, report: URL) async throws {
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let deadline = ContinuousClock().now.advanced(by: .seconds(24))
        let terminal = "Fixture Terminal"
        let sibling = "Fixture Sibling Tab"
        let toast = "Show Codex needs input"
        let source = try await desktopControl(terminal, role: kAXRadioButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        let window = source.window
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first else {
            throw ProbeError("toast focus requires one owned Cate window")
        }

        func click(_ label: String, role: String) async throws {
            let control = try await desktopControl(label, role: role, app: app, pid: pid, until: deadline)
            guard CFEqual(control.window, window), let bounds = screenBounds(control.element) else {
                throw ProbeError("the owned \(label) control did not expose mouse bounds")
            }
            let point = CGPoint(x: bounds.minX + min(12, bounds.width / 2), y: bounds.midY)
            guard screenBounds(window)?.contains(point) == true, CGWarpMouseCursorPosition(point) == .success else {
                throw ProbeError("could not place the pointer on \(label)")
            }
            for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
                try DisplayState().requireInputSession()
                guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      ownedWindowIDs(pid: pid) == windows, screenBounds(control.element) == bounds,
                      let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                          mouseCursorPosition: point, mouseButton: .left) else {
                    throw ProbeError("the owned \(label) control moved or lost foreground during click")
                }
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
                event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
                event.post(tap: .cghidEventTap)
                try await ContinuousClock().sleep(for: .milliseconds(65))
            }
        }

        func selected(_ tab: AXUIElement) -> Bool {
            attribute(tab, kAXSelectedAttribute) as? Bool == true
                || (attribute(tab, kAXValueAttribute) as? NSNumber)?.boolValue == true
        }

        func selection(isTerminal: Bool) throws -> Bool? {
            guard let active = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: terminal),
                  let other = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: sibling),
                  selected(active) == isTerminal,
                  selected(other) == !isTerminal else { return nil }
            return true
        }

        let _: Bool = try await waitFor(until: deadline, failure: "the live agent did not expose a working turn") {
            guard let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: terminal),
                  try unique(in: tab, pid: pid, role: kAXGroupRole, label: "Working") != nil else { return nil }
            return true
        }
        try await click(sibling, role: kAXRadioButtonRole)
        let _: Bool = try await waitFor(until: deadline, failure: "the sibling tab never became active") {
            try selection(isTerminal: false)
        }
        try Data().write(to: report.appendingPathComponent("codex-turn-observed"), options: .atomic)

        try await click(toast, role: kAXButtonRole)
        let _: Bool = try await waitFor(until: deadline, failure: "the toast did not select its terminal tab and dismiss") {
            guard try unique(in: window, pid: pid, role: kAXButtonRole, label: toast) == nil else { return nil }
            return try selection(isTerminal: true)
        }
        try postKey(46, character: 0x6d, app: app, window: window, pid: pid)
        try postKey(36, app: app, window: window, pid: pid)
        let receipt = report.appendingPathComponent("codex-input-received")
        let _: Bool = try await waitFor(until: deadline, failure: "the toast-selected terminal did not receive the keys") {
            FileManager.default.fileExists(atPath: receipt.path) ? true : nil
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("notification-focus.png"),
                                           desktop: true, expectedLabels: [])
    }

    /// Rests the pointer on a control so its hover affordance opens.
    static func hoverDesktopControl(_ label: String, app: AXUIElement, pid: Int32,
                                    until deadline: ContinuousClock.Instant) async throws {
        let control = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        try DisplayState().requireInputSession()
        guard CGPreflightPostEventAccess(), let area = screenBounds(control.element) else {
            throw ProbeError("hovering \(label) requires its geometry and permission to post events")
        }
        trace("hovering \(label) inside AX bounds \(area)")
        for point in [CGPoint(x: area.midX - 2, y: area.midY), CGPoint(x: area.midX, y: area.midY)] {
            try auditInputFocus("hover \(label)", pid: pid, expectedWindow: control.window)
            guard let windowID = windowAt(point), ownedWindowIDs(pid: pid).contains(windowID),
                  CGWarpMouseCursorPosition(point) == .success,
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                     mouseCursorPosition: point, mouseButton: .left) else {
                throw ProbeError("the hover point \(point) is outside the owned window for \(label)")
            }
            move.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            move.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
            // A cursor warp changes the position without delivering mouseMoved to AppKit.
            move.post(tap: .cghidEventTap)
            try await ContinuousClock().sleep(for: .milliseconds(60))
        }
    }

    enum TerminalProbe: Equatable {
        case shell, mouse, keyboard
        case fit(URL), link(URL)
    }

    static func verifyTerminal(pid: Int32, report: URL, mode: TerminalProbe) async throws {
        let clock = ContinuousClock()
        let timeLimit: Int64 = switch mode {
        case .shell: 53
        case .fit, .link: 38
        default: 18
        }
        let deadline = clock.now.advanced(by: .seconds(timeLimit))
        func keyboardStage(_ stage: String) {
            if mode == .keyboard { trace("terminal keyboard: \(stage)") }
        }
        keyboardStage("probe entered")
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        var activated = false
        var reportedWindow = false
        // The terminal starts its shell by itself; its screen appears once
        // the shell runs.
        let screen: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the owned Cate window did not show the started terminal"
        ) {
            if !activated, let process = NSRunningApplication(processIdentifier: pid) {
                try DisplayState().requireInputSession()
                activated = process.activate()
            }
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            if !reportedWindow {
                keyboardStage("owned window found")
                reportedWindow = true
            }
            return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal")
        }
        keyboardStage("terminal control found")
        try DisplayState().requireInputSession()
        guard let window = focusedWindow(app, pid: pid),
              let current = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal"),
              CFEqual(current, screen), ownedWindowIDs(pid: pid).count == 1 else {
            throw ProbeError("the owned Cate terminal changed before input")
        }
        func captureMarker(_ marker: String, excluding mismatch: String? = nil, to name: String) async throws {
            guard let terminalFrame = screenBounds(screen) else {
                throw ProbeError("the keyboard fixture has no owned terminal bounds")
            }
            var reportReadinessFrame = mode == .keyboard && marker == "CATEPTYREADY"
            do {
                try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent(name),
                    until: deadline, desktop: true, expectedLabels: [], pixelWitness: { image, window in
                        let firstReadinessFrame = reportReadinessFrame
                        if firstReadinessFrame {
                            keyboardStage("first readiness frame received")
                            reportReadinessFrame = false
                        }
                        let scale = CGFloat(image.width) / window.width
                        let bounds = CGRect(x: 0, y: 0, width: image.width, height: image.height)
                        let markerArea = CGRect(x: (terminalFrame.minX - window.minX) * scale,
                            y: (terminalFrame.minY - window.minY) * scale,
                            width: min(terminalFrame.width, 360) * scale,
                            height: min(terminalFrame.height, 120) * scale).intersection(bounds)
                        guard !markerArea.isEmpty, let raster = image.cropping(to: markerArea) else { return false }
                        let matched = try MacOSWindowProbe.desktopLabels(in: raster, expected: [marker] + (mismatch.map { [$0] } ?? []),
                            matchWords: true, textRegion: nil) == [marker]
                        if firstReadinessFrame {
                            keyboardStage(matched ? "first readiness OCR matched" : "first readiness OCR missed")
                        }
                        return matched
                    })
            } catch {
                throw ProbeError("the owned terminal did not show the expected marker \(marker): \(error)")
            }
        }
        let readyLabels: [String]
        let captureWindowID: CGWindowID?
        if case .link = mode {
            readyLabels = ["Link ready"]
            captureWindowID = ownedWindowIDs(pid: pid).first
            guard captureWindowID != nil else {
                throw ProbeError("the Terminal link readiness check lost its owned window")
            }
        } else {
            readyLabels = ["Fixture Terminal", "CATEPTYREADY"]
            captureWindowID = nil
        }
        if mode == .keyboard {
            keyboardStage("readiness capture entered")
            try await captureMarker("CATEPTYREADY", to: "window.png")
            keyboardStage("PTY readiness receipt read")
        } else {
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("window.png"),
                                              until: deadline, desktop: true,
                                              expectedLabels: readyLabels, windowID: captureWindowID)
        }
        if case let .fit(workspace) = mode {
            try await verifyTerminalFit(app: app, window: window, pid: pid, workspace: workspace,
                                        report: report, until: deadline)
            return
        }
        let terminal = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app,
                                                pid: pid, until: deadline, activate: true)
        guard CFEqual(terminal.window, window), CGPreflightPostEventAccess() else {
            throw ProbeError("terminal input requires the same Cate window and permission to post events")
        }
        if case let .link(workspace) = mode {
            try await verifyTerminalLink(app: app, window: window, terminal: terminal.element, pid: pid,
                                         workspace: workspace, report: report, until: deadline)
            return
        }
        if mode != .mouse {
            try press(terminal.element, until: deadline, name: "Focus terminal")
            keyboardStage("terminal focus action completed")
        }
        if mode == .mouse {
            // X10 reports one press from the ordinary pointer path. The PTY
            // also verifies that the Option modifier and release send no bytes.
            try postTerminalClick(app: app, window: window, terminal: terminal.element, pid: pid,
                                  flags: .maskAlternate)
            try await captureMarker("CATEPTYPRESS", excluding: "CATEPTYPRESSMISMATCH", to: "mouse-x10.png")
            try postTerminalClick(app: app, window: window, terminal: terminal.element, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("mouse.png"),
                                              until: deadline, desktop: true,
                                              expectedLabels: ["Fixture Terminal", "CATEPTYMOUSE"])
            // With reporting off, Option-click moves the caret to the cell.
            try postTerminalClick(app: app, window: window, terminal: terminal.element, pid: pid,
                                  flags: .maskAlternate)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("option-click.png"),
                                              until: deadline, desktop: true,
                                              expectedLabels: ["CATEPTYALTCLICK"],
                                              absentLabels: ["CATEPTYALTMISMATCH"])

            let pasteboard = NSPasteboard.general
            let previous = try ProbeClipboardSnapshot(pasteboard)
            try postTerminalClick(app: app, window: window, terminal: terminal.element, pid: pid,
                                  clickCount: 2)
            try postKey(try layoutKeyCode(for: "c"), flags: .maskCommand, app: app, window: window, pid: pid)
            let copied: (String, Int) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the Terminal selection did not copy to the native clipboard"
            ) {
                let count = pasteboard.changeCount
                guard count != previous.changeCount, let text = pasteboard.string(forType: .string),
                      pasteboard.changeCount == count else { return nil }
                return (text, count)
            }
            try previous.restore(pasteboard, after: copied.1)
            guard copied.0 == "CATEPTYREADY" else {
                throw ProbeError("the Terminal copied different text from the selected word")
            }

            let pastePrevious = try ProbeClipboardSnapshot(pasteboard)
            pasteboard.clearContents()
            guard pasteboard.setString("CATECLIPPASTE\n", forType: .string) else {
                try pastePrevious.restore(pasteboard, after: pasteboard.changeCount)
                throw ProbeError("the native clipboard could not hold the fixture paste")
            }
            let fixtureChange = pasteboard.changeCount
            do {
                try postKey(try layoutKeyCode(for: "v"), flags: .maskCommand, app: app, window: window, pid: pid)
                try await captureMarker("CATEPTYPASTE", excluding: "CATEPTYPASTEMISMATCH", to: "paste.png")
            } catch {
                try pastePrevious.restore(pasteboard, after: fixtureChange)
                throw error
            }
            try pastePrevious.restore(pasteboard, after: fixtureChange)
        } else if mode == .keyboard {
            let rawReceipt = ProcessInfo.processInfo.environment["CATE_PTY_SHIFT_RECEIPT_DIR"].map {
                URL(fileURLWithPath: $0, isDirectory: true)
            }
            // The fixture disables terminal signals and accepts exactly the
            // negotiated Kitty press and release for Control-C.
            try postKey(8, flags: .maskControl, app: app, window: window, pid: pid)
            keyboardStage("Control-C posted")
            if let rawReceipt {
                let expected = Data("\u{1b}[99;5:1u\u{1b}[99;5:3u".utf8)
                let _: Bool = try await waitFor(until: deadline, failure: "the PTY did not record the exact Control-C pair") {
                    let control = rawReceipt.appendingPathComponent("control-c.raw")
                    return (try? Data(contentsOf: control)) == expected ? true : nil
                }
                let modeReply = rawReceipt.appendingPathComponent("kitty-after-pop.raw")
                if FileManager.default.fileExists(atPath: modeReply.path) {
                    let reply = try Data(contentsOf: modeReply)
                    guard reply == Data("\u{1b}[?0u".utf8) else {
                        let hex = reply.map { String(format: "%02x", $0) }.joined(separator: " ")
                        throw ProbeError("unexpected Kitty mode reply before Shift-Return [\(hex)]")
                    }
                }
            } else {
                try await captureMarker("CATEPTYKEYPAIR", excluding: "CATEPTYKEYMISMATCH", to: "keyboard.png")
            }
            keyboardStage("Control-C receipt read")
            // With Kitty modes popped, Shift-Return sends legacy CSI u.
            try postKey(36, character: 0x0d, flags: .maskShift, app: app, window: window, pid: pid)
            keyboardStage("Shift-Return posted at epoch \(Date().timeIntervalSince1970)")
            if let rawReceipt {
                let bytes: Data = try await waitFor(until: deadline, failure: "the PTY Shift-Return raw read did not finish") {
                    let log = rawReceipt.appendingPathComponent("shift-return-read.log")
                    guard (try? String(contentsOf: log, encoding: .utf8))?.contains("read_finished=") == true else { return nil }
                    return try Data(contentsOf: rawReceipt.appendingPathComponent("shift-return.raw"))
                }
                try bytes.write(to: report.appendingPathComponent("shift-return.raw"))
                let hex = bytes.map { String(format: "%02x", $0) }.joined(separator: " ")
                keyboardStage("Shift-Return read \(bytes.count) raw bytes [\(hex)]")
                guard bytes == Data("\u{1b}[13;2u".utf8) else {
                    throw ProbeError("unexpected Shift-Return PTY bytes [\(hex)]")
                }
            } else {
                try await captureMarker("CATEPTYSHIFTENTER", excluding: "CATEPTYSHIFTMISMATCH", to: "shift-return.png")
            }
            keyboardStage("Shift-Return receipt read")
            if ProcessInfo.processInfo.environment["CATE_NATIVE_TERMINAL_BURST"] == "1" {
                guard let rawReceipt else { throw ProbeError("the Terminal burst needs its private PTY receipts") }
                let ready = rawReceipt.appendingPathComponent("terminal-burst-ready")
                let receipt = rawReceipt.appendingPathComponent("terminal-burst.raw")
                let _: Bool = try await waitFor(until: deadline, failure: "the PTY was not ready for rapid typing") {
                    FileManager.default.fileExists(atPath: ready.path) ? true : nil
                }
                let typed = "qwertyuiopasdfghjklzxcvbnm"
                let events = try printableKeyEvents(typed)
                try DisplayState().requireInputSession()
                try auditInputFocus("Terminal key burst", pid: pid, expectedWindow: window)
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true else {
                    throw ProbeError("the owned Terminal lost its window before the key burst")
                }
                for event in events { event.postToPid(pid) }
                keyboardStage("posted \(typed.utf8.count) printable keys without waiting between events")
                let bytes: Data = try await waitFor(until: deadline, failure: "the PTY did not finish its raw burst read") {
                    guard FileManager.default.fileExists(atPath: receipt.path) else { return nil }
                    return try Data(contentsOf: receipt)
                }
                try bytes.write(to: report.appendingPathComponent("terminal-burst.raw"))
                guard bytes == Data(typed.utf8) else {
                    let hex = bytes.map { String(format: "%02x", $0) }.joined(separator: " ")
                    throw ProbeError("Terminal burst expected \(typed.utf8.count) ordered bytes, read \(bytes.count) [\(hex)]")
                }
                try MacOSWindowProbe.printJSON(["terminalBurstBytes": bytes.count])
            }
        } else {
            // Standard macOS virtual key codes for the A key and Return. The
            // printable key also carries explicit Unicode for the fixture input.
            try postKey(0, character: 0x61, app: app, window: window, pid: pid)
            try postKey(36, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("typed.png"),
                                              until: deadline, desktop: true,
                                              expectedLabels: ["Fixture Terminal", "CATEPTYTYPED"])
            try await fitFromTabMenu(app: app, window: window, pid: pid, until: deadline)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("fitted.png"),
                                              until: deadline, desktop: true,
                                              expectedLabels: ["Fixture Terminal", "Terminal resized"])
            try await pressDesktopControl("Focus terminal", app: app, pid: pid, until: deadline)
            try postKey(1, character: 0x73, app: app, window: window, pid: pid)
            try postKey(36, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-live.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATELIVE"], matchWords: true)
            // Include the AppKit function characters read by the terminal key handler.
            let pageUp: UInt16 = 0xf72c
            let pageDown: UInt16 = 0xf72d
            try postKey(116, character: pageUp, flags: .maskShift, app: app, window: window, pid: pid)
            _ = try await desktopControl("Terminal scrollback position", role: kAXScrollBarRole,
                                         app: app, pid: pid, until: deadline)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-scrollback.png"),
                                              until: deadline, desktop: true,
                                              expectedLabels: ["history"], matchWords: true,
                                              absentLabels: ["CATELIVE"])
            try postKey(121, character: pageDown, flags: .maskShift, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-scrollback-page-down.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATELIVE"], matchWords: true)
            try postKey(116, character: pageUp, flags: .maskShift, app: app, window: window, pid: pid)
            _ = try await desktopControl("Terminal scrollback position", role: kAXScrollBarRole,
                                         app: app, pid: pid, until: deadline)
            // Shift-End returns to the live screen.
            let end: UInt16 = 0xf72b
            try postKey(119, character: end, flags: .maskShift, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-scrollback-back.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATELIVE"], matchWords: true)
            try await verifyTerminalScrollbackSettings(app: app, window: window, pid: pid, until: deadline)
            try await pressDesktopControl("Focus terminal", app: app, pid: pid, until: deadline)
            try postKey(3, character: 0x66, flags: .maskCommand, app: app, window: window, pid: pid)
            _ = try await desktopControl("Terminal search text", role: kAXTextFieldRole, app: app,
                                         pid: pid, until: deadline, expectedValue: "")
            let queryKeys: [(CGKeyCode, UInt16)] = [(6, 0x7a), (14, 0x65), (11, 0x62), (15, 0x72), (0, 0x61)]
            for (code, character) in queryKeys {
                try postKey(code, character: character, app: app, window: window, pid: pid)
            }
            _ = try await desktopControl("Terminal search text", role: kAXTextFieldRole, app: app,
                                         pid: pid, until: deadline, expectedValue: "zebra")
            func verifySearchStatus(_ status: String) async throws {
                do {
                    _ = try await desktopControl(status, role: kAXStaticTextRole,
                                                 app: app, pid: pid, until: deadline)
                } catch {
                    try? await MacOSWindowProbe.capture(
                        pid: pid, to: report.appendingPathComponent("terminal-search-status.png"),
                        until: deadline, desktop: true, expectedLabels: [])
                    throw error
                }
            }
            try postKey(36, flags: .maskShift, app: app, window: window, pid: pid)
            try await verifySearchStatus("Match found")
            try postKey(36, app: app, window: window, pid: pid)
            try await verifySearchStatus("Match found (wrapped)")
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-search-history.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATEEARLY"], matchWords: true)
            try postKey(36, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-search-live.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATELIVE"], matchWords: true)
            try postKey(36, flags: .maskShift, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-search-previous.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATEEARLY"], matchWords: true)
            try postKey(53, app: app, window: window, pid: pid)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "Escape did not dismiss the focused Terminal Find field"
            ) {
                guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window),
                      try unique(in: actual, pid: pid, role: kAXTextFieldRole, label: "Terminal search text") == nil else {
                    return nil
                }
                return true
            }
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-search-closed.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATELIVE"], matchWords: true)
            try postKey(3, character: 0x66, app: app, window: window, pid: pid)
            try postKey(36, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-search-focus-restored.png"),
                                              until: deadline, desktop: true, expectedLabels: ["CATEPTYRESTORED"], matchWords: true)
            try await verifySecondLaunchKeepsFirst(app: app, window: window, pid: pid, report: report,
                                                   until: deadline)
            try MacOSWindowProbe.printJSON(["keyboardFindOpened": true, "keyboardFindNext": true,
                                           "keyboardFindPrevious": true, "escapeRestoredTerminalFocus": true,
                                           "workspaceScrollbackApplied": true, "workspaceScrollbackReset": true,
                                           "sameTerminalAfterScrollbackSettings": true])
        }
        guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window) else {
            throw ProbeError("the Cate terminal window changed while verifying input")
        }
    }

    /// A second terminal, opened beside the running one, starts its shell
    /// while the first stays mounted. Each launch used to clear the session
    /// catalog until the next refresh, which dropped every terminal's screen
    /// ("Focus terminal" exists only for a live, writable screen).
    private static func verifySecondLaunchKeepsFirst(app: AXUIElement, window: AXUIElement, pid: Int32,
                                                     report: URL,
                                                     until deadline: ContinuousClock.Instant) async throws {
        func screens() -> Int {
            var pending = [window]
            var visited = 0
            var count = 0
            while let element = pending.popLast(), visited < 4096 {
                visited += 1
                guard owns(element, pid: pid) else { continue }
                if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                   hasLabel(element, "Focus terminal") {
                    count += 1
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return count
        }
        guard screens() == 1 else {
            throw ProbeError("the terminal probe expected one live terminal before the second launch")
        }
        // The fixture canvas's other nodes show the "Open a surface" picker;
        // the first one's Terminal row opens a terminal beside the running one.
        let row: AXUIElement = try await waitFor(until: deadline, failure: "no picker offered a Terminal row") {
            var pending = [window]
            var visited = 0
            while let element = pending.popLast(), visited < 4096 {
                visited += 1
                guard owns(element, pid: pid) else { continue }
                if attribute(element, kAXRoleAttribute) as? String == kAXGroupRole,
                   hasLabel(element, "Open a surface") {
                    guard let row = try unique(in: element, pid: pid, role: kAXButtonRole, label: "Terminal"),
                          attribute(row, kAXEnabledAttribute) as? Bool == true else { return nil }
                    return row
                }
                pending.append(contentsOf: (attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []).reversed())
            }
            return nil
        }
        try press(row, until: deadline, name: "Terminal")
        let clock = ContinuousClock()
        let limit = min(deadline, clock.now.advanced(by: .seconds(8)))
        var samples: [Int] = []
        while true {
            let count = screens()
            samples.append(count)
            if count == 0 {
                try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("second-launch-dropped.png"),
                                                    until: deadline, desktop: true, expectedLabels: [])
                throw ProbeError("the second terminal's launch unmounted the running terminal (samples \(samples))")
            }
            if count == 2 { break }
            guard clock.now < limit else {
                throw ProbeError("the second terminal did not start beside the first (samples \(samples))")
            }
            try await Task.sleep(for: .milliseconds(5))
        }
        // Past the launch's catalog refresh, both stay mounted.
        let settle = clock.now.advanced(by: .milliseconds(1500))
        while clock.now < settle {
            let count = screens()
            samples.append(count)
            guard count == 2 else {
                throw ProbeError("a terminal unmounted after the second launch (samples \(samples))")
            }
            try await Task.sleep(for: .milliseconds(5))
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("second-launch.png"),
                                          until: deadline, desktop: true, expectedLabels: ["CATEPTYREADY"])
        try MacOSWindowProbe.printJSON(["secondLaunchKeptFirstTerminal": samples.count])
    }

    private static func verifyTerminalScrollbackSettings(app: AXUIElement, window: AXUIElement, pid: Int32,
                                                         until deadline: ContinuousClock.Instant) async throws {
        let windows = ownedWindowIDs(pid: pid)
        let fieldLabel = "Scrollback lines"
        let launchDefault = "Using each terminal’s launch default."

        func control(_ label: String, role: String, expectedValue: String? = nil) async throws -> AXUIElement {
            let target = try await desktopControl(label, role: role, app: app, pid: pid,
                                                  until: deadline, expectedValue: expectedValue)
            guard CFEqual(target.window, window), windows.count == 1, ownedWindowIDs(pid: pid) == windows else {
                throw ProbeError("the terminal workspace window changed while checking \(label)")
            }
            return target.element
        }

        func press(_ label: String) async throws {
            let target = try await control(label, role: kAXButtonRole)
            try Self.press(target, until: deadline, name: label)
        }

        try await press("Settings")
        try await press("Tools settings")
        try await press("Terminal Settings")
        _ = try await control(launchDefault, role: kAXStaticTextRole)
        let field = try await control(fieldLabel, role: kAXTextFieldRole)
        let original = attribute(field, kAXValueAttribute) as? String ?? ""
        let limit = original == "500" ? "501" : "500"
        try await replaceDesktopText(fieldLabel, role: kAXTextFieldRole, from: original, to: limit,
                                     app: app, pid: pid, until: deadline)
        try await press("Apply Scrollback")
        _ = try await control("Workspace history limit: \(limit) lines.", role: kAXStaticTextRole)
        _ = try await control(fieldLabel, role: kAXTextFieldRole, expectedValue: limit)
        try await press("Use Launch Default")
        _ = try await control(launchDefault, role: kAXStaticTextRole)
        _ = try await control(fieldLabel, role: kAXTextFieldRole, expectedValue: original)
        try await press("Hide Terminal Settings")
        let _: Bool = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(5))),
            failure: "terminal settings did not return to the same active workspace window"
        ) {
            guard let current = focusedWindow(app, pid: pid), CFEqual(current, window),
                  ownedWindowIDs(pid: pid) == windows,
                  try unique(in: current, pid: pid, role: kAXTextFieldRole, label: fieldLabel) == nil else { return nil }
            return true
        }
    }

    private static func verifyTerminalFit(app: AXUIElement, window: AXUIElement, pid: Int32,
                                          workspace: URL, report: URL,
                                          until deadline: ContinuousClock.Instant) async throws {
        let fixtureRoot = workspace.deletingLastPathComponent()
        let windows = ownedWindowIDs(pid: pid)
        func ownsWindow() -> Bool {
            guard let actual = focusedWindow(app, pid: pid) else { return false }
            return CFEqual(actual, window) && windows.count == 1 && ownedWindowIDs(pid: pid) == windows
        }
        func ptySize(_ marker: String) throws -> [Int]? {
            let witness = fixtureRoot.appendingPathComponent(marker)
            guard let text = try? String(contentsOf: witness, encoding: .utf8), !text.isEmpty else { return nil }
            let fields = text.split(whereSeparator: \.isWhitespace)
            let size = fields.compactMap { Int($0) }
            guard fields.count == 2, size.count == 2, size.allSatisfy({ $0 > 0 }) else {
                throw ProbeError("the fixture PTY returned malformed dimensions")
            }
            return size
        }
        func requireNoUnrequestedResize() throws {
            if let unexpected = try ptySize("terminal-fit-unexpected") {
                throw ProbeError("window resizing unexpectedly changed the PTY grid to \(unexpected)")
            }
        }

        try DisplayState().requireInputSession()
        guard ownsWindow(), let before = screenBounds(window), before.width >= 700 else {
            throw ProbeError("the owned Cate terminal window did not expose stable geometry for resizing")
        }
        var requested = CGSize(width: before.width - 100, height: before.height)
        guard let value = AXValueCreate(.cgSize, &requested) else {
            throw ProbeError("could not construct the native window size")
        }
        let status = AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, value)
        guard status == .success else {
            throw ProbeError("the owned Cate window rejected its native resize (AXError \(status.rawValue))")
        }
        let resized: CGRect = try await waitFor(until: deadline, failure: "the owned Cate window did not resize") {
            try requireNoUnrequestedResize()
            guard ownsWindow(), let actual = screenBounds(window), abs(actual.width - requested.width) <= 1,
                  abs(actual.height - requested.height) <= 1 else { return nil }
            return actual
        }
        try Data().write(to: fixtureRoot.appendingPathComponent("terminal-fit-window"), options: .atomic)
        let baseline: [Int] = try await waitFor(until: deadline, failure: "the fixture PTY did not sample the resized window") {
            try requireNoUnrequestedResize()
            return try ptySize("terminal-fit-unchanged")
        }
        guard baseline == [24, 80] else {
            throw ProbeError("window resizing did not retain the initial 24-by-80 PTY grid")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("window-resized.png"),
                                          until: deadline, desktop: true,
                                          expectedLabels: ["Fixture Terminal", "CATEPTYREADY"])
        guard ownsWindow(), screenBounds(window)?.size == resized.size else {
            throw ProbeError("the Cate terminal window changed again before fitting the terminal")
        }
        try requireNoUnrequestedResize()
        try Data().write(to: fixtureRoot.appendingPathComponent("terminal-fit-request"), options: .atomic)
        try await fitFromTabMenu(app: app, window: window, pid: pid, until: deadline)
        let fitted: [Int] = try await waitFor(until: deadline, failure: "Fit Terminal did not resize the real PTY") {
            try ptySize("terminal-fit-applied")
        }
        guard ownsWindow(), fitted != baseline else {
            throw ProbeError("the owned Cate window or terminal grid did not match the fit witness")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-fitted.png"),
                                          until: deadline, desktop: true, expectedLabels: ["CATEPTYFITTED"])
        // As in legacy, a tab is renamed in place from its tab menu; Return
        // commits the terminal's session-bound caption. The caption fits the tab untruncated.
        let caption = "Renamed Terminal"
        try await chooseFromTabMenu("Rename Panel", tab: "Fixture Terminal", app: app, window: window, pid: pid,
                                    until: deadline)
        try await replaceDesktopText("Panel title", role: kAXTextFieldRole,
            from: "Fixture Terminal", to: caption, app: app, pid: pid, until: deadline)
        try postKey(36, app: app, window: window, pid: pid)
        let _: Bool = try await waitFor(until: deadline, failure: "the renamed terminal tab did not show its caption") {
            guard ownsWindow(),
                  try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Panel title") == nil,
                  try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: caption) != nil
            else { return nil }
            return true
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("terminal-renamed.png"),
            until: deadline, desktop: true, expectedLabels: [caption, "CATEPTYFITTED"])
        guard ownsWindow(),
              try unique(in: window, pid: pid, role: kAXStaticTextRole, label: "Terminal not renamed") == nil,
              try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: caption) != nil else {
            throw ProbeError("the runtime did not confirm the terminal caption")
        }
        trace("verified confirmed terminal caption \(caption)")
        try MacOSWindowProbe.printJSON([
            "windowBeforePoints": [Int(before.width.rounded()), Int(before.height.rounded())],
            "windowResizedPoints": [Int(resized.width.rounded()), Int(resized.height.rounded())],
            "ptyBeforeFitRowsColumns": baseline,
            "ptyAfterFitRowsColumns": fitted,
        ])
    }

    static func screenBounds(_ element: AXUIElement) -> CGRect? {
        guard let position = attribute(element, kAXPositionAttribute),
              let size = attribute(element, kAXSizeAttribute),
              CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else {
            return nil
        }
        var origin = CGPoint.zero
        var extent = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &origin),
              AXValueGetValue(size as! AXValue, .cgSize, &extent),
              origin.x.isFinite, origin.y.isFinite, extent.width.isFinite, extent.height.isFinite,
              extent.width > 0, extent.height > 0 else { return nil }
        return CGRect(origin: origin, size: extent)
    }

    private static func verifyTerminalLink(app: AXUIElement, window: AXUIElement, terminal: AXUIElement,
                                           pid: Int32, workspace: URL, report: URL,
                                           until deadline: ContinuousClock.Instant) async throws {
        let origin = try String(contentsOf: workspace.deletingLastPathComponent()
            .appendingPathComponent("terminal-link-origin"), encoding: .utf8)
        guard let url = URLComponents(string: origin), let port = url.port, (1...65535).contains(port),
              origin == "http://127.0.0.1:\(port)",
              let area = screenBounds(terminal), let windowArea = screenBounds(window) else {
            throw ProbeError("terminal link fixture lacks its private origin or terminal geometry")
        }
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first else {
            throw ProbeError("terminal link fixture requires one owned Cate window")
        }
        // The first OSC 8 link starts in the first cell of the painted grid.
        let location = CGPoint(x: area.minX + 8, y: area.minY + 8)
        let pointerTarget = CGRect(x: location.x - 1, y: location.y - 1, width: 2, height: 2)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        func ownsWindow() -> Bool {
            NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
                && focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true
                && ownedWindowIDs(pid: pid) == windows
        }
        func ownsTarget() -> Bool {
            guard ownsWindow(),
                  let current = try? unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal"),
                  screenBounds(current) == area, screenBounds(window) == windowArea else { return false }
            var hit: AXUIElement?
            return area.contains(location) && windowArea.contains(location)
                && AXUIElementCopyElementAtPosition(system, Float(location.x), Float(location.y), &hit) == .success
                && hit.map { owns($0, pid: pid) } == true
        }
        func pointerAtTarget() -> Bool {
            CGEvent(source: nil).map { pointerTarget.contains($0.location) } == true
        }
        func post(_ type: CGEventType) throws {
            try DisplayState().requireInputSession()
            guard ownsWindow() else {
                throw ProbeError("terminal link event \(type.rawValue) lost the owned foreground window")
            }
            guard ownsTarget() else {
                throw ProbeError("terminal link event \(type.rawValue) lost the original terminal geometry or hit")
            }
            guard pointerAtTarget() else {
                throw ProbeError("terminal link event \(type.rawValue) lost the pointer at the first terminal cell")
            }
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("could not allocate terminal link event \(type.rawValue)")
            }
            event.flags = .maskCommand
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                       value: Int64(windowID))
            event.post(tap: .cghidEventTap)
            trace("posted terminal link mouse event \(type.rawValue) to owned window \(windowID) at \(location)")
        }
        func requireTerminalOnly() throws {
            guard ownsWindow(),
                  try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address") == nil else {
                throw ProbeError("the stale Command-click left the initiating terminal or opened Browser")
            }
        }
        let clock = ContinuousClock()
        func aim() async throws {
            try DisplayState().requireInputSession()
            guard ownsTarget(),
                  CGWarpMouseCursorPosition(location) == .success else {
                throw ProbeError("could not place the pointer inside the owned terminal link")
            }
            guard ownsTarget(), pointerAtTarget(),
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                     mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("could not update the pointer over the owned terminal link")
            }
            // A cursor warp changes the position without delivering mouseMoved to AppKit.
            move.post(tap: .cghidEventTap)
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(60))))
        }
        func releaseStaleClick() async throws {
            var nextActivation = clock.now
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(2))),
                failure: "the original terminal cell did not become available for Command-click release"
            ) {
                try DisplayState().requireInputSession()
                if ownsTarget() { return true }
                if focusedWindow(app, pid: pid) == nil, clock.now >= nextActivation,
                   let process = NSRunningApplication(processIdentifier: pid) {
                    if process.isHidden { _ = process.unhide() }
                    _ = process.activate()
                    nextActivation = clock.now.advanced(by: .milliseconds(500))
                }
                return nil
            }
            if !pointerAtTarget() {
                guard CGWarpMouseCursorPosition(location) == .success else {
                    throw ProbeError("could not return the pointer to the original terminal cell")
                }
                trace("restored the pointer to the original terminal cell before releasing Command-click")
            }
            try post(.leftMouseUp)
        }
        try requireTerminalOnly()
        do {
            guard var pointer = CGEvent(source: nil)?.location else {
                throw ProbeError("could not observe the system pointer before terminal input")
            }
            defer {
                if pointerAtTarget() { _ = CGWarpMouseCursorPosition(pointer) }
            }
            try await aim()
            try post(.leftMouseDown)
            var waitingForMouseUp = true
            defer {
                if waitingForMouseUp { try? post(.leftMouseUp) }
            }
            // The fixture only changes the first cell after it receives the
            // real terminal focus report from this mouse-down.
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("terminal-link-replaced.png"),
                emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(5))),
                desktop: true, expectedLabels: ["Link replaced"],
                windowID: windowID, absentLabels: ["Link ready"])
            try await releaseStaleClick()
            waitingForMouseUp = false
            // The still-focused shell confirms its input path by publishing
            // a distinct link. A stale dispatch cannot satisfy this phase.
            try postKey(layoutKeyCode(for: "a"), character: 0x61, app: app, window: window, pid: pid)
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("terminal-link-accepted.png"),
                emitSummary: false, until: deadline, desktop: true, expectedLabels: ["Link accepted"],
                windowID: windowID, absentLabels: ["Link replaced"])
            try requireTerminalOnly()
            if !pointerAtTarget(), let current = CGEvent(source: nil)?.location {
                pointer = current
            }
            try await aim()
            try post(.leftMouseDown)
            waitingForMouseUp = true
            try post(.leftMouseUp)
            waitingForMouseUp = false
        }
        let address = origin + "/accepted"
        // The canvas has nodes, so the new Browser waits in the legacy
        // placement picker; its best spot takes it.
        try await pressDesktopControl("Create new browser at position 1", app: app, pid: pid, until: deadline)
        let browser = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                               until: deadline, expectedValue: address)
        guard ownsWindow(), CFEqual(browser.window, window) else {
            throw ProbeError("the current link did not open in the original Cate window")
        }
        // A link off this machine asks where to open (legacy "Open links":
        // In Cate / In System Browser / Cancel). Cancel is not remembered;
        // "In Cate" is. The probe never picks the system browser, and the
        // RFC 6666 discard-only address leaves the Browser page unreachable.
        let external = "http://[100::1]/external"
        try await pressDesktopControl("Reveal Fixture Terminal", app: app, pid: pid, until: deadline)
        try await waitForPanelToStandStill("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                            until: deadline)
        try await pressDesktopControl("Focus terminal", app: app, pid: pid, until: deadline)
        try postKey(layoutKeyCode(for: "b"), character: 0x62, app: app, window: window, pid: pid)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("terminal-link-external.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: ["Link external"],
            windowID: windowID, absentLabels: ["Link accepted"])
        func commandClickExternal() async throws {
            let current = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline)
            guard let cells = screenBounds(current.element), windowArea.contains(cells.origin) else {
                throw ProbeError("the terminal lost its geometry before the external link click")
            }
            let point = CGPoint(x: cells.minX + 8, y: cells.minY + 8)
            try DisplayState().requireInputSession()
            guard ownsWindow(), CGWarpMouseCursorPosition(point) == .success,
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                     mouseCursorPosition: point, mouseButton: .left) else {
                throw ProbeError("could not place the pointer on the external terminal link")
            }
            move.post(tap: .cghidEventTap)
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(60))))
            var hit: AXUIElement?
            guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true else {
                throw ProbeError("the external terminal link is not under the pointer in the Cate window")
            }
            for type in [CGEventType.leftMouseDown, .leftMouseUp] {
                guard ownsWindow(), let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                                        mouseCursorPosition: point, mouseButton: .left) else {
                    throw ProbeError("the Cate window changed during the external link click")
                }
                event.flags = .maskCommand
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
                event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                           value: Int64(windowID))
                event.post(tap: .cghidEventTap)
            }
            trace("Command-clicked the external terminal link at \(point)")
        }
        func promptButton(_ label: String) throws -> AXUIElement? {
            guard let dialog = messageDialog(in: window, pid: pid, offering: [label]) else { return nil }
            return try unique(in: dialog, pid: pid, role: kAXButtonRole, label: label)
        }
        func answerPrompt(_ label: String) async throws {
            let button: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the external link did not ask where to open"
            ) {
                guard try promptButton("In Cate") != nil, try promptButton("In System Browser") != nil
                else { return nil }
                return try promptButton(label)
            }
            try press(button, until: deadline, name: label)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the Open link prompt stayed open after \(label)"
            ) { try promptButton("In System Browser") == nil ? true : nil }
        }
        try await commandClickExternal()
        try await answerPrompt("Cancel")
        try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(500))))
        guard try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address",
                         expectedValue: external) == nil,
              try unique(in: window, pid: pid, role: kAXButtonRole,
                         label: "Create new browser at position 1") == nil else {
            throw ProbeError("Cancel on the Open link prompt still opened the link")
        }
        try await commandClickExternal()
        try await answerPrompt("In Cate")
        try await pressDesktopControl("Create new browser at position 1", app: app, pid: pid, until: deadline)
        let externalBrowser = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                       until: deadline, expectedValue: external)
        guard CFEqual(externalBrowser.window, window) else {
            throw ProbeError("In Cate did not open the external link in the original Cate window")
        }
        // The remembered answer opens the next external link without asking.
        let document = try browserFixtureDocument(in: workspace)
        func panelsShowingExternalLink() throws -> Set<String> {
            let snapshot = try JSONDecoder().decode(BrowserFixtureDocument.self, from: Data(contentsOf: document))
            return Set(snapshot.document.panels.compactMap { id, panel in
                guard panel.kind == "browser",
                      panel.fields.browser?.tabs.contains(where: { $0.url == external })
                          ?? (panel.fields.url == external) else { return nil }
                return id
            })
        }
        let existingExternalPanels: Set<String> = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(5))),
            failure: "the first external terminal link did not confirm one exact Browser panel"
        ) {
            let current = try panelsShowingExternalLink()
            return current.count == 1 ? current : nil
        }
        try await pressDesktopControl("Reveal Fixture Terminal", app: app, pid: pid, until: deadline)
        try await waitForPanelToStandStill("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                            until: deadline)
        try await commandClickExternal()
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the remembered In Cate answer did not open the external link again"
        ) {
            guard try promptButton("In System Browser") == nil else {
                throw ProbeError("the Open link prompt asked again after In Cate was remembered")
            }
            return try unique(in: window, pid: pid, role: kAXButtonRole,
                              label: "Create new browser at position 1") != nil ? true : nil
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("terminal-link-remembered.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: [],
            windowID: windowID)
        try await pressDesktopControl("Create new browser at position 1", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(5))),
            failure: "the remembered destination did not confirm a second Browser for the exact external URL"
        ) {
            let current = try panelsShowingExternalLink()
            return current.count == 2 && existingExternalPanels.isSubset(of: current) ? true : nil
        }
        struct Evidence: Encodable {
            let staleTerminalCommandClickRetired: Bool
            let terminalLinkBrowserAddress: String
            let externalLinkPromptCanceled: Bool
            let externalLinkBrowserAddress: String
            let externalLinkAnswerRemembered: Bool
            let ownedWindow: CGWindowID
        }
        try MacOSWindowProbe.printJSON(Evidence(staleTerminalCommandClickRetired: true,
                                                terminalLinkBrowserAddress: address,
                                                externalLinkPromptCanceled: true,
                                                externalLinkBrowserAddress: external,
                                                externalLinkAnswerRemembered: true, ownedWindow: windowID))
    }

    /// Right-clicks the fixture terminal's tab and chooses "Fit Terminal to
    /// Panel" from its tab menu, as the legacy tab menu offered it.
    private static func fitFromTabMenu(app: AXUIElement, window: AXUIElement, pid: Int32,
                                       until deadline: ContinuousClock.Instant) async throws {
        try await chooseFromTabMenu("Fit Terminal to Panel", tab: "Fixture Terminal", app: app,
                                    window: window, pid: pid, until: deadline)
    }

    /// Right-clicks the tab named `tabLabel` and chooses `label` from its tab menu.
    private static func chooseFromTabMenu(_ label: String, tab tabLabel: String, app: AXUIElement,
                                          window: AXUIElement, pid: Int32,
                                          until deadline: ContinuousClock.Instant) async throws {
        let tab = try await desktopControl(tabLabel, role: kAXRadioButtonRole, app: app,
                                           pid: pid, until: deadline)
        guard CFEqual(tab.window, window) else {
            throw ProbeError("the owned Cate terminal tab moved to another window")
        }
        try await chooseFromContextMenu(label, on: tab, app: app, pid: pid, until: deadline)
    }

    /// Right-clicks the control labelled `target` (a Files tree row by
    /// default) and chooses `label` from its context menu.
    static func chooseFromContextMenu(_ label: String, target: String, role: String = kAXButtonRole,
                                      app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant) async throws {
        let control = try await desktopControl(target, role: role, app: app, pid: pid,
                                               until: deadline, activate: true)
        try await chooseFromContextMenu(label, on: control, app: app, pid: pid, until: deadline)
    }

    /// Right-clicks the empty bottom of the Files tree and chooses `label`
    /// from the tree background's menu.
    static func chooseFromTreeBackgroundMenu(_ label: String, app: AXUIElement, pid: Int32,
                                             until deadline: ContinuousClock.Instant) async throws {
        let tree = try await desktopControl("Drop files into current folder", role: kAXGroupRole, app: app,
                                            pid: pid, until: deadline)
        try await chooseFromContextMenu(label, on: tree, app: app, pid: pid, until: deadline, bottom: true)
    }

    static func chooseFromContextMenu(_ label: String,
                                      on control: (window: AXUIElement, element: AXUIElement),
                                      app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant,
                                      bottom: Bool = false) async throws {
        guard let area = screenBounds(control.element) else {
            throw ProbeError("the owned context-menu target has no screen bounds")
        }
        let location = CGPoint(x: area.midX, y: bottom ? area.maxY - 16 : area.midY)
        try await postContextMenuClick(on: control, at: location, app: app, pid: pid)
        let item = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid,
                                            until: deadline)
        try press(item.element, until: deadline, name: label)
    }

    static func postContextMenuClick(on control: (window: AXUIElement, element: AXUIElement),
                                     at location: CGPoint, app: AXUIElement, pid: Int32) async throws {
        try DisplayState().requireInputSession()
        let window = control.window
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first,
              let area = screenBounds(control.element), let windowArea = screenBounds(window) else {
            throw ProbeError("the owned Cate control did not expose stable screen geometry")
        }
        guard area.contains(location), windowArea.contains(location),
              CGWarpMouseCursorPosition(location) == .success else {
            throw ProbeError("could not place the pointer on the owned Cate control")
        }
        // AppKit hit testing follows the last mouseMoved, which a warp does not send.
        if let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                              mouseCursorPosition: location, mouseButton: .right) {
            move.post(tap: .cghidEventTap)
            try await ContinuousClock().sleep(for: .milliseconds(60))
        }
        for type in [CGEventType.rightMouseDown, .rightMouseUp] {
            guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window),
                  ownedWindowIDs(pid: pid) == windows, screenBounds(control.element) == area,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: location, mouseButton: .right) else {
                throw ProbeError("the owned Cate control changed before the right-click")
            }
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                       value: Int64(windowID))
            // A process-directed click does not reach GPUI controls; the
            // HID tap delivers it at the placed pointer.
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
                throw ProbeError("the owned Cate window lost the foreground before the right-click")
            }
            try auditInputFocus("context-menu click", pid: pid, expectedWindow: window)
            event.post(tap: .cghidEventTap)
        }
        trace("posted context-menu right-click at \(location) in AX bounds \(area)")
    }

    private static func postTerminalClick(app: AXUIElement, window: AXUIElement,
                                          terminal: AXUIElement, pid: Int32,
                                          flags: CGEventFlags = [], clickCount: Int64 = 1) throws {
        try DisplayState().requireInputSession()
        let windows = ownedWindowIDs(pid: pid)
        guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window),
              windows.count == 1, let windowID = windows.first,
              let current = try unique(in: actual, pid: pid, role: kAXButtonRole, label: "Focus terminal"),
              CFEqual(current, terminal), let area = screenBounds(current),
              let windowArea = screenBounds(actual) else {
            throw ProbeError("the owned Cate terminal did not expose stable screen geometry")
        }
        // The terminal renderer pads the grid by six logical points. This
        // point sits two points into the first column and first row.
        let location = CGPoint(x: area.minX + 8, y: area.minY + 8)
        guard area.contains(location), windowArea.contains(location) else {
            throw ProbeError("the first terminal cell is outside the owned Cate window")
        }
        // In this route AppKit can hit-test the current pointer even when the
        // posted event carries a location: place the system pointer on the
        // cell first, then confirm both locations before input.
        let firstCellInterior = CGRect(x: area.minX + 6, y: area.minY + 6, width: 4, height: 6)
        guard CGWarpMouseCursorPosition(location) == .success else {
            throw ProbeError("the system pointer could not be placed on the first terminal cell")
        }
        for _ in 0..<50 {
            if let pointer = CGEvent(source: nil)?.location, firstCellInterior.contains(pointer) { break }
            Thread.sleep(forTimeInterval: 0.02)
        }
        // A cursor warp changes the position without delivering mouseMoved
        // to AppKit, whose hit testing follows the last move.
        guard let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                 mouseCursorPosition: location, mouseButton: .left) else {
            throw ProbeError("could not update the pointer over the first terminal cell")
        }
        move.post(tap: .cghidEventTap)
        Thread.sleep(forTimeInterval: 0.1)
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard let currentPointer = CGEvent(source: nil)?.location,
                  firstCellInterior.contains(currentPointer) else {
                throw ProbeError("native mouse verification requires the system pointer inside the first cell of the owned Cate terminal")
            }
            guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window),
                  ownedWindowIDs(pid: pid) == windows, screenBounds(terminal) == area,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("the owned Cate terminal geometry changed before the mouse report")
            }
            event.flags = flags
            event.setIntegerValueField(.mouseEventClickState, value: clickCount)
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                       value: Int64(windowID))
            // Like the link probe: a process-directed click does not reach
            // the terminal; the HID tap delivers it at the placed pointer.
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
                throw ProbeError("the owned Cate window lost the foreground before the mouse report")
            }
            event.post(tap: .cghidEventTap)
        }
        trace("posted terminal mouse at \(location) in AX bounds \(area), window \(windowArea), Cate pid \(pid)")
    }

    private static func postKey(_ code: CGKeyCode, character: UInt16? = nil, flags: CGEventFlags = [],
                                        app: AXUIElement, window: AXUIElement, pid: Int32,
                                        traceKey: Bool = true) throws {
        try DisplayState().requireInputSession()
        guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window),
              ownedWindowIDs(pid: pid).count == 1,
              let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
              let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
            throw ProbeError("could not prepare the key event for the owned Cate window")
        }
        down.flags = flags
        up.flags = flags
        if var character {
            down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
        }
        let environment = ProcessInfo.processInfo.environment
        if environment["CATE_NATIVE_EDITOR_CLOSE_KEYS"] == "tagged"
            || environment["CATE_NATIVE_EDITOR_CLOSE_TAG_BASELINE"] == "1" {
            down.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
            up.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
        }
        try postAuditedKeys(down, up, pid: pid, in: window)
        if traceKey { trace("posted key code \(code) to Cate pid \(pid)") }
    }

    static func postAuditedKeys(_ down: CGEvent, _ up: CGEvent, pid: Int32, in window: AXUIElement) throws {
        try auditInputFocus("key down", pid: pid, expectedWindow: window)
        down.postToPid(pid)
        try auditInputFocus("key up", pid: pid, expectedWindow: window)
        up.postToPid(pid)
    }

    private static func printableKeyEvents(_ text: String) throws -> [CGEvent] {
        try text.flatMap { character -> [CGEvent] in
            let code = try layoutKeyCode(for: character)
            guard var unicode = character.utf16.first,
                  let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
                  let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
                throw ProbeError("could not prepare printable key \(character)")
            }
            down.flags = []
            up.flags = []
            down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &unicode)
            for event in [down, up] {
                event.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
            }
            return [down, up]
        }
    }

    static func auditInputFocus(_ action: String, pid: Int32, expectedWindow: AXUIElement? = nil) throws {
        guard ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_INPUT_AUDIT"] == "1" else { return }
        let front = NSWorkspace.shared.frontmostApplication
        let key = focusedWindow(AXUIElementCreateApplication(pid), pid: pid)
        let title = key.flatMap { attribute($0, kAXTitleAttribute) as? String } ?? "unavailable"
        let expected = expectedWindow.map { window in key.map { CFEqual($0, window) } == true } ?? (key != nil)
        trace("input audit before \(action): frontmost \(front?.bundleIdentifier ?? "unavailable") pid \(front?.processIdentifier ?? 0), Cate key window \(title), expected window \(expected)")
        guard front?.processIdentifier == pid, expected else {
            throw ProbeError("signed focus audit interrupted: Cate lost foreground or its expected key window")
        }
    }

    /// Waits until the file editor offers (or no longer offers) the shortcut
    /// `name` ("Save", "Undo" or "Redo"), as its "Editor shortcuts" value lists.
    static func waitEditorShortcut(_ name: String, available: Bool = true, app: AXUIElement, pid: Int32,
                                   until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(6))),
            failure: "the file editor did not \(available ? "offer" : "retire") its \(name) shortcut"
        ) {
            guard let window = focusedWindow(app, pid: pid),
                  let state = try unique(in: window, pid: pid, role: kAXStaticTextRole,
                                         label: "Editor shortcuts"),
                  let value = attribute(state, kAXValueAttribute) as? String else { return nil }
            return value.components(separatedBy: ", ").contains(name) == available ? true : nil
        }
    }

    /// The virtual key that types `character` in the current keyboard layout
    /// (Z and Y swap places in layouts such as QWERTZ).
    static func layoutKeyCode(for character: Character) throws -> CGKeyCode {
        guard let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
              let pointer = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) else {
            throw ProbeError("the current keyboard layout has no key data")
        }
        let data = Unmanaged<CFData>.fromOpaque(pointer).takeUnretainedValue() as Data
        let target = String(character)
        let code: CGKeyCode? = data.withUnsafeBytes { bytes in
            guard let layout = bytes.baseAddress?.assumingMemoryBound(to: UCKeyboardLayout.self) else {
                return nil
            }
            for code in CGKeyCode(0)..<CGKeyCode(128) {
                var state: UInt32 = 0
                var length = 0
                var output = [UniChar](repeating: 0, count: 4)
                let status = UCKeyTranslate(layout, code, UInt16(kUCKeyActionDown), 0,
                                            UInt32(LMGetKbdType()), OptionBits(kUCKeyTranslateNoDeadKeysBit),
                                            &state, output.count, &length, &output)
                if status == noErr, String(utf16CodeUnits: output, count: length) == target {
                    return code
                }
            }
            return nil
        }
        guard let code else { throw ProbeError("no key types \(target) in the current keyboard layout") }
        return code
    }

    /// Focuses the file editor and posts its Save (Command-S), Undo
    /// (Command-Z) or Redo (Shift-Command-Z) shortcut once it is offered.
    static func pressEditorShortcut(_ name: String, app: AXUIElement, pid: Int32,
                                    until deadline: ContinuousClock.Instant) async throws {
        let (code, flags): (CGKeyCode, CGEventFlags) = switch name {
        case "Save": (try layoutKeyCode(for: "s"), .maskCommand)
        case "Undo": (try layoutKeyCode(for: "z"), .maskCommand)
        case "Redo": (try layoutKeyCode(for: "z"), [.maskCommand, .maskShift])
        case "Find": (try layoutKeyCode(for: "f"), .maskCommand)
        case "Replace": (try layoutKeyCode(for: "f"), [.maskCommand, .maskAlternate])
        default: throw ProbeError("unknown editor shortcut \(name)")
        }
        // Find and Replace are always offered; the others follow the editor state.
        if name != "Find" && name != "Replace" {
            try await waitEditorShortcut(name, app: app, pid: pid, until: deadline)
        }
        let clock = ContinuousClock()
        let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        try DisplayState().requireInputSession()
        guard AXUIElementSetAttributeValue(editor.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                == .success else {
            throw ProbeError("the file editor did not accept focus for its \(name) shortcut")
        }
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                        failure: "the file editor did not get focus for \(name)") {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, editor.window),
                  let current = try unique(in: window, pid: pid, role: kAXTextAreaRole,
                                           label: "File contents") else { return nil }
            if attribute(current, kAXFocusedAttribute) as? Bool == true { return true }
            guard let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid) else { return nil }
            return CFEqual(focused, current) ? true : nil
        }
        try postKey(code, flags: flags, app: app, window: editor.window, pid: pid)
    }

    /// Posts a canvas shortcut (Command by default) to the focused Cate window.
    /// Canvas actions such as Zoom to Fit and layout Undo have no toolbar button.
    static func pressShortcut(_ code: CGKeyCode, flags: CGEventFlags = .maskCommand, app: AXUIElement,
                              pid: Int32, until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        while true {
            if let window = focusedWindow(app, pid: pid) {
                try postKey(code, flags: flags, app: app, window: window, pid: pid)
                return
            }
            if clock.now >= deadline {
                throw ProbeError("no focused Cate window received the canvas shortcut")
            }
            try await Task.sleep(for: .milliseconds(50))
        }
    }

    /// Pointer targets must stop moving before input is aimed at a revealed panel.
    static func waitForPanelToStandStill(_ label: String, role: String, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let control = try await desktopControl(label, role: role, app: app, pid: pid, until: deadline)
        var previous: CGRect?
        var since = clock.now
        let _: Bool = try await waitFor(until: deadline, failure: "\(label) did not settle after Reveal") {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, control.window),
                  let live = try unique(in: window, pid: pid, role: role, label: label),
                  let frame = screenBounds(live), let bounds = screenBounds(window),
                  !frame.isEmpty, bounds.intersects(frame) else {
                previous = nil
                return nil
            }
            if previous != frame {
                previous = frame
                since = clock.now
            }
            return since.duration(to: clock.now) >= .milliseconds(150) ? true : nil
        }
    }

    /// Fits the current Canvas. The resulting zoom depends on the panel
    /// bounds and available space, so callers read geometry after this key.
    static func zoomCanvasToFit(app: AXUIElement, pid: Int32, in window: AXUIElement? = nil,
                                until deadline: ContinuousClock.Instant) async throws {
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        guard window.map({ CFEqual($0, toolbar.window) }) ?? true else {
            throw ProbeError("Zoom to Fit did not target the expected Canvas window")
        }
        if let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
           hasLabel(focused, "Web address") {
            try await clickCanvasBehindAddress(window: toolbar.window, app: app, pid: pid, until: deadline)
        }
        try await pressShortcut(try layoutKeyCode(for: "1"), app: app, pid: pid, until: deadline)
    }

    private static func clickCanvasBehindAddress(window: AXUIElement, app: AXUIElement, pid: Int32,
                                                  until deadline: ContinuousClock.Instant) async throws {
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        try DisplayState().requireInputSession()
        let windows = ownedWindowIDs(pid: pid)
        guard let windowID = appShellWindowID(window, pid: pid), windows.contains(windowID),
              let bounds = screenBounds(window),
              NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
            throw ProbeError("the Browser address fixture lost its foreground Canvas window")
        }
        let margin = bounds.insetBy(dx: bounds.width * 0.18, dy: bounds.height * 0.16)
        let points = [0.2, 0.8, 0.5].flatMap { x in
            [0.75, 0.25, 0.5].map { y in
                CGPoint(x: margin.minX + x * margin.width, y: margin.minY + y * margin.height)
            }
        }
        guard let point = points.first(where: { point in
            var raw: AXUIElement?
            guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &raw) == .success,
                  let hit = raw, owns(hit, pid: pid) else { return false }
            if CFEqual(hit, window) { return true }
            guard attribute(hit, kAXRoleAttribute) as? String == kAXGroupRole,
                  (attribute(hit, kAXTitleAttribute) as? String ?? "").isEmpty,
                  (attribute(hit, kAXDescriptionAttribute) as? String ?? "").isEmpty,
                  let frame = screenBounds(hit) else { return false }
            return frame.width >= margin.width && frame.height >= margin.height
        }) else { throw ProbeError("no empty Canvas point could take focus from the Browser address") }
        let target = CGRect(x: point.x - 3, y: point.y - 3, width: 6, height: 6)
        let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                              page: target, expectedWindowIDs: windows)
        defer { restore() }
        _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: target,
                                         click: true, wheel: false, physicalInput: true, deadline: deadline,
                                         expectedWindowIDs: windows)
        let _: Bool = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(4))),
            failure: "the Browser address kept keyboard focus after clicking the Canvas"
        ) {
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true else { return nil }
            let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
            return focused.map { hasLabel($0, "Web address") } == true ? nil : true
        }
    }

    /// The zoom the canvas zoom card shows, such as "60%": the value of its
    /// Reset Zoom control.
    static func canvasZoom(app: AXUIElement, pid: Int32,
                           until deadline: ContinuousClock.Instant) async throws -> String {
        let control = try await desktopControl("Reset Zoom", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline)
        guard let value = attribute(control.element, kAXValueAttribute) as? String else {
            throw ProbeError("the canvas Reset Zoom control did not expose its percent")
        }
        return value
    }

    static func waitForCanvasZoom(_ percent: Int, app: AXUIElement, pid: Int32,
                                  until deadline: ContinuousClock.Instant) async throws {
        _ = try await desktopControl("Reset Zoom", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, expectedValue: "\(percent)%")
        // The label rounds before the camera reaches the target. Leave the
        // easing tail time to finish before the next step reads the zoom.
        try await ContinuousClock().sleep(for: .milliseconds(200))
    }

    /// Steps from 100% by default, or from the current framing. Each step
    /// changes the zoom by ten percentage points within 30–300%.
    @discardableResult
    static func stepCanvasZoom(_ steps: Int, app: AXUIElement, pid: Int32,
                               fromCurrentZoom: Bool = false,
                               until deadline: ContinuousClock.Instant) async throws -> String {
        var percent = 100
        if fromCurrentZoom {
            let shown = try await canvasZoom(app: app, pid: pid, until: deadline)
            guard shown.hasSuffix("%"), let current = Int(shown.dropLast()) else {
                throw ProbeError("the Canvas did not report a zoom percent: \(shown)")
            }
            percent = current
        } else {
            try await pressDesktopControl("Reset Zoom", app: app, pid: pid, until: deadline)
            try await waitForCanvasZoom(percent, app: app, pid: pid, until: deadline)
        }
        for _ in 0..<abs(steps) {
            let next = min(300, max(30, percent + (steps > 0 ? 10 : -10)))
            guard next != percent else { break }
            try await pressDesktopControl(steps > 0 ? "Zoom In" : "Zoom Out", app: app, pid: pid,
                                          until: deadline)
            try await waitForCanvasZoom(next, app: app, pid: pid, until: deadline)
            percent = next
        }
        return "\(percent)%"
    }

    static func pressDesktopControl(_ label: String, app: AXUIElement, pid: Int32,
                                    until deadline: ContinuousClock.Instant,
                                    activate: Bool = false) async throws {
        let target = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: activate)
        try press(target.element, until: deadline, name: label)
    }

    static func desktopControl(_ label: String, role: String, app: AXUIElement, pid: Int32,
                               until deadline: ContinuousClock.Instant, activate: Bool = false,
                               expectedValue: String? = nil, maximumWait: Duration = .seconds(6)) async throws
        -> (window: AXUIElement, element: AXUIElement) {
        let clock = ContinuousClock()
        var nextActivation = clock.now
        func resolve() throws -> (window: AXUIElement, element: AXUIElement)? {
            guard let window = focusedWindow(app, pid: pid),
                  (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
                  let element = try unique(in: window, pid: pid, role: role, label: label,
                                           expectedValue: expectedValue) else { return nil }
            if role == kAXButtonRole, attribute(element, kAXEnabledAttribute) as? Bool != true { return nil }
            return (window, element)
        }
        do {
            return try await waitFor(
                until: min(deadline, clock.now.advanced(by: maximumWait)),
                failure: "the owned Cate window did not expose the \(label) control"
            ) {
                if activate, clock.now >= nextActivation, focusedWindow(app, pid: pid) == nil,
                   let process = NSRunningApplication(processIdentifier: pid) {
                    try DisplayState().requireInputSession()
                    _ = process.activate()
                    nextActivation = clock.now.advanced(by: .milliseconds(500))
                }
                guard let target = try resolve() else { return nil }
                try DisplayState().requireInputSession()
                guard let current = try resolve(), CFEqual(current.window, target.window),
                      CFEqual(current.element, target.element), !ownedWindowIDs(pid: pid).isEmpty else {
                    return nil
                }
                return current
            }
        } catch let error as ProbeError {
            throw ProbeError("\(error.localizedDescription) (\(desktopState(app, pid: pid)))")
        }
    }

    /// Names what the probe saw when a desktop control did not appear: the
    /// frontmost process, the focused window title and the owned windows.
    static func desktopState(_ app: AXUIElement, pid: Int32) -> String {
        let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
        let title = focusedWindow(app, pid: pid).flatMap { attribute($0, kAXTitleAttribute) as? String }
        let windows = (attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []).map {
            "\(attribute($0, kAXTitleAttribute) as? String ?? "?")"
        }
        let running = NSRunningApplication(processIdentifier: pid).map { !$0.isTerminated } ?? false
        return "running \(running), frontmost \(frontmost), focused window \(title ?? "none"), "
            + "AX windows \(windows), on-screen windows \(ownedWindowIDs(pid: pid).count)"
    }

    static func replaceDesktopText(_ label: String, role: String, from original: String, to edited: String,
                                   app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant,
                                   activate: Bool = false) async throws {
        let clock = ContinuousClock()
        let target = try await desktopControl(label, role: role, app: app, pid: pid,
                                              until: deadline, activate: activate, expectedValue: original)
        try boundMessaging(target.element)
        guard clock.now.advanced(by: .seconds(2)) < deadline else {
            throw ProbeError("the input deadline leaves no time to edit \(label)")
        }
        var writable: DarwinBoolean = false
        let capability = AXUIElementIsAttributeSettable(target.element, kAXValueAttribute as CFString, &writable)
        guard capability == .success, writable.boolValue else {
            throw ProbeError("the owned \(label) control did not expose a writable Accessibility value")
        }
        let mutation = AXUIElementSetAttributeValue(target.element, kAXValueAttribute as CFString, edited as CFString)
        trace("AXValue write on \(label) returned AXError \(mutation.rawValue)")
        guard mutation == .success else {
            throw ProbeError("the owned \(label) control denied the Accessibility edit (AXError \(mutation.rawValue))")
        }
        var nextActivation = clock.now
        var observation = "no focused Cate window"
        do {
            let _: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the owned Cate \(label) control did not expose the updated text"
            ) {
                guard let current = focusedWindow(app, pid: pid) else {
                    observation = "no focused Cate window"
                    if activate, clock.now >= nextActivation,
                       let process = NSRunningApplication(processIdentifier: pid) {
                        try DisplayState().requireInputSession()
                        _ = process.activate()
                        nextActivation = clock.now.advanced(by: .milliseconds(500))
                    }
                    return nil
                }
                guard CFEqual(current, target.window) else {
                    observation = "a different Cate window was focused"
                    return nil
                }
                guard let field = try unique(in: current, pid: pid, role: role, label: label) else {
                    observation = "the control was absent from the original window"
                    return nil
                }
                observation = "the control value differed from the requested edit"
                return attribute(field, kAXValueAttribute) as? String == edited ? field : nil
            }
        } catch {
            trace("AXValue verification on \(label): \(observation)")
            throw error
        }
    }

    /// A press only queues an index edit; waits for the runtime to apply it.
    private static func awaitIndexBlob(_ path: String, checkout: URL, equal expected: Data,
                                       until deadline: ContinuousClock.Instant) async throws -> Bool {
        let clock = ContinuousClock()
        let limit = min(deadline, clock.now.advanced(by: .seconds(8)))
        while true {
            if try await indexBlob(path, checkout: checkout, until: deadline) == expected { return true }
            guard clock.now < limit else { return false }
            try await Task.sleep(for: .milliseconds(200))
        }
    }

    private static func indexBlob(_ path: String, checkout: URL,
                                  until deadline: ContinuousClock.Instant) async throws -> Data {
        try await indexOutput(["show", ":\(path)"], checkout: checkout, until: deadline)
    }

    static func indexOutput(_ arguments: [String], checkout: URL,
                                    until deadline: ContinuousClock.Instant) async throws -> Data {
        let clock = ContinuousClock()
        let commandDeadline = min(deadline, clock.now.advanced(by: .seconds(2)))
        guard clock.now < commandDeadline else { throw ProbeError("the Git index command deadline expired") }
        let process = Process()
        let output = Pipe()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        process.arguments = ["--no-pager", "--literal-pathspecs", "-C", checkout.path] + arguments
        process.environment = [
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_OPTIONAL_LOCKS": "0",
            "GIT_TERMINAL_PROMPT": "0"
        ]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        try process.run()
        defer {
            if process.isRunning { _ = kill(process.processIdentifier, SIGKILL) }
        }
        try? output.fileHandleForWriting.close()
        while process.isRunning && clock.now < commandDeadline {
            try await clock.sleep(until: min(commandDeadline, clock.now.advanced(by: .milliseconds(20))))
        }
        guard !process.isRunning, clock.now < commandDeadline, process.terminationStatus == 0 else {
            throw ProbeError("Git could not run the fixture index command \(arguments)")
        }
        return try output.fileHandleForReading.read(upToCount: 4096) ?? Data()
    }

    private static func captureHistoryCommit(_ title: String, file: String, labels: [String],
                                             screenshot: String, app: AXUIElement, pid: Int32,
                                             report: URL, until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        try await pressDesktopControl(title, app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(file, app: app, pid: pid, until: deadline, activate: true)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent(screenshot),
            until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
            expectedLabels: labels, matchWords: true
        )
    }

    static func selectRepositoryWorktree(_ label: String, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        let row = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                           until: deadline, activate: true)
        try press(row.element, until: deadline, name: label)
        let _: Bool = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
            failure: "the Repository did not finish selecting \(label)"
        ) {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, row.window),
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: label) == nil else { return nil }
            return true
        }
    }

    static func verifyRepositoryHistory(pid: Int32, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(36))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await pressDesktopControl("Repository", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("History", app: app, pid: pid, until: deadline, activate: true)
        try await captureHistoryCommit("Fixture history", file: "history-notes.txt",
                                       labels: ["HISTORYBASE", "HISTORYCOMMIT"], screenshot: "commit.png",
                                       app: app, pid: pid, report: report, until: deadline)
        try await captureHistoryCommit("Fixture baseline", file: "branch-notes.txt",
                                       labels: ["BRANCHBASE"], screenshot: "root-commit.png",
                                       app: app, pid: pid, report: report, until: deadline)

        try await pressDesktopControl("Worktrees", app: app, pid: pid, until: deadline, activate: true)
        try await selectRepositoryWorktree("fixture-adoptable", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("History", app: app, pid: pid, until: deadline, activate: true)
        try await captureHistoryCommit("Fixture history", file: "history-notes.txt",
                                       labels: ["HISTORYBASE", "HISTORYCOMMIT"],
                                       screenshot: "primary-history-with-linked-changes.png",
                                       app: app, pid: pid, report: report, until: deadline)
        try MacOSWindowProbe.printJSON(["primaryHistoryCommit": true, "primaryRootCommit": true,
                                       "primaryHistoryWithLinkedChanges": true])
    }

    private static func verifyCombinedRepository(pid: Int32, app: AXUIElement, report: URL,
                                                 workspace: URL, adopted: URL, path: String,
                                                 baseline: Data, staged: Data,
                                                 until deadline: ContinuousClock.Instant) async throws {
        let file = adopted.appendingPathComponent(path)
        let primaryIndex = workspace.appendingPathComponent(".git/index")
        let primaryFile = workspace.appendingPathComponent(path)
        let originalPrimaryIndex = try Data(contentsOf: primaryIndex)
        let originalPrimaryFile = try Data(contentsOf: primaryFile)
        let entries = ["ls-files", "--stage", "-z"]
        let originalLinkedEntries = try await indexOutput(entries, checkout: adopted, until: deadline)

        for action in ["Unstage", "Stage"] {
            try staged.write(to: file)
            try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
            try await pressDesktopControl(path, app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Stage \(path)", app: app, pid: pid, until: deadline)
            guard try await awaitIndexBlob(path, checkout: adopted, equal: staged, until: deadline) else {
                try? await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("worktree-combined-stage-unavailable.png"),
                    until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))), desktop: true,
                    expectedLabels: [])
                throw ProbeError("the partial-change fixture could not stage the linked marker")
            }
            try baseline.write(to: file)
            try await pressDesktopControl("Changes", app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, ContinuousClock().now.advanced(by: .seconds(6))),
                failure: "the collapsed combined row did not expose its zero net counts"
            ) {
                guard let window = focusedWindow(app, pid: pid),
                      let row = try unique(in: window, pid: pid, role: kAXButtonRole, label: path),
                      attribute(row, kAXHelpAttribute) as? String == "Partly staged. Net changes +0 −0",
                      try unique(in: window, pid: pid, role: kAXStaticTextRole,
                                 label: "Staged Changes") == nil else { return nil }
                return true
            }
            try await pressDesktopControl(path, app: app, pid: pid, until: deadline)
            for label in ["Stage \(path)", "Unstage \(path)"] {
                _ = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline)
            }
            for label in ["Partly staged", "Staged Changes", "Working Tree Changes", "Net changes +0 −0"] {
                _ = try await desktopControl(label, role: kAXStaticTextRole, app: app, pid: pid,
                                             until: deadline)
            }
            if action == "Unstage" {
                try await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("worktree-combined-partial.png"),
                    until: deadline, desktop: true,
                    expectedLabels: ["WORKTREEBASE", "LINKEDLIVE"],
                    matchWords: true
                )
            }
            try await pressDesktopControl("\(action) \(path)", app: app, pid: pid, until: deadline)
            _ = try await desktopControl("No changed files", role: kAXStaticTextRole, app: app,
                                         pid: pid, until: deadline)
            guard try await indexOutput(entries, checkout: adopted, until: deadline) == originalLinkedEntries,
                  try Data(contentsOf: file) == baseline,
                  try Data(contentsOf: primaryIndex) == originalPrimaryIndex,
                  try Data(contentsOf: primaryFile) == originalPrimaryFile else {
                throw ProbeError("the combined \(action) changed bytes outside its linked index entry")
            }
        }
        try staged.write(to: file)
        // Legacy "Stage all" / "Unstage all" in the commit area of Changes.
        try await pressDesktopControl("Changes", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(path, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Stage All", app: app, pid: pid, until: deadline)
        guard try await awaitIndexBlob(path, checkout: adopted, equal: staged, until: deadline) else {
            throw ProbeError("Stage All did not stage the linked working change")
        }
        try await pressDesktopControl("Unstage All", app: app, pid: pid, until: deadline)
        let unstagedBlob = try await awaitIndexBlob(path, checkout: adopted, equal: baseline, until: deadline)
        let unstagedEntries = try await indexOutput(entries, checkout: adopted, until: deadline)
        guard unstagedBlob, unstagedEntries == originalLinkedEntries,
              try Data(contentsOf: file) == staged,
              try Data(contentsOf: primaryIndex) == originalPrimaryIndex else {
            let status = try? await indexOutput(["status", "--porcelain=v1", "-uall"], checkout: adopted,
                                                until: deadline)
            trace("Unstage All: blob restored=\(unstagedBlob), entries restored=\(unstagedEntries == originalLinkedEntries), "
                + "status=\(String(decoding: status ?? Data(), as: UTF8.self).debugDescription)")
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("repository-unstage-all-failure.png"),
                emitSummary: false, until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw ProbeError("Unstage All did not restore exactly the linked index")
        }
        trace("Stage All and Unstage All updated only the linked index")
        try MacOSWindowProbe.printJSON(["linkedCombinedVisibleAfterNetCancellation": true,
                                       "linkedCombinedCollapsedNetCounts": true,
                                       "linkedCombinedBothPatchesVisible": true,
                                       "linkedCombinedStageAndUnstage": true,
                                       "linkedCombinedStageAllAndUnstageAll": true,
                                       "linkedCombinedPreservedPrimaryCheckout": true])
    }

    private static func verifyRepositoryDiscard(pid: Int32, app: AXUIElement, report: URL, workspace: URL,
                                                adopted: URL, path: String, baseline: Data,
                                                staged: Data,
                                                until deadline: ContinuousClock.Instant) async throws {
        let linkedFile = adopted.appendingPathComponent(path)
        let primaryFile = workspace.appendingPathComponent(path)
        let primaryIndex = workspace.appendingPathComponent(".git/index")
        let originalPrimary = try Data(contentsOf: primaryFile)
        let originalPrimaryIndex = try Data(contentsOf: primaryIndex)
        let entries = ["ls-files", "--stage", "-z"]
        let originalLinkedEntries = try await indexOutput(entries, checkout: adopted, until: deadline)
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(path, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Stage \(path)", app: app, pid: pid, until: deadline)
        let stagedBlob = try await awaitIndexBlob(path, checkout: adopted, equal: staged, until: deadline)
        let stagedEntries = try await indexOutput(entries, checkout: adopted, until: deadline)
        guard stagedEntries != originalLinkedEntries, stagedBlob,
              staged != baseline else {
            throw ProbeError("the discard fixture did not stage a version distinct from HEAD")
        }
        let working = staged + Data("DISCARDWORKINGMARKER\n".utf8)
        try working.write(to: linkedFile)
        try await pressDesktopControl("Changes", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(path, app: app, pid: pid, until: deadline)

        func verify(_ expected: Data) async throws {
            guard try Data(contentsOf: linkedFile) == expected,
                  try await indexOutput(entries, checkout: adopted, until: deadline) == stagedEntries,
                  try Data(contentsOf: primaryFile) == originalPrimary,
                  try Data(contentsOf: primaryIndex) == originalPrimaryIndex else {
                throw ProbeError("discard changed bytes outside the selected working file")
            }
        }

        func cancelDiscard() async throws {
            do {
                // A press racing a refresh of the just-written file targets the
                // retired diff and is ignored; press the refreshed control again.
                var attempt = 0
                while true {
                    attempt += 1
                    try await pressDesktopControl("Discard \(path)", app: app, pid: pid, until: deadline)
                    do {
                        _ = try await desktopControl(
                            "Confirm Discard \(path)", role: kAXButtonRole, app: app, pid: pid,
                            until: attempt < 3 ? min(deadline, ContinuousClock().now.advanced(by: .seconds(3))) : deadline)
                        break
                    } catch where attempt < 3 {
                        continue
                    }
                }
            } catch {
                try? await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("discard-confirm-unavailable.png"),
                    until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))), desktop: true,
                    expectedLabels: [])
                throw error
            }
            try await pressDesktopControl("Cancel Discard", app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "Discard confirmation stayed open after Cancel") {
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Confirm Discard \(path)") == nil else {
                    return nil
                }
                return true
            }
        }
        try await cancelDiscard()
        try await verify(working)

        try await pressDesktopControl("Discard \(path)", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Confirm Discard \(path)", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "Discard did not restore staged bytes") {
            try Data(contentsOf: linkedFile) == staged ? true : nil
        }
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("No changed files", role: kAXStaticTextRole, app: app,
                                     pid: pid, until: deadline)
        try await verify(staged)

        try FileManager.default.removeItem(at: linkedFile)
        try await pressDesktopControl(path, app: app, pid: pid, until: deadline)
        try await cancelDiscard()
        guard !FileManager.default.fileExists(atPath: linkedFile.path) else {
            throw ProbeError("Cancel recreated the deleted working file")
        }

        try await pressDesktopControl("Discard \(path)", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Confirm Discard \(path)", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "Discard did not recreate the deleted file") {
            (try? Data(contentsOf: linkedFile)) == staged ? true : nil
        }
        _ = try await desktopControl("No changed files", role: kAXStaticTextRole, app: app,
                                     pid: pid, until: deadline)
        try await verify(staged)

        try await pressDesktopControl("Staged", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(path, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Unstage \(path)", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("No changed files", role: kAXStaticTextRole, app: app,
                                     pid: pid, until: deadline)
        guard try await indexOutput(entries, checkout: adopted, until: deadline) == originalLinkedEntries,
              try Data(contentsOf: linkedFile) == staged else {
            throw ProbeError("the discard fixture could not restore its initial index state")
        }
        try MacOSWindowProbe.printJSON(["linkedDiscardCanceled": true,
                                       "linkedDiscardRestoredIndexBytes": true,
                                       "linkedDiscardDeletedCanceled": true,
                                       "linkedDiscardRecreatedDeletedFile": true,
                                       "linkedDiscardKeptIndexAndPrimaryCheckout": true])
    }

    private static func chooseRepositoryDisplay(_ label: String, app: AXUIElement, pid: Int32,
                                                until deadline: ContinuousClock.Instant) async throws {
        let target = try await desktopControl("Display", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        guard let bounds = screenBounds(target.element), screenBounds(target.window)?.contains(bounds) == true else {
            throw ProbeError("the Repository Display menu did not expose mouse bounds")
        }
        let point = CGPoint(x: bounds.midX, y: bounds.midY)
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            try DisplayState().requireInputSession()
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  screenBounds(target.element) == bounds,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: point, mouseButton: .left) else {
                throw ProbeError("the Repository Display menu moved or lost focus")
            }
            event.post(tap: .cghidEventTap)
            try await ContinuousClock().sleep(for: .milliseconds(50))
        }
        let entry = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        try press(entry.element, until: deadline, name: label)
    }

    private static func verifyRepositoryFileContext(pid: Int32, app: AXUIElement, report: URL,
                                                    workspace: URL,
                                                    until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let path = "context-probe.txt"
        let file = workspace.appendingPathComponent(path)
        let indexEntries = ["ls-files", "--stage", "-z"]
        let originalEntries = try await indexOutput(indexEntries, checkout: workspace, until: deadline)
        guard try await indexOutput(["ls-files", "--", path], checkout: workspace, until: deadline).isEmpty else {
            throw ProbeError("the context probe path was already present in the fixture index")
        }
        let context = "SAMEONE\nSAMETWO\nNEARCONTEXT\nFOURTHCONTEXT\nSAMEFIVE\nFARCONTEXT\n"
        try Data(("CHANGEBEFORE\n" + context).utf8).write(to: file, options: .withoutOverwriting)
        _ = try await indexOutput(["add", "--", path], checkout: workspace, until: deadline)
        try Data(("CHANGEAFTER\n" + context).utf8).write(to: file)

        // Electron's Files menu has no Review Changes: the Repository overlay selects the file.
        try await pressDesktopControl("Repository", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(path, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Stage \(path)", role: kAXButtonRole, app: app, pid: pid, until: deadline)

        func captureContext(_ screenshot: String, full: Bool) async throws {
            let near = ["CHANGEBEFORE", "CHANGEAFTER", "NEARCONTEXT"]
            let far = ["FOURTHCONTEXT", "FARCONTEXT"]
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(screenshot),
                until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
                expectedLabels: full ? near + far : near, matchWords: true,
                absentLabels: full ? [] : far
            )
        }
        try await captureContext("repository-file-context-default.png", full: false)
        try await chooseRepositoryDisplay("Full file context", app: app, pid: pid, until: deadline)
        try await captureContext("repository-file-context-full.png", full: true)
        try await chooseRepositoryDisplay("Full file context", app: app, pid: pid, until: deadline)
        try await captureContext("repository-file-context-restored.png", full: false)
        try await pressDesktopControl("Collapse all", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Hide Repository", app: app, pid: pid, until: deadline)

        _ = try await indexOutput(["rm", "--force", "--cached", "--", path], checkout: workspace, until: deadline)
        try FileManager.default.removeItem(at: file)
        guard try await indexOutput(indexEntries, checkout: workspace, until: deadline) == originalEntries else {
            throw ProbeError("the context probe changed other fixture index entries")
        }
        try MacOSWindowProbe.printJSON(["repositoryFileFocused": true, "repositoryFullFileContext": true])
    }

    private static func verifyRepositoryCommit(pid: Int32, app: AXUIElement, workspace: URL,
                                               checkout: URL, index: URL,
                                               until deadline: ContinuousClock.Instant) async throws {
        let path = "working-notes.txt"
        let file = checkout.appendingPathComponent(path)
        let primaryFile = workspace.appendingPathComponent(path)
        let primaryIndex = workspace.appendingPathComponent(".git/index")
        let originalPrimaryFile = try Data(contentsOf: primaryFile)
        let originalPrimaryIndex = try Data(contentsOf: primaryIndex)
        let working = try Data(contentsOf: file)
        let staged = Data("CONTEXTMARKER\nSTAGEDCOMMITMARKER\n".utf8)
        let head = ["rev-parse", "HEAD"]
        let primaryHead = try await indexOutput(head, checkout: workspace, until: deadline)
        let parent = try await indexOutput(head, checkout: checkout, until: deadline)
        _ = try await indexOutput(["config", "--local", "user.name", "Cate Fixture"],
                                  checkout: checkout, until: deadline)
        _ = try await indexOutput(["config", "--local", "user.email", "fixture@example.invalid"],
                                  checkout: checkout, until: deadline)
        try staged.write(to: file)
        _ = try await indexOutput(["add", "--", path], checkout: checkout, until: deadline)
        try working.write(to: file)
        let stagedIndex = try Data(contentsOf: index)
        guard staged != working, try await indexBlob(path, checkout: checkout, until: deadline) == staged,
              try await indexOutput(["diff", "--cached", "--name-only", "-z"], checkout: checkout,
                                    until: deadline) == Data((path + "\0").utf8) else {
            throw ProbeError("the disposable commit fixture needs exactly one staged file with distinct working bytes")
        }
        try await pressDesktopControl("Repository", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Staged", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(path, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let message = "Commit the captured staged notes"
        try await replaceDesktopText("Commit message", role: kAXTextAreaRole, from: "", to: message,
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Commit", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Commit message", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, expectedValue: "")

        let commit = try await indexOutput(head, checkout: checkout, until: deadline)
        let object = try await indexOutput(["cat-file", "commit", "HEAD"], checkout: checkout, until: deadline)
        guard commit != parent, let separator = object.range(of: Data("\n\n".utf8)),
              object[separator.upperBound...] == Data((message + "\n").utf8),
              try await indexOutput(["rev-parse", "HEAD^"], checkout: checkout, until: deadline) == parent,
              try await indexOutput(["show", "HEAD:\(path)"], checkout: checkout, until: deadline) == staged,
              try Data(contentsOf: index) == stagedIndex, try Data(contentsOf: file) == working,
              try await indexOutput(head, checkout: workspace, until: deadline) == primaryHead,
              try Data(contentsOf: primaryIndex) == originalPrimaryIndex,
              try Data(contentsOf: primaryFile) == originalPrimaryFile else {
            throw ProbeError("Commit did not publish only the exact staged bytes and message in the external checkout")
        }
        try MacOSWindowProbe.printJSON(["repositoryCommitPublishedStagedBytes": true,
                                       "repositoryCommitPreservedBothCheckouts": true])
    }

    static func verifyRepository(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(101))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_TRUST_KEYS"] != nil {
            let primaryIndex = try Data(contentsOf: workspace.appendingPathComponent(".git/index"))
            try await verifyExternalRepositoryOpen(
                pid: pid, app: app, report: report, workspace: workspace,
                primaryIndexBeforeOpen: primaryIndex, until: deadline)
            return
        }

        try await verifyRepositoryFileContext(pid: pid, app: app, report: report, workspace: workspace,
                                              until: deadline)
        try await pressDesktopControl("Repository", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("Changes", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("whitespace-only.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        try await chooseRepositoryDisplay("Ignore whitespace", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("repository-combined-whitespace-filtered.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
            expectedLabels: ["working-notes.txt"], absentLabels: ["whitespace-only.txt"])
        try await chooseRepositoryDisplay("Ignore whitespace", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("whitespace-only.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        try MacOSWindowProbe.printJSON(["repositoryCombinedIgnoreWhitespace": true])
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        func expansionButton(_ label: String, enabled: Bool) async throws -> AXUIElement {
            try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                              failure: "the Repository toolbar did not expose \(label) in the expected state") {
                guard let window = focusedWindow(app, pid: pid),
                      let button = try unique(in: window, pid: pid, role: kAXButtonRole, label: label,
                                              nodeBudget: 256),
                      attribute(button, kAXEnabledAttribute) as? Bool == enabled else { return nil }
                return button
            }
        }
        _ = try await expansionButton("Collapse all", enabled: false)
        try await pressDesktopControl("whitespace-only.txt", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Stage whitespace-only.txt", role: kAXButtonRole,
                                     app: app, pid: pid, until: deadline)
        try await chooseRepositoryDisplay("Ignore whitespace", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("whitespace-filtered.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["working-notes.txt"],
                                          absentLabels: ["WHITESPACEMARKER", "whitespace-only.txt"])
        try await chooseRepositoryDisplay("Ignore whitespace", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Stage whitespace-only.txt", role: kAXButtonRole,
                                     app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("whitespace-raw.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WHITESPACEMARKER"], matchWords: true)
        try await pressDesktopControl("working-notes.txt", app: app, pid: pid, until: deadline)
        let secondDiff = try await expansionButton("Focus working-notes.txt", enabled: true)
        try press(secondDiff, until: deadline, name: "Focus working-notes.txt")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("working.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WORKTREEBASE", "WORKINGCHECK"],
                                          matchWords: true)
        let firstDiff = try await expansionButton("Focus whitespace-only.txt", enabled: true)
        try press(firstDiff, until: deadline, name: "Focus whitespace-only.txt")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("repository-expanded-first.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WHITESPACEMARKER"], matchWords: true)
        _ = try await expansionButton("Focus working-notes.txt", enabled: true)
        let collapseAll = try await expansionButton("Collapse all", enabled: true)
        try press(collapseAll, until: deadline, name: "Collapse all")
        _ = try await expansionButton("Collapse all", enabled: false)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("repository-collapsed-all.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["whitespace-only.txt", "working-notes.txt"],
                                          matchWords: true, absentLabels: ["WHITESPACEMARKER", "WORKINGCHECK"])
        try MacOSWindowProbe.printJSON(["repositoryTwoExpandedDiffs": true, "repositoryCollapseAll": true])
        try await pressDesktopControl("working-notes.txt", app: app, pid: pid, until: deadline)
        try await chooseRepositoryDisplay("Split diff", app: app, pid: pid, until: deadline)
        try await chooseRepositoryDisplay("Wrap lines", app: app, pid: pid, until: deadline)
        try await chooseRepositoryDisplay("Word differences", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("unified-wrapped.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WORKTREEBASE", "WORKINGCHECK"],
                                          matchWords: true)
        try await chooseRepositoryDisplay("Word differences", app: app, pid: pid, until: deadline)
        try await chooseRepositoryDisplay("Wrap lines", app: app, pid: pid, until: deadline)
        try await chooseRepositoryDisplay("Split diff", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Worktrees", app: app, pid: pid, until: deadline)
        let adopted = workspace.deletingLastPathComponent()
            .appendingPathComponent("fixture-adoptable", isDirectory: true)
        let linkedNotes = adopted.appendingPathComponent("working-notes.txt")
        try await selectRepositoryWorktree("fixture-adoptable", app: app, pid: pid, until: deadline)
        do {
            try await pressDesktopControl("working-notes.txt", app: app, pid: pid, until: deadline, activate: true)
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("worktree-review-unavailable.png"),
                until: min(deadline, clock.now.advanced(by: .seconds(3))), desktop: true,
                expectedLabels: [])
            throw error
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("worktree-review.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WORKTREEBASE", "LINKEDCHECK"],
                                          matchWords: true, absentLabels: ["WORKINGCHECK"])
        guard try Data(contentsOf: linkedNotes) == Data("CONTEXTMARKER\nLINKEDCHECK\n".utf8) else {
            throw ProbeError("the linked checkout fixture did not contain its displayed file bytes")
        }
        let changedNotes = Data("CONTEXTMARKER\nLINKEDLIVE\n".utf8)
        try changedNotes.write(to: linkedNotes)
        guard try Data(contentsOf: linkedNotes) == changedNotes else {
            throw ProbeError("the linked checkout fixture could not verify its external edit")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("worktree-review-live.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WORKTREEBASE", "LINKEDLIVE"],
                                          matchWords: true, absentLabels: ["LINKEDCHECK", "WORKINGCHECK"])
        let notesPath = "working-notes.txt"
        func captureEmptyInventory(_ name: String) async throws {
            _ = try await desktopControl("No changed files", role: kAXStaticTextRole, app: app,
                                         pid: pid, until: deadline)
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(name),
                until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
                expectedLabels: ["No changed files"]
            )
        }
        let primaryIndex = workspace.appendingPathComponent(".git/index")
        let originalPrimaryIndex = try Data(contentsOf: primaryIndex)
        let linkedBaseline = Data("CONTEXTMARKER\nWORKTREEBASE\n".utf8)
        guard try await indexBlob(notesPath, checkout: adopted, until: deadline) == linkedBaseline else {
            throw ProbeError("the linked index did not start with the committed notes")
        }
        try await pressDesktopControl("Stage \(notesPath)", app: app, pid: pid, until: deadline)
        try await captureEmptyInventory("worktree-stage-empty.png")
        let stagedLinkedNotes = try await indexBlob(notesPath, checkout: adopted, until: deadline)
        guard stagedLinkedNotes == changedNotes, try Data(contentsOf: linkedNotes) == changedNotes,
              try Data(contentsOf: primaryIndex) == originalPrimaryIndex else {
            throw ProbeError("Stage did not publish only the linked index entry from the visible working diff")
        }
        try await pressDesktopControl("Staged", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(notesPath, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Unstage \(notesPath)", app: app, pid: pid, until: deadline)
        try await captureEmptyInventory("worktree-unstage-empty.png")
        let unstagedLinkedNotes = try await indexBlob(notesPath, checkout: adopted, until: deadline)
        guard unstagedLinkedNotes == linkedBaseline, try Data(contentsOf: linkedNotes) == changedNotes,
              try Data(contentsOf: primaryIndex) == originalPrimaryIndex else {
            throw ProbeError("Unstage did not restore only the linked index entry to the committed notes")
        }
        try stagedLinkedNotes.write(to: report.appendingPathComponent("worktree-index-staged.txt"), options: .withoutOverwriting)
        try unstagedLinkedNotes.write(to: report.appendingPathComponent("worktree-index-unstaged.txt"), options: .withoutOverwriting)
        trace("verified linked Stage and Unstage with preserved working bytes and primary index")

        try await verifyCombinedRepository(pid: pid, app: app, report: report, workspace: workspace,
                                           adopted: adopted, path: notesPath, baseline: linkedBaseline,
                                           staged: changedNotes, until: deadline)
        try await verifyRepositoryDiscard(pid: pid, app: app, report: report, workspace: workspace, adopted: adopted,
                                          path: notesPath, baseline: linkedBaseline, staged: changedNotes,
                                          until: deadline)

        let renamedPath = "renamed-notes.txt"
        let renamedNotes = adopted.appendingPathComponent(renamedPath)
        let linkedEntries = ["ls-files", "--stage", "-z"]
        let originalLinkedIndex = try await indexOutput(linkedEntries, checkout: adopted, until: deadline)
        let originalRecords = originalLinkedIndex.split(separator: 0).map { Data($0) }
        let sourcePathField = Data("\t\(notesPath)".utf8)
        let destinationPathField = Data("\t\(renamedPath)".utf8)
        let sourceRecords = originalRecords.filter { $0.suffix(sourcePathField.count) == sourcePathField }
        guard sourceRecords.count == 1, let sourceRecord = sourceRecords.first,
              !originalRecords.contains(where: { $0.suffix(destinationPathField.count) == destinationPathField }) else {
            throw ProbeError("the linked index did not start with exactly one rename source and an absent destination")
        }
        var expectedStagedRecords = Set(originalRecords)
        expectedStagedRecords.remove(sourceRecord)
        expectedStagedRecords.insert(Data(sourceRecord.dropLast(sourcePathField.count)) + destinationPathField)
        let primaryFiles = [notesPath, "staged-notes.txt", "history-notes.txt", "branch-notes.txt"]
            .map { workspace.appendingPathComponent($0) }
        let originalPrimaryFiles = try primaryFiles.map { try Data(contentsOf: $0) }
        let fileManager = FileManager.default
        func verifyRenameCheckout() throws {
            guard !fileManager.fileExists(atPath: linkedNotes.path),
                  try Data(contentsOf: renamedNotes) == linkedBaseline,
                  try Data(contentsOf: primaryIndex) == originalPrimaryIndex,
                  try primaryFiles.map({ try Data(contentsOf: $0) }) == originalPrimaryFiles,
                  !fileManager.fileExists(atPath: workspace.appendingPathComponent(renamedPath).path) else {
                throw ProbeError("the linked index edit changed the working rename or the primary checkout")
            }
        }
        try linkedBaseline.write(to: linkedNotes)
        try fileManager.moveItem(at: linkedNotes, to: renamedNotes)
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(renamedPath, app: app, pid: pid, until: deadline)
        let renameLabel = "\(notesPath) → \(renamedPath)"
        try await pressDesktopControl("Stage \(renameLabel)", app: app, pid: pid, until: deadline)
        try await captureEmptyInventory("worktree-stage-rename-empty.png")
        let stagedRename = try await indexBlob(renamedPath, checkout: adopted, until: deadline)
        let stagedRecords = try await indexOutput(linkedEntries, checkout: adopted, until: deadline)
            .split(separator: 0).map { Data($0) }
        guard stagedRename == linkedBaseline, stagedRecords.count == originalRecords.count,
              Set(stagedRecords) == expectedStagedRecords else {
            throw ProbeError("Stage did not move only the exact linked index entry to the rename destination")
        }
        try verifyRenameCheckout()

        try await pressDesktopControl("Staged", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(renamedPath, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Unstage \(renameLabel)", app: app, pid: pid, until: deadline)
        try await captureEmptyInventory("worktree-unstage-rename-empty.png")
        let unstagedRename = try await indexBlob(notesPath, checkout: adopted, until: deadline)
        let unstagedIndex = try await indexOutput(linkedEntries, checkout: adopted, until: deadline)
        guard unstagedRename == linkedBaseline, unstagedIndex == originalLinkedIndex else {
            throw ProbeError("Unstage did not restore the complete linked index after the rename")
        }
        try verifyRenameCheckout()
        try MacOSWindowProbe.printJSON(["linkedRenameStaged": true, "linkedRenameUnstaged": true,
                                       "linkedRenamePreservedOtherIndexEntries": true,
                                       "linkedRenamePreservedWorkingFiles": true,
                                       "linkedRenamePreservedPrimaryCheckout": true])
        try fileManager.moveItem(at: renamedNotes, to: linkedNotes)
        try changedNotes.write(to: linkedNotes)
        trace("verified linked rename Stage and Unstage with preserved working files and primary index")

        try await pressDesktopControl("History", app: app, pid: pid, until: deadline)
        try await captureHistoryCommit("Fixture history", file: "history-notes.txt",
                                       labels: ["HISTORYBASE", "HISTORYCOMMIT"],
                                       screenshot: "primary-history-with-linked-changes.png",
                                       app: app, pid: pid, report: report, until: deadline)
        try await pressDesktopControl("Branches", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-branch", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("branch-notes.txt", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("worktree-branch.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
            expectedLabels: ["BRANCHBASE", "BRANCHCHECK"], matchWords: true,
            absentLabels: ["LINKEDHISTORYMARKER"]
        )
        try await pressDesktopControl("Worktrees", app: app, pid: pid, until: deadline)
        try await selectRepositoryWorktree("Primary checkout", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("working-notes.txt", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("worktree-review-primary.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["WORKTREEBASE", "WORKINGCHECK"],
                                          matchWords: true, absentLabels: ["LINKEDCHECK", "LINKEDLIVE"])
        trace("linked review showed and refreshed its own diff, then returned to the primary checkout")
        try await pressDesktopControl("Staged", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("staged-notes.txt", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("staged.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["STAGEDBASE", "STAGEDCHECK"], matchWords: true)
        try await pressDesktopControl("History", app: app, pid: pid, until: deadline)
        try await captureHistoryCommit("Fixture history", file: "history-notes.txt",
                                       labels: ["HISTORYBASE", "HISTORYCOMMIT"], screenshot: "commit.png",
                                       app: app, pid: pid, report: report, until: deadline)
        try await captureHistoryCommit("Fixture baseline", file: "branch-notes.txt",
                                       labels: ["BRANCHBASE"], screenshot: "root-commit.png",
                                       app: app, pid: pid, report: report, until: deadline)
        try await pressDesktopControl("Branches", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-branch", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("branch-notes.txt", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("branch.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["BRANCHBASE", "BRANCHCHECK"], matchWords: true)
        let primaryNotes = workspace.appendingPathComponent(notesPath)
        let primaryWorkingText = "CONTEXTMARKER\nWORKINGCHECK\n"
        guard try Data(contentsOf: primaryNotes) == Data(primaryWorkingText.utf8),
              try Data(contentsOf: linkedNotes) == changedNotes else {
            throw ProbeError("the Repository open fixture needs distinct primary and linked working text")
        }
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(notesPath, app: app, pid: pid, until: deadline)
        let label = "Open \(notesPath)"
        let action = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try press(action.element, until: deadline, name: label)
        let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                              until: deadline, expectedValue: primaryWorkingText)
        guard CFEqual(editor.window, action.window),
              try unique(in: editor.window, pid: pid, role: kAXButtonRole, label: "Working Tree") == nil else {
            throw ProbeError("opening the Repository working file did not dismiss the comparison")
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("repository-open-working-file.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
            expectedLabels: ["CONTEXTMARKER", "WORKINGCHECK"], matchWords: true, absentLabels: ["LINKEDLIVE"]
        )
        guard try Data(contentsOf: primaryNotes) == Data(primaryWorkingText.utf8),
              try Data(contentsOf: linkedNotes) == changedNotes else {
            throw ProbeError("opening the Repository working file changed checkout bytes")
        }
        try MacOSWindowProbe.printJSON(["repositoryOpenedPrimaryWorkingFile": true,
                                       "repositoryComparisonDismissed": true])

        try await verifyExternalRepositoryOpen(
            pid: pid, app: app, report: report, workspace: workspace,
            primaryIndexBeforeOpen: originalPrimaryIndex, until: deadline)
    }

    private static func verifyExternalRepositoryOpen(
        pid: Int32, app: AXUIElement, report: URL, workspace: URL,
        primaryIndexBeforeOpen: Data, until deadline: ContinuousClock.Instant
    ) async throws {
        let clock = ContinuousClock()
        let notesPath = "working-notes.txt"
        let primaryNotes = workspace.appendingPathComponent(notesPath)
        let primaryWorkingText = try Data(contentsOf: primaryNotes)
        let adopted = workspace.deletingLastPathComponent()
            .appendingPathComponent("fixture-adoptable", isDirectory: true)
        let linkedNotes = adopted.appendingPathComponent(notesPath)
        let changedNotes = Data("CONTEXTMARKER\nLINKEDLIVE\n".utf8)
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_TRUST_KEYS"] != nil {
            try changedNotes.write(to: linkedNotes)
        }
        let label = "Open \(notesPath)"
        try await pressDesktopControl("Repository", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("Worktrees", app: app, pid: pid, until: deadline)
        try await selectRepositoryWorktree("fixture-adoptable", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(notesPath, app: app, pid: pid, until: deadline)
        let linkedIndex = workspace.appendingPathComponent(".git/worktrees/fixture-adoptable/index")
        let linkedIndexBeforeOpen = try Data(contentsOf: linkedIndex)
        try await pressDesktopControl(label, app: app, pid: pid, until: deadline)
        // The prompt names the native realpath, including the /private/tmp
        // prefix that Foundation's symlink resolution normalizes back to /tmp.
        guard let canonical = realpath(adopted.path, nil) else {
            throw ProbeError("could not resolve the external checkout path")
        }
        let destination = String(cString: canonical)
        free(canonical)
        let trustPath = try await desktopControl(
            destination, role: kAXStaticTextRole, app: app, pid: pid, until: deadline, maximumWait: .seconds(16)
        )
        let trustFolder = try await desktopControl("Trust and open", role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline)
        guard CFEqual(trustPath.window, trustFolder.window) else {
            throw ProbeError("the external checkout did not request trust in its destination window")
        }
        if let keys = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_TRUST_KEYS"] {
            func trustKey(_ code: CGKeyCode) throws {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, trustFolder.window),
                      let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
                      let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false)
                else { throw ProbeError("the external checkout trust card lost keyboard focus") }
                try postAuditedKeys(down, up, pid: pid, in: window)
            }
            if keys == "decline" {
                try trustKey(36)
                _ = try await desktopControl("Open a workspace", role: kAXListRole, app: app, pid: pid,
                                             until: deadline)
                guard try unique(in: trustFolder.window, pid: pid, role: kAXButtonRole, label: "Trust and open") == nil,
                      try unique(in: trustFolder.window, pid: pid, role: kAXTextAreaRole, label: "File contents") == nil
                else { throw ProbeError("Return on the initial trust selection did not leave the checkout closed") }
                try MacOSWindowProbe.printJSON(["initialTrustReturnDeclined": true])
                return
            }
            guard keys == "open" else { throw ProbeError("unknown keyboard trust fixture \(keys)") }
            try trustKey(try layoutKeyCode(for: "2"))
            try await clock.sleep(for: .milliseconds(200))
            guard try unique(in: trustFolder.window, pid: pid, role: kAXButtonRole, label: "Trust and open") != nil
            else { throw ProbeError("a digit answered the trust question") }
            try trustKey(125)
            try trustKey(36)
        } else {
            try press(trustFolder.element, until: deadline, name: "Trust and open")
        }
        let externalEditor = try await desktopControl(
            "File contents", role: kAXTextAreaRole, app: app, pid: pid, until: deadline,
            expectedValue: String(decoding: changedNotes, as: UTF8.self)
        )
        guard CFEqual(externalEditor.window, trustFolder.window),
              try unique(in: externalEditor.window, pid: pid, role: kAXButtonRole, label: "Trust and open") == nil,
              try Data(contentsOf: linkedNotes) == changedNotes,
              try Data(contentsOf: primaryNotes) == primaryWorkingText,
              try Data(contentsOf: workspace.appendingPathComponent(".git/index")) == primaryIndexBeforeOpen,
              try Data(contentsOf: linkedIndex) == linkedIndexBeforeOpen else {
            throw ProbeError("opening the external working file changed a checkout or kept the trust prompt visible")
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("repository-open-external-working-file.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(7))), desktop: true,
            expectedLabels: ["CONTEXTMARKER", "LINKEDLIVE"], matchWords: true, absentLabels: ["WORKINGCHECK"]
        )
        try MacOSWindowProbe.printJSON(["repositoryOpenedExternalWorkingFile": true,
                                       "repositoryTrustVerifiedExternalWorkspace": true])
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_TRUST_KEYS"] == "open" {
            return
        }
        try await verifyRepositoryCommit(pid: pid, app: app, workspace: workspace,
                                         checkout: adopted, index: linkedIndex, until: deadline)
    }

    static func verifyFilesSearchGroups(pid: Int32, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(22))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        let name = "fixture-search-group.txt"
        let query = "categroupwitness"
        let contents = "\(query) first result\nunmatched line\n\(query) second result\n"
        try Data(contents.utf8).write(to: workspace.appendingPathComponent(name), options: .withoutOverwriting)

        // Find in Files belongs to the focused Files panel; it searches as you type.
        try await pressShortcut(try layoutKeyCode(for: "n"), flags: .maskCommand,
                                app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Search sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(try layoutKeyCode(for: "f"), flags: [.maskCommand, .maskShift],
                                app: app, pid: pid, until: deadline)
        try await replaceDesktopText("Search", role: kAXTextFieldRole, from: "", to: query,
                                     app: app, pid: pid, until: deadline)
        let first = try await desktopControl("\(name), line 1", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let third = try await desktopControl("\(name), line 3", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        trace("Files search showed both matching lines in the same fixture file")

        guard let group = ownedElement(first.element, kAXParentAttribute, pid: pid),
              let otherParent = ownedElement(third.element, kAXParentAttribute, pid: pid),
              CFEqual(group, otherParent),
              hasLabel(group, "\(name), 2 matches") else {
            throw ProbeError("Files search displays two matching lines without one named file group and its match count")
        }
        try MacOSWindowProbe.printJSON(["groupedFiles": 1, "matches": 2])
    }

    static func verifyFiles(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(140))
        let app = AXUIElementCreateApplication(pid)
        let original = "CATEFILEFIXTURE\n"
        let edited = "CATEFILESAVED\nGrüße 🐈\n"
        try boundMessaging(app)

        func verifyEditorText(_ expected: String) async throws {
            _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                         until: deadline, activate: true, expectedValue: expected)
        }

        func saveShortcut(_ flags: CGEventFlags, expectedText: String) async throws {
            let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app,
                                                  pid: pid, until: deadline, activate: true, expectedValue: expectedText)
            try DisplayState().requireInputSession()
            guard AXUIElementSetAttributeValue(editor.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                    == .success else {
                throw ProbeError("the file editor did not accept focus for its Save shortcut")
            }
            do {
                let _: AXUIElement = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                                        failure: "the file editor did not get focus") {
                    guard let window = focusedWindow(app, pid: pid), CFEqual(window, editor.window),
                          let current = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents"),
                          attribute(current, kAXValueAttribute) as? String == expectedText else { return nil }
                    if attribute(current, kAXFocusedAttribute) as? Bool == true { return current }
                    guard let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                          CFEqual(focused, current) else { return nil }
                    return current
                }
            } catch {
                let focusRole = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                    .flatMap { attribute($0, kAXRoleAttribute) as? String }
                trace("editor Save focus: owned global role=\(focusRole ?? "unavailable")")
                try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-save-focus.png"),
                    emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    desktop: true, expectedLabels: [])
                throw error
            }
            try postKey(try layoutKeyCode(for: "s"), flags: flags, app: app, window: editor.window, pid: pid)
        }

        func reopenEditor() async throws {
            try await showFilesTree(app: app, pid: pid, until: deadline)
            try await pressDesktopControl("fixture-note.txt", app: app, pid: pid, until: deadline)
        }

        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        // Like legacy NavigationSidebar, the explorer filters names as you type.
        try await replaceDesktopText("Filter files", role: kAXTextFieldRole, from: "", to: "fixture-folder",
                                     app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Clear search", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("fixture-note.txt", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        trace("found fixture-note.txt in the browsed folder")
        do {
            func noteShown(_ shown: Bool) async throws {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                failure: "the arrow key did not \(shown ? "expand" : "collapse") fixture-folder") {
                    guard let window = focusedWindow(app, pid: pid) else { return nil }
                    let row = try unique(in: window, pid: pid, role: kAXButtonRole, label: "fixture-note.txt")
                    return (row != nil) == shown ? true : nil
                }
            }
            // The name search revealed the folder; pressing its tree row twice
            // collapses and re-expands it and leaves the tree cursor and focus on it.
            try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
            try await noteShown(false)
            let window = try await desktopControl("fixture-folder", role: kAXButtonRole, app: app, pid: pid,
                                                  until: deadline).window
            try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
            try await noteShown(true)
            try postKey(123, app: app, window: window, pid: pid)
            try await noteShown(false)
            try postKey(124, app: app, window: window, pid: pid)
            try await noteShown(true)
            trace("Left and Right collapsed and expanded the focused tree folder")
            let pasteboard = NSPasteboard.general
            let previous = try ProbeClipboardSnapshot(pasteboard)
            try await chooseFromContextMenu("Copy Relative Path", target: "fixture-note.txt", app: app, pid: pid,
                                            until: deadline)
            let copied: (String, Int) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "Copy Relative Path did not update the native clipboard"
            ) {
                let count = pasteboard.changeCount
                guard count != previous.changeCount, let value = pasteboard.string(forType: .string),
                      pasteboard.changeCount == count else { return nil }
                return (value, count)
            }
            try previous.restore(pasteboard, after: copied.1)
            guard copied.0 == "fixture-folder/fixture-note.txt" else {
                throw ProbeError("Copy Relative Path copied \(copied.0.debugDescription)")
            }
            trace("Copy Relative Path copied the exact workspace-relative path")
            func copiedText(_ failure: String, _ choose: () async throws -> Void) async throws -> String {
                let before = try ProbeClipboardSnapshot(pasteboard)
                try await choose()
                let copied: (String, Int) = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))), failure: failure
                ) {
                    let count = pasteboard.changeCount
                    guard count != before.changeCount, let value = pasteboard.string(forType: .string),
                          pasteboard.changeCount == count else { return nil }
                    return (value, count)
                }
                try before.restore(pasteboard, after: copied.1)
                return copied.0
            }
            let rootRelative = try await copiedText("the tree menu's Copy Relative Path did not copy") {
                try await chooseFromTreeBackgroundMenu("Copy Relative Path", app: app, pid: pid, until: deadline)
            }
            guard rootRelative == "." else {
                throw ProbeError("the tree menu's Copy Relative Path copied \(rootRelative.debugDescription)")
            }
            try await chooseFromTreeBackgroundMenu("Find in Folder…", app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "Find in Folder did not focus the Files search field") {
                guard let window = focusedWindow(app, pid: pid) else { return nil }
                for label in ["Filter files", "Search"] {
                    if let field = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: label),
                       attribute(field, kAXFocusedAttribute) as? Bool == true {
                        return true
                    }
                }
                return nil
            }
            trace("the tree background menu copied \".\" and Find in Folder focused the search field")
            // A row menu lists the row's folder again, so later steps create entries there.
            let absolute = try await copiedText("Copy Path did not update the native clipboard") {
                try await chooseFromContextMenu("Copy Path", target: "fixture-note.txt", app: app, pid: pid,
                                                until: deadline)
            }
            let note = workspace.appendingPathComponent("fixture-folder/fixture-note.txt")
            guard absolute.hasPrefix("/"),
                  URL(fileURLWithPath: absolute).resolvingSymlinksInPath().path
                    == note.resolvingSymlinksInPath().path else {
                throw ProbeError("Copy Path copied \(absolute.debugDescription)")
            }
            trace("Copy Path copied the absolute path of the row")
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("files-tree-keyboard-failure.png"),
                emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw error
        }
        let browsedFolder = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
        let files = FileManager.default

        func createEntry(_ kind: String, named name: String) async throws -> URL {
            let destination = browsedFolder.appendingPathComponent(name)
            let unexpectedRoot = workspace.appendingPathComponent(name)
            guard !files.fileExists(atPath: destination.path), !files.fileExists(atPath: unexpectedRoot.path) else {
                throw ProbeError("the \(kind.lowercased()) creation fixture was already present")
            }
            try await pressDesktopControl("New \(kind)", app: app, pid: pid, until: deadline)
            try await replaceDesktopText("New \(kind.lowercased()) name", role: kAXTextFieldRole, from: "", to: name,
                                         app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Create \(kind)", app: app, pid: pid, until: deadline)
            do {
                _ = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline, activate: true)
            } catch {
                trace("Create \(kind): focused=\(focusedWindow(app, pid: pid) != nil), "
                    + "browsed entry=\(files.fileExists(atPath: destination.path)), "
                    + "workspace-root entry=\(files.fileExists(atPath: unexpectedRoot.path))")
                try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("create-entry-failure.png"),
                    emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    desktop: true, expectedLabels: [])
                throw error
            }
            guard !files.fileExists(atPath: unexpectedRoot.path) else {
                throw ProbeError("Files unexpectedly created \(name) at the workspace root")
            }
            return destination
        }

        let createdFolder = try await createEntry("Folder", named: "Created in Files")
        let folderShape = try createdFolder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
        guard folderShape.isDirectory == true, folderShape.isSymbolicLink == false else {
            throw ProbeError("Files did not create a native directory inside the browsed folder")
        }
        trace("created a native directory in the browsed folder and verified its Files row")
        // The browsed folder stays the live tree folder, so the next entry lands beside it.
        _ = try await desktopControl("fixture-note.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        let createdFile = try await createEntry("File", named: "Created in Files.txt")
        let fileShape = try createdFile.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
        guard fileShape.isRegularFile == true, fileShape.isSymbolicLink == false,
              try Data(contentsOf: createdFile).isEmpty else {
            throw ProbeError("Files did not create an empty regular file inside the browsed folder")
        }
        trace("created an empty regular file in the browsed folder and verified its Files row")

        func renameEntry(_ original: URL, to name: String) async throws -> URL {
            let originalName = original.lastPathComponent
            let target = browsedFolder.appendingPathComponent(name)
            guard !files.fileExists(atPath: target.path) else {
                throw ProbeError("the rename destination already existed in the fixture")
            }
            try await chooseFromContextMenu("Rename…", target: originalName, app: app, pid: pid,
                                            until: deadline)
            try await replaceDesktopText("New name", role: kAXTextFieldRole, from: originalName, to: name,
                                         app: app, pid: pid, until: deadline, activate: true)
            try await pressDesktopControl("Rename", app: app, pid: pid, until: deadline, activate: true)
            let row = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline)
            guard try unique(in: row.window, pid: pid, role: kAXButtonRole, label: originalName) == nil,
                  !files.fileExists(atPath: original.path) else {
                throw ProbeError("the renamed entry still appeared at its old path")
            }
            return target
        }

        let contents = Data("Retained after rename\n".utf8)
        let childName = "retained.txt"
        try contents.write(to: createdFolder.appendingPathComponent(childName), options: .withoutOverwriting)
        try contents.write(to: createdFile)
        let renamedFile = try await renameEntry(createdFile, to: "Renamed in Files.txt")
        let renamedFolder = try await renameEntry(createdFolder, to: "Renamed in Files")
        guard try Data(contentsOf: renamedFile) == contents,
              try Data(contentsOf: renamedFolder.appendingPathComponent(childName)) == contents else {
            throw ProbeError("Files rename failed to preserve contents in the browsed folder")
        }
        trace("renamed a file and folder in the browsed directory and verified retained contents")
        do {
            // Legacy Delete: a confirmation naming the entry, then a permanent removal.
            func deleteShown(_ name: String, gone: URL) async throws {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                                failure: "Delete left \(name) in Files or on disk") {
                    guard let window = focusedWindow(app, pid: pid) else { return nil }
                    let row = try unique(in: window, pid: pid, role: kAXButtonRole, label: name)
                    return row == nil && !files.fileExists(atPath: gone.path) ? true : nil
                }
            }
            let fileName = renamedFile.lastPathComponent
            try await chooseFromContextMenu("Delete", target: fileName, app: app, pid: pid, until: deadline)
            _ = try await desktopControl("Delete \"\(fileName)\"? This cannot be undone.", role: kAXStaticTextRole,
                                         app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Cancel Delete", app: app, pid: pid, until: deadline, activate: true)
            guard try Data(contentsOf: renamedFile) == contents else {
                throw ProbeError("cancelling Delete changed the file")
            }
            try await chooseFromContextMenu("Delete", target: fileName, app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Confirm Delete \(fileName)", app: app, pid: pid, until: deadline,
                                          activate: true)
            try await deleteShown(fileName, gone: renamedFile)
            trace("Delete asked for confirmation, Cancel kept the file and Confirm removed it")
            // Command-Backspace deletes the tree cursor row (pressing a folder row twice
            // expands and collapses it and leaves the cursor and focus on it).
            let folderName = renamedFolder.lastPathComponent
            try await pressDesktopControl(folderName, app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl(childName, role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try await pressDesktopControl(folderName, app: app, pid: pid, until: deadline, activate: true)
            let folderRow = try await desktopControl(folderName, role: kAXButtonRole, app: app, pid: pid,
                                                     until: deadline)
            try postKey(51, flags: .maskCommand, app: app, window: folderRow.window, pid: pid)
            _ = try await desktopControl("Delete \"\(folderName)\"? This cannot be undone.", role: kAXStaticTextRole,
                                         app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Confirm Delete \(folderName)", app: app, pid: pid, until: deadline,
                                          activate: true)
            try await deleteShown(folderName, gone: renamedFolder)
            trace("Command-Backspace deleted the cursor folder with its contents after confirmation")
            try await verifyFilesSelection(app: app, pid: pid, report: report, folder: browsedFolder,
                                           until: deadline)
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("files-delete-failure.png"),
                emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw error
        }
        let externalName = "fixture-watch-added.txt"
        let external = browsedFolder.appendingPathComponent(externalName)
        try Data("Externally created in the native workspace fixture\n".utf8)
            .write(to: external, options: .withoutOverwriting)
        _ = try await desktopControl(externalName, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        trace("the browsed directory displayed the externally created file without manual refresh")
        try await replaceDesktopText("Filter files", role: kAXTextFieldRole, from: "fixture-folder", to: "fixture-preview",
                                     app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("fixture-folder/fixture-preview.md", role: kAXButtonRole,
                                     app: app, pid: pid, until: deadline, activate: true)
        try await replaceDesktopText("Filter files", role: kAXTextFieldRole, from: "fixture-preview", to: "fixture-note",
                                     app: app, pid: pid, until: deadline, activate: true)
        let nameMatch = try await desktopControl("fixture-folder/fixture-note.txt", role: kAXButtonRole,
                                                 app: app, pid: pid, until: deadline, activate: true)
        guard try unique(in: nameMatch.window, pid: pid, role: kAXButtonRole,
                         label: "fixture-folder/fixture-preview.md") == nil else {
            throw ProbeError("the replaced name search still exposed its previous result")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-name-search.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])
        try await pressDesktopControl("fixture-folder/fixture-note.txt", app: app, pid: pid,
                                      until: deadline, activate: true)
        try await verifyEditorText(original)
        try await pressShortcut(try layoutKeyCode(for: "f"), flags: [.maskCommand, .maskShift],
                                app: app, pid: pid, until: deadline)
        try await replaceDesktopText("Search", role: kAXTextFieldRole, from: "", to: "CATEFILEFIXTURE",
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-folder/fixture-note.txt, line 1", app: app, pid: pid, until: deadline)
        try MacOSWindowProbe.printJSON(["openedNameMatchedFolder": true, "replacedNameSearch": true,
                                       "openedNameMatchedEditor": true, "openedContentMatchedLine": true,
                                       "createdWorkspaceFolder": true, "createdWorkspaceFile": true,
                                       "renamedWorkspaceFolder": true, "renamedWorkspaceFile": true,
                                       "deletedWorkspaceFile": true, "deletedWorkspaceFolder": true])

        try await verifyEditorText(original)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-open.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: original,
                                     to: edited, app: app, pid: pid, until: deadline)
        try await waitEditorShortcut("Undo", app: app, pid: pid, until: deadline)
        try await reopenEditor()
        try await verifyEditorText(edited)
        trace("reopened the edited buffer before Undo")

        try await pressEditorShortcut("Undo", app: app, pid: pid, until: deadline)
        do {
            _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                         until: deadline, activate: true, expectedValue: original)
        } catch {
            let focused = focusedWindow(app, pid: pid)
            let editor = try? focused.flatMap { try unique(in: $0, pid: pid, role: kAXTextAreaRole,
                                                            label: "File contents") }
            let value = editor.flatMap { attribute($0, kAXValueAttribute) as? String }
            trace("Undo observation: frontmost=\(NSWorkspace.shared.frontmostApplication?.processIdentifier == pid), "
                + "owned editor present=\(editor != nil), original=\(value == original), edited=\(value == edited)")
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-undo-diagnostic.png"),
                emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw error
        }
        try await reopenEditor()
        try await verifyEditorText(original)
        trace("reopened the original buffer after Undo")
        do {
            // Legacy Monaco's Control-G Go to Line: Return jumps and closes it, Escape cancels.
            let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                                  until: deadline, activate: true, expectedValue: original)
            func goToLineShown(_ shown: Bool) async throws {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                failure: "Go to Line did not \(shown ? "open" : "close")") {
                    guard let window = focusedWindow(app, pid: pid) else { return nil }
                    let field = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Go to Line")
                    return (field != nil) == shown ? true : nil
                }
            }
            guard AXUIElementSetAttributeValue(editor.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                    == .success else {
                throw ProbeError("the file editor did not accept focus for Go to Line")
            }
            try postKey(try layoutKeyCode(for: "g"), flags: .maskControl, app: app, window: editor.window, pid: pid)
            try await goToLineShown(true)
            try postKey(53, app: app, window: editor.window, pid: pid)
            try await goToLineShown(false)
            try postKey(try layoutKeyCode(for: "g"), flags: .maskControl, app: app, window: editor.window, pid: pid)
            try await goToLineShown(true)
            try postKey(try layoutKeyCode(for: "2"), app: app, window: editor.window, pid: pid)
            try postKey(36, app: app, window: editor.window, pid: pid)
            try await goToLineShown(false)
            try await verifyEditorText(original)
            trace("Control-G opened Go to Line; Escape cancelled it and Return submitted line 2")
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("go-to-line-failure.png"),
                emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw error
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-undone.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])

        try await pressEditorShortcut("Redo", app: app, pid: pid, until: deadline)
        try await verifyEditorText(edited)
        // Like legacy Monaco, Command-F opens the editor's own find panel; Replace All
        // replaces every literal match.
        func typeIntoFocus(_ character: Character) throws {
            guard let window = focusedWindow(app, pid: pid) else {
                throw ProbeError("no focused Cate window received the find text")
            }
            try postKey(try layoutKeyCode(for: Character(character.lowercased())),
                        character: character.utf16.first, flags: character.isUppercase ? .maskShift : [],
                        app: app, window: window, pid: pid)
        }
        try await pressEditorShortcut("Find", app: app, pid: pid, until: deadline)
        try await Task.sleep(for: .milliseconds(300))
        try typeIntoFocus("E")
        try await pressEditorShortcut("Replace", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Replace All", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try typeIntoFocus("X")
        try await Task.sleep(for: .milliseconds(300))
        try await pressDesktopControl("Replace All", app: app, pid: pid, until: deadline)
        // The panel matches case-insensitively by default, as Monaco does.
        try await verifyEditorText("CATXFILXSAVXD\nGrüßX 🐈\n")
        try await reopenEditor()
        try await verifyEditorText("CATXFILXSAVXD\nGrüßX 🐈\n")
        trace("reopened the file after replacing every literal match")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-replaced.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])
        try await pressEditorShortcut("Undo", app: app, pid: pid, until: deadline)
        try await verifyEditorText(edited)
        try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
        try await saveShortcut(.maskCommand, expectedText: edited)
        let savedFile = workspace.appendingPathComponent("fixture-folder/fixture-note.txt")
        let _: Bool = try await waitFor(until: deadline, failure: "Command-S did not save the exact file bytes") {
            (try? Data(contentsOf: savedFile)) == Data(edited.utf8) ? true : nil
        }
        try await verifyEditorText(edited)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-edited.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])
        // Like legacy SavePathDialog, Shift-Command-S asks for a file name; Save
        // creates missing folders and an existing name asks Replace it?.
        try await saveShortcut([.maskCommand, .maskShift], expectedText: edited)
        try await replaceDesktopText("File name", role: kAXTextFieldRole,
                                     from: "fixture-folder/fixture-note.txt", to: "fixture-folder/fixture-copy.txt",
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Save", app: app, pid: pid, until: deadline)
        let copyFile = workspace.appendingPathComponent("fixture-folder/fixture-copy.txt")
        let _: Bool = try await waitFor(until: deadline, failure: "Save As did not write the copy and close") {
            guard (try? Data(contentsOf: copyFile)) == Data(edited.utf8),
                  let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "File name") == nil
            else { return nil }
            return true
        }
        _ = try await desktopControl(copyFile.lastPathComponent, role: kAXRadioButtonRole, app: app,
                                     pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-copy.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATEFILESAVED"], matchWords: true)
        let overwriteFile = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
            .appendingPathComponent("fixture-overwrite.txt")
        let overwriteOriginal = Data("CATEOVERWRITEORIGINAL\n".utf8)
        let overwriteChanged = Data("CATEOVERWRITECHANGED\n".utf8)
        let replacePrompt = "\u{201C}fixture-folder/fixture-overwrite.txt\u{201D} already exists. Replace it?"
        func awaitNamePrompt() async throws {
            let _: AXUIElement = try await waitFor(
                until: deadline, failure: "the Save As dialog did not return to its file name"
            ) {
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Replace") == nil,
                      let save = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Save"),
                      attribute(save, kAXEnabledAttribute) as? Bool == true else { return nil }
                return save
            }
        }
        try overwriteOriginal.write(to: overwriteFile, options: .withoutOverwriting)
        try await saveShortcut([.maskCommand, .maskShift], expectedText: edited)
        try await replaceDesktopText("File name", role: kAXTextFieldRole,
                                     from: "fixture-folder/fixture-copy.txt", to: "fixture-folder/fixture-overwrite.txt",
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Save", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(replacePrompt, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Cancel", app: app, pid: pid, until: deadline)
        try await awaitNamePrompt()
        guard try Data(contentsOf: overwriteFile) == overwriteOriginal else {
            throw ProbeError("cancelled overwrite changed the destination on disk")
        }
        try await pressDesktopControl("Save", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Replace", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try overwriteChanged.write(to: overwriteFile, options: .atomic)
        try await pressDesktopControl("Replace", app: app, pid: pid, until: deadline)
        try await awaitNamePrompt()
        guard try Data(contentsOf: overwriteFile) == overwriteChanged else {
            throw ProbeError("stale overwrite changed a newer destination on disk")
        }
        try await pressDesktopControl("Save", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Replace", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "the confirmed Replace did not save and close") {
            guard (try? Data(contentsOf: overwriteFile)) == Data(edited.utf8),
                  let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "File name") == nil
            else { return nil }
            return true
        }
        _ = try await desktopControl(overwriteFile.lastPathComponent, role: kAXRadioButtonRole, app: app,
                                     pid: pid, until: deadline)
        let destinationEdit = edited + "CATEDESTINATIONEDIT\n"
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: edited, to: destinationEdit,
                                     app: app, pid: pid, until: deadline)
        try await saveShortcut(.maskCommand, expectedText: destinationEdit)
        let _: Bool = try await waitFor(until: deadline, failure: "Command-S did not save the new Editor destination") {
            (try? Data(contentsOf: overwriteFile)) == Data(destinationEdit.utf8) ? true : nil
        }
        guard try Data(contentsOf: savedFile) == Data(edited.utf8),
              try Data(contentsOf: copyFile) == Data(edited.utf8) else {
            throw ProbeError("Command-S changed an earlier file after Save As")
        }
        trace("Save As followed the destination after fresh confirmation; Command-S saved only that destination")
        try await showFilesTree(app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-preview.md", app: app, pid: pid, until: deadline)
        let markdown = "# CATEPREVIEWTITLE\n\n- CATEPREVIEWITEM\n"
        // Like Electron's editor, the Markdown preview takes the source's place.
        try await pressDesktopControl("Source", app: app, pid: pid, until: deadline)
        try await verifyEditorText(markdown)
        try await pressDesktopControl("Preview", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Source", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline)
        let rasterName = "fixture-preview.png"
        let rasterFile = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
            .appendingPathComponent(rasterName)
        try writeMarkdownRasterFixture(to: rasterFile)
        let jpegName = "fixture-preview.JPEG"
        let jpegFile = rasterFile.deletingLastPathComponent().appendingPathComponent(jpegName)
        try writeMarkdownJPEGFixture(to: jpegFile)
        let webpName = "fixture-preview.WeBp"
        let webpFile = rasterFile.deletingLastPathComponent().appendingPathComponent(webpName)
        try writeMarkdownWebPFixture(to: webpFile)
        let previewRegion = CGRect(x: 0.0, y: 0.0, width: 1.0, height: 1.0)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("markdown.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATEPREVIEWTITLE"],
                                          textRegion: previewRegion)
        let markdownDraft = "# CATEPREVIEWUPDATED\n\n- CATEPREVIEWITEM\n\n![Local raster](\(rasterName))\n\n![JPEG](\(jpegName))\n\n![WebP](\(webpName))\n"
        try await pressDesktopControl("Source", app: app, pid: pid, until: deadline)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: markdown,
                                     to: markdownDraft,
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Preview", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("markdown-updated.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATEPREVIEWUPDATED"],
                                          textRegion: previewRegion)
        try await verifyMarkdownRaster(pid: pid, report: report,
                                       until: min(deadline, clock.now.advanced(by: .seconds(8))))
        try await verifyMarkdownRasterRefresh(file: rasterFile, pid: pid, report: report, until: deadline)
        try await verifyMarkdownCopyAndScroll(draft: markdownDraft, pid: pid, report: report, until: deadline)
        try await pressDesktopControl("Source", app: app, pid: pid, until: deadline)
        try await verifyEditorText(markdownDraft)
        _ = try await desktopControl("Preview", role: kAXButtonRole, app: app, pid: pid, until: deadline)

        _ = try await desktopControl("Save As", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await showFilesTree(app: app, pid: pid, until: deadline)
        try await verifyStandaloneImages(png: rasterFile, jpeg: jpegFile, webp: webpFile,
                                         pid: pid, report: report, until: deadline)
        let mergeName = "fixture-merge.txt"
        let mergeFile = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
            .appendingPathComponent(mergeName)
        let mergeBase = "CATEBASEONE\nCATESEPARATOR\nCATEBASETWO\n"
        let mergeDraft = "CATELOCALONE\nCATESEPARATOR\nCATEBASETWO\n"
        let mergeDisk = "CATEBASEONE\nCATESEPARATOR\nCATEEXTERNALTWO\n"
        let mergeResult = "CATELOCALONE\nCATESEPARATOR\nCATEEXTERNALTWO\n"
        try Data(mergeBase.utf8).write(to: mergeFile, options: .withoutOverwriting)
        try await pressDesktopControl(mergeName, app: app, pid: pid, until: deadline)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: mergeBase,
                                     to: mergeDraft, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Save As", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try Data(mergeDisk.utf8).write(to: mergeFile, options: .atomic)
        try await pressDesktopControl("Keep both", app: app, pid: pid, until: deadline)
        try await verifyEditorText(mergeResult)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-merged.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATELOCALONE", "CATEEXTERNALTWO"],
                                          matchWords: true)
        guard try Data(contentsOf: mergeFile) == Data(mergeDisk.utf8) else {
            throw ProbeError("merging the draft changed the fixture on disk")
        }
        trace("merged disjoint local and external edits while preserving the disk version")

        try FileManager.default.removeItem(at: mergeFile)
        _ = try await desktopControl("Save to restore", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await verifyEditorText(mergeResult)
        guard !FileManager.default.fileExists(atPath: mergeFile.path) else {
            throw ProbeError("the editor recreated the missing file without a request")
        }
        try await pressDesktopControl("Save to restore", app: app, pid: pid, until: deadline)
        let recreated: Data = try await waitFor(until: deadline, failure: "the missing file was not recreated") {
            guard FileManager.default.fileExists(atPath: mergeFile.path) else { return nil }
            let bytes = try Data(contentsOf: mergeFile)
            guard bytes == Data(mergeResult.utf8) else {
                throw ProbeError("recreation wrote different bytes from the visible draft")
            }
            return bytes
        }
        try recreated.write(to: report.appendingPathComponent("file-recreated.txt"), options: .withoutOverwriting)
        _ = try await desktopControl("Save As", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await verifyEditorText(mergeResult)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-recreated.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATELOCALONE", "CATEEXTERNALTWO"],
                                          matchWords: true)
        trace("recreated the externally removed file with the exact visible draft after an explicit request")

        // A saved draft no longer offers Save.
        try await waitEditorShortcut("Save", available: false, app: app, pid: pid, until: deadline)
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        // Collapse the browsed folder so the next check expands it again.
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline, activate: true)
        let _: Bool = try await waitFor(until: deadline, failure: "the browsed folder did not collapse") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            return try unique(in: window, pid: pid, role: kAXButtonRole, label: "fixture-note.txt") == nil
                ? true : nil
        }
        // Legacy "Open in Integrated Terminal" adds a terminal panel to the workspace.
        func panelRows() throws -> Int? {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            var pending = [window]
            var visited = 0
            var rows = 0
            while let element = pending.popLast() {
                visited += 1
                guard visited < 4096 else { throw ProbeError("the sidebar Accessibility tree was too large") }
                if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                   [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: {
                       (attribute(element, $0) as? String)?.hasPrefix("Reveal ") == true
                   }) {
                    rows += 1
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return rows
        }
        let panelsBefore: Int = try await waitFor(until: deadline, failure: "the sidebar panel rows were unavailable") {
            try panelRows()
        }
        try await chooseFromTreeBackgroundMenu("Open in Integrated Terminal", app: app, pid: pid, until: deadline)
        // A canvas with nodes places the new terminal through the legacy picker.
        let terminalSpot = "Create new terminal at position 1"
        if (try? await desktopControl(terminalSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                      maximumWait: .seconds(3))) != nil {
            try await pressDesktopControl(terminalSpot, app: app, pid: pid, until: deadline)
        }
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "Open in Integrated Terminal did not add a terminal panel") {
            try panelRows() == panelsBefore + 1 ? true : nil
        }
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        trace("Open in Integrated Terminal added one terminal panel")
        // Legacy "Open on Canvas": the row's file opens in a new Files panel.
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline, activate: true)
        try await chooseFromContextMenu("Open on Canvas", target: "fixture-note.txt", app: app, pid: pid,
                                        until: deadline)
        let filesSpot = "Create new files at position 1"
        if (try? await desktopControl(filesSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                      maximumWait: .seconds(3))) != nil {
            try await pressDesktopControl(filesSpot, app: app, pid: pid, until: deadline)
        }
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "Open on Canvas did not add a Files panel") {
            try panelRows() == panelsBefore + 2 ? true : nil
        }
        // The new panel mounts the file once the runtime confirms it.
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, maximumWait: .seconds(10))
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("files-open-on-canvas.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                          desktop: true, expectedLabels: [])
        trace("Open on Canvas opened the row's file in a new Files panel")
        try await verifyFilesRowTerminalDrop(app: app, pid: pid, report: report, workspace: workspace,
                                             until: deadline)
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FILES_SEARCH_TERMINAL_DROP"] == "1" {
            return
        }
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        // Legacy "Open N Files on Canvas": a selection of files opens side by
        // side from the view centre, without the placement picker.
        let sideBySide = ["canvas-side-a.txt", "canvas-side-b.txt"]
        let browsed = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
        for name in sideBySide {
            try Data("CATESIDEBYSIDE\n".utf8).write(to: browsed.appendingPathComponent(name),
                                                    options: .withoutOverwriting)
        }
        if (try? await desktopControl(sideBySide[0], role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                      maximumWait: .seconds(3))) == nil {
            try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline, activate: true)
        }
        // A plain click opens the first file, which drops the tree and its
        // earlier selection; the Files sidebar toggle brings a fresh tree back.
        try await clickFilesRow(sideBySide[0], flags: [], app: app, pid: pid, until: deadline)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, maximumWait: .seconds(10))
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        for name in sideBySide {
            try await clickFilesRow(name, flags: .maskCommand, app: app, pid: pid, until: deadline)
        }
        try await chooseFromContextMenu("Open 2 Files on Canvas", target: sideBySide[1], app: app, pid: pid,
                                        until: deadline)
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "Open 2 Files on Canvas did not add two titled Files panels") {
            guard try panelRows() == panelsBefore + 4, let window = focusedWindow(app, pid: pid) else { return nil }
            for name in sideBySide where try unique(in: window, pid: pid, role: kAXButtonRole,
                                                    label: "Reveal \(name)") == nil {
                return nil
            }
            return true
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("files-open-two-on-canvas.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                          desktop: true, expectedLabels: [])
        trace("Open 2 Files on Canvas opened both selected files")
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
    }

    static func verifyMultiEditorClose(pid: Int32, workspace: URL, report: URL, undo: Bool) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(67))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let window = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true).window
        let names = ["close-first.txt", "close-second.txt"]
        func original(_ name: String) -> String { "original \(name)\n" }
        func draft(_ name: String) -> String { "unsaved \(name)\n" }
        for name in names {
            try Data(original(name).utf8).write(to: workspace.appendingPathComponent(name), options: .withoutOverwriting)
        }

        for name in names {
            try await addFilesPanel(app: app, pid: pid, until: deadline)
            try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
            let idle: (panel: AXUIElement, toggle: AXUIElement) = try await waitFor(
                until: deadline, failure: "the new empty Files panel did not mount"
            ) {
                try filesPanels(in: window, pid: pid).first { try !showsFile($0.panel, pid: pid) }
            }
            if try !showsFilesTree(idle.panel, pid: pid) {
                try press(idle.toggle, until: deadline, name: "Open the empty panel's Files sidebar")
            }
            let file: AXUIElement = try await waitFor(until: deadline, failure: "the new Files panel did not list \(name)") {
                try unique(in: idle.panel, pid: pid, role: kAXButtonRole, label: name)
            }
            try press(file, until: deadline, name: name)
            let input: AXUIElement = try await waitFor(until: deadline, failure: "\(name) did not open in an Editor") {
                try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                           expectedValue: original(name))
            }
            guard AXUIElementSetAttributeValue(input, kAXValueAttribute as CFString, draft(name) as CFString) == .success
            else { throw ProbeError("the Editor rejected the draft for \(name)") }
        }

        func waitForEditors(holding text: (String) -> String) async throws {
            let _: Bool = try await waitFor(until: deadline, failure: "both Editors did not show their expected text") {
                try names.allSatisfy {
                    try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                               expectedValue: text($0)) != nil
                } ? true : nil
            }
        }
        try await waitForEditors(holding: draft)
        struct Runtime: Decodable { let socket: String }
        let ready = try JSONDecoder().decode(Runtime.self, from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")
        struct Snapshot: Decodable {
            struct Document: Decodable {
                struct Panel: Decodable { let kind: String }
                let panels: [String: Panel]
            }
            let document: Document
        }
        func editorIDs() throws -> Set<String> {
            let panels = try JSONDecoder().decode(Snapshot.self, from: Data(contentsOf: documentURL)).document.panels
            return Set(panels.filter { $0.value.kind == "editor" }.keys)
        }
        let before = try editorIDs()
        guard before.count == 2 else { throw ProbeError("the fixture did not persist two Editor panels") }

        let canvas = try await desktopControl("Fixture Canvas", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        guard CFEqual(canvas.window, window),
              let close = try unique(in: canvas.element, pid: pid, role: kAXButtonRole, label: "Close panel")
        else { throw ProbeError("the fixture Canvas did not expose its close button") }
        try press(close, until: deadline, name: "Close the fixture Canvas")
        let confirm: AXUIElement = try await waitFor(until: deadline, failure: "the Canvas did not ask before closing") {
            guard let dialog = messageDialog(in: window, pid: pid, titled: "Close this canvas?", offering: ["Close", "Cancel"])
            else { return nil }
            return try unique(in: dialog, pid: pid, role: kAXButtonRole, label: "Close")
        }
        try press(confirm, until: deadline, name: "Close this canvas")

        var asked: Set<String> = []
        for answer in ["Don't Save", undo ? "Don't Save" : "Cancel"] {
            let question: (String, AXUIElement) = try await waitFor(
                until: deadline, failure: "closing the Canvas did not ask about both unsaved files"
            ) {
                for name in names where !asked.contains(name) {
                    if let dialog = messageDialog(in: window, pid: pid, titled: "Save changes to \(name)?",
                                                  offering: ["Save", "Don't Save", "Cancel"]),
                       let button = try unique(in: dialog, pid: pid, role: kAXButtonRole, label: answer) {
                        return (name, button)
                    }
                }
                return nil
            }
            asked.insert(question.0)
            try press(question.1, until: deadline, name: "\(answer) for \(question.0)")
        }
        if undo {
            let _: Bool = try await waitFor(until: deadline, failure: "both Editors did not close") {
                try editorIDs().isDisjoint(with: before) ? true : nil
            }
            try await pressShortcut(try layoutKeyCode(for: "z"), app: app, pid: pid, until: deadline)
            try await waitForEditors(holding: original)
        } else {
            try await waitForEditors(holding: draft)
        }
        guard try editorIDs() == before,
              try names.allSatisfy({ try Data(contentsOf: workspace.appendingPathComponent($0)) == Data(original($0).utf8) })
        else { throw ProbeError("the close flow lost an Editor or changed an original file") }
        try MacOSWindowProbe.printJSON(["twoEditors": true, "undoRestoredBoth": undo, "cancelPreservedBothDrafts": !undo])
    }

    static func verifyEditorCloseChoices(pid: Int32, workspace: URL) async throws {
        let filesMenu = ProcessInfo.processInfo.environment["CATE_NATIVE_FILES_ROW_MENU"]
        if filesMenu == "keyboard" {
            try await verifyFilesRowMenuKeys(pid: pid)
            return
        }
        if filesMenu == "1" {
            try await verifyFilesRowActions(pid: pid, workspace: workspace)
            return
        }
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(42))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let name = "fixture-editor-close.txt"
        let file = workspace.appendingPathComponent(name)
        let original = "CATECLOSEORIGINAL\n"
        let draft = "CATECLOSEDRAFT\n"
        let keys = ProcessInfo.processInfo.environment["CATE_NATIVE_EDITOR_CLOSE_KEYS"]
        let typingAfterSave = keys == "focused-save-then-type"
        let immediateSave = keys == "clicked-save-immediate" || keys == "focused-save-immediate" || typingAfterSave
        let suffix = typingAfterSave ? "later" : ""
        try Data(original.utf8).write(to: file, options: .withoutOverwriting)

        func openEditor(expected: String = original) async throws -> AXUIElement {
            try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
            let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                                  until: deadline, expectedValue: expected)
            return editor.window
        }

        func editDraft(in window: AXUIElement) async throws {
            guard let keys else {
                try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: original, to: draft,
                                             app: app, pid: pid, until: deadline, activate: true)
                return
            }
            guard ["tagged", "untagged", "clicked", "clicked-save"].contains(keys) || immediateSave,
                  let editor = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                                          expectedValue: original)
            else { throw ProbeError("the mounted Editor did not accept the focus request for the typing comparison") }
            if keys == "clicked" || keys == "clicked-save" || keys == "clicked-save-immediate" {
                guard let frame = screenBounds(editor), !frame.isEmpty,
                      let owned = ownedWindowIDs(pid: pid).first else {
                    throw ProbeError("the mounted Editor did not expose a click target")
                }
                let point = CGPoint(x: frame.minX + min(32, frame.width / 2),
                                    y: frame.minY + min(12, frame.height / 2))
                let system = AXUIElementCreateSystemWide()
                try boundMessaging(system)
                var hit: AXUIElement?
                guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success
                else { throw ProbeError("the mounted Editor had no Accessibility hit target") }
                for _ in 0..<12 {
                    if let target = hit, CFEqual(target, editor) { break }
                    hit = hit.flatMap { ownedElement($0, kAXParentAttribute, pid: pid) }
                }
                guard let hit, CFEqual(hit, editor) else {
                    throw ProbeError("the click did not hit the mounted Editor")
                }
                for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
                    try DisplayState().requireInputSession()
                    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                          focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                          windowAt(point) == owned,
                          let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                              mouseCursorPosition: point, mouseButton: .left) else {
                        throw ProbeError("the Editor click target lost its owned window")
                    }
                    event.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
                    event.setIntegerValueField(.mouseEventClickState, value: 1)
                    event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(owned))
                    event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(owned))
                    try auditInputFocus("Editor click", pid: pid, expectedWindow: window)
                    event.post(tap: .cghidEventTap)
                    if kind == .mouseMoved {
                        try await clock.sleep(for: .milliseconds(60))
                    }
                }
            } else {
                guard AXUIElementSetAttributeValue(editor, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success
                else { throw ProbeError("the mounted Editor rejected the Accessibility focus request") }
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(6))), failure: "the mounted Editor did not take keyboard focus"
                ) {
                    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                          focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                          let live = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                                                expectedValue: original) else { return nil }
                    let exact = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                        .map { CFEqual($0, live) } == true
                    let locallyFocused = attribute(live, kAXFocusedAttribute) as? Bool == true
                    return exact || (!immediateSave && locallyFocused) ? true : nil
                }
            }
            try postKey(try layoutKeyCode(for: "a"), flags: .maskCommand, app: app, window: window, pid: pid)
            for character in draft.dropLast() {
                let code = try layoutKeyCode(for: Character(character.lowercased()))
                try postKey(code, character: character.utf16.first, flags: .maskShift, app: app, window: window, pid: pid)
            }
            if immediateSave {
                let save = try layoutKeyCode(for: "s")
                let laterKeys = try printableKeyEvents(suffix)
                try DisplayState().requireInputSession()
                try auditInputFocus("Return and immediate Command-S", pid: pid, expectedWindow: window)
                guard let actual = focusedWindow(app, pid: pid), CFEqual(actual, window),
                      let returnDown = CGEvent(keyboardEventSource: nil, virtualKey: 36, keyDown: true),
                      let returnUp = CGEvent(keyboardEventSource: nil, virtualKey: 36, keyDown: false),
                      let saveDown = CGEvent(keyboardEventSource: nil, virtualKey: save, keyDown: true),
                      let saveUp = CGEvent(keyboardEventSource: nil, virtualKey: save, keyDown: false)
                else { throw ProbeError("could not prepare Return and Command-S for the owned Editor window") }
                var newline: UInt16 = 0x0d
                returnDown.keyboardSetUnicodeString(stringLength: 1, unicodeString: &newline)
                returnDown.flags = []
                returnUp.flags = []
                saveDown.flags = .maskCommand
                saveUp.flags = .maskCommand
                for event in [returnDown, returnUp, saveDown, saveUp] {
                    event.setIntegerValueField(.eventSourceUserData, value: 0x43415445323637)
                }
                returnDown.postToPid(pid)
                // Post both events before reading AX or waiting for the draft.
                let started = clock.now
                returnUp.postToPid(pid)
                saveDown.postToPid(pid)
                let dispatchTime = started.duration(to: clock.now).components
                saveUp.postToPid(pid)
                for event in laterKeys { event.postToPid(pid) }
                let milliseconds = Double(dispatchTime.seconds) * 1_000 + Double(dispatchTime.attoseconds) / 1e15
                trace("Immediate Editor save posted Return-up and Command-S-down in \(String(format: "%.3f", milliseconds)) ms")
                if typingAfterSave { trace("posted the later text without reading AX after Command-S") }
            } else {
                try postKey(36, character: 0x0d, app: app, window: window, pid: pid)
            }
            _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                         until: deadline, expectedValue: draft + suffix, maximumWait: .seconds(6))
            trace("Editor accepted the exact draft through \(keys) key events")
        }

        func waitClosed(_ window: AXUIElement) async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                            failure: "the requested Editor did not close in the owned window") {
                guard let current = focusedWindow(app, pid: pid), CFEqual(current, window),
                      try unique(in: current, pid: pid, role: kAXTextAreaRole, label: "File contents") == nil,
                      try unique(in: current, pid: pid, role: kAXButtonRole, label: "Don't Save") == nil
                else { return nil }
                return true
            }
        }

        func answerClose(_ label: String, in window: AXUIElement) async throws {
            let button: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the dirty Editor did not ask Save, Don't Save or Cancel"
            ) {
                guard let dialog = messageDialog(in: window, pid: pid,
                                                 offering: ["Save", "Don't Save", "Cancel"]) else { return nil }
                return try unique(in: dialog, pid: pid, role: kAXButtonRole, label: label)
            }
            try press(button, until: deadline, name: label)
        }

        if let focusCheck = ProcessInfo.processInfo.environment["CATE_NATIVE_EDITOR_AX_REACTIVATION"] {
            guard (keys == "clicked" && ["compare", "verify-initial"].contains(focusCheck))
                    || (keys == "untagged" && focusCheck == "verify-initial") else {
                throw ProbeError("the Editor focus diagnostic needs a focus method and a valid check mode")
            }
            let window = try await openEditor()
            try await editDraft(in: window)

            struct Focus: Encodable {
                let role: String
                let editor: Bool
            }
            struct Comparison: Encodable {
                let before: Focus
                let after: Focus
                let confirmedFocusChange: Bool
            }
            func readFocus() throws -> Focus {
                try DisplayState().requireInputSession()
                try auditInputFocus("Read Editor AX focus", pid: pid, expectedWindow: window)
                guard let editor = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                                              expectedValue: draft) else {
                    throw ProbeError("the Editor no longer held the draft typed by the diagnostic")
                }
                let focus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                return Focus(role: focus.flatMap { attribute($0, kAXRoleAttribute) as? String } ?? "<none>",
                             editor: focus.map { CFEqual($0, editor) } ?? false)
            }

            let before = try readFocus()
            trace("Editor focus before switching apps: \(before.role), exact Editor \(before.editor)")
            if focusCheck == "verify-initial" {
                guard before.editor else { throw ProbeError("the initial AX focus did not identify the Editor") }
                try MacOSWindowProbe.printJSON(before)
                return
            }

            guard let switcherPath = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_AX_SWITCHER"],
                  switcherPath.hasPrefix("/"), switcherPath.hasSuffix(".app"),
                  let cate = NSRunningApplication(processIdentifier: pid) else {
                throw ProbeError("the comparison requires its isolated focus switcher bundle")
            }
            // Launch the private switcher without sending input to another app.
            let config = NSWorkspace.OpenConfiguration()
            config.activates = true
            config.createsNewApplicationInstance = true
            let switcher = try await NSWorkspace.shared.openApplication(
                at: URL(fileURLWithPath: switcherPath, isDirectory: true), configuration: config
            )
            defer { _ = switcher.terminate() }
            let comparisonDeadline = min(deadline, clock.now.advanced(by: .seconds(10)))
            let _: Bool = try await waitFor(until: comparisonDeadline, failure: "the private switcher did not become frontmost") {
                try DisplayState().requireInputSession()
                return NSWorkspace.shared.frontmostApplication?.processIdentifier == switcher.processIdentifier ? true : nil
            }
            trace("the private switcher became frontmost")
            guard cate.activate() else {
                throw ProbeError("the fixture app could not be reactivated")
            }
            let _: Bool = try await waitFor(until: comparisonDeadline, failure: "Cate's original window did not regain focus") {
                try DisplayState().requireInputSession()
                return NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
                    && focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true ? true : nil
            }
            let after = try readFocus()
            trace("Editor focus after switching back: \(after.role), exact Editor \(after.editor)")
            try MacOSWindowProbe.printJSON(Comparison(
                before: before, after: after,
                confirmedFocusChange: before.role == kAXWindowRole && !before.editor && after.editor
            ))
            return
        }

        if keys == "clicked-save" || immediateSave {
            let window = try await openEditor()
            if immediateSave, try Data(contentsOf: file) != Data(original.utf8) {
                throw ProbeError("the Editor's fixture file changed before typing")
            }
            try await editDraft(in: window)
            if !immediateSave {
                guard try Data(contentsOf: file) == Data(original.utf8) else {
                    throw ProbeError("the Editor wrote the draft before Command-S")
                }
                try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
                try postKey(try layoutKeyCode(for: "s"), flags: .maskCommand, app: app, window: window, pid: pid)
            }
            let _: Bool = try await waitFor(until: deadline, failure: "Command-S did not write the typed draft") {
                let bytes = try Data(contentsOf: file)
                if typingAfterSave, bytes == Data((draft + suffix).utf8) {
                    throw ProbeError("the first Command-S saved text typed after the key press")
                }
                return bytes == Data(draft.utf8) ? true : nil
            }
            if typingAfterSave {
                try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
                guard try Data(contentsOf: file) == Data(draft.utf8) else {
                    throw ProbeError("the later Editor text no longer remained unsaved")
                }
                trace("the first Command-S wrote its exact draft and left the later text unsaved")
                try postKey(try layoutKeyCode(for: "s"), flags: .maskCommand, app: app, window: window, pid: pid)
                let _: Bool = try await waitFor(until: deadline, failure: "the second Command-S did not write the later text") {
                    try Data(contentsOf: file) == Data((draft + suffix).utf8) ? true : nil
                }
                try MacOSWindowProbe.printJSON(["firstSaveKeptLaterTextUnsaved": true, "secondSaveWroteLaterText": true])
                return
            }
            var result = ["commandSSavedExactDraft": true]
            if keys == "focused-save-immediate" {
                result["keyboardInputVerified"] = true
            } else {
                result["clickToType"] = true
            }
            if immediateSave { result["commandSPostedImmediately"] = true }
            try MacOSWindowProbe.printJSON(result)
            return
        }

        let clean = try await openEditor()
        try postKey(13, flags: .maskCommand, app: app, window: clean, pid: pid)
        try await waitClosed(clean)
        trace("Command-W closed the clean Editor directly")

        let dirty = try await openEditor()
        try await editDraft(in: dirty)
        try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
        try postKey(13, flags: .maskCommand, app: app, window: dirty, pid: pid)
        try await answerClose("Cancel", in: dirty)
        let retained = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                                until: deadline, expectedValue: draft)
        guard CFEqual(retained.window, dirty), try Data(contentsOf: file) == Data(original.utf8) else {
            throw ProbeError("cancelling Editor close lost its draft or changed the file")
        }
        trace("Cancel kept the original Editor, unsaved draft and disk bytes")

        try postKey(13, flags: .maskCommand, app: app, window: dirty, pid: pid)
        try await answerClose("Don't Save", in: dirty)
        try await waitClosed(dirty)
        let reopened = try await openEditor()
        guard try Data(contentsOf: file) == Data(original.utf8) else {
            throw ProbeError("closing with Don't Save changed the file")
        }
        trace("Don't Save closed the dirty Editor and reopened the original file bytes")

        try await editDraft(in: reopened)
        try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
        try postKey(13, flags: .maskCommand, app: app, window: reopened, pid: pid)
        try await answerClose("Save", in: reopened)
        try await waitClosed(reopened)
        guard try Data(contentsOf: file) == Data(draft.utf8) else {
            throw ProbeError("the Editor closed before Save wrote the draft")
        }
        let saved = try await openEditor(expected: draft)
        trace("Save wrote the draft and closed the Editor")

        let pasteboard = NSPasteboard.general
        for (command, expected) in [("Copy Path", file.resolvingSymlinksInPath().path),
                                    ("Copy Relative Path", name)] {
            let previous = try ProbeClipboardSnapshot(pasteboard)
            // Opening a file inline keeps the Files panel's original tab title.
            let tab = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app, pid: pid,
                                               until: deadline, activate: true)
            guard CFEqual(tab.window, saved) else {
                throw ProbeError("the Editor tab moved to another window")
            }
            try await chooseFromContextMenu(command, on: tab, app: app, pid: pid, until: deadline)
            let copied: (String, Int) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the Editor tab did not copy a path"
            ) {
                let count = pasteboard.changeCount
                guard count != previous.changeCount,
                      let value = pasteboard.string(forType: .string), pasteboard.changeCount == count
                else { return nil }
                return (value, count)
            }
            try previous.restore(pasteboard, after: copied.1)
            let actual = copied.0.hasPrefix("/")
                ? URL(fileURLWithPath: copied.0).resolvingSymlinksInPath().path
                : copied.0
            guard actual == expected else { throw ProbeError("the Editor tab copied the wrong path") }
            trace("the Editor tab's \(command) copied the exact path")
        }
    }

    private static func verifyFilesRowMenuKeys(pid: Int32) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        guard let dock = appShellMenuItem("Window", "Move Panel into Dock", app: app) else {
            throw ProbeError("Window did not offer to dock the Files panel")
        }
        try press(dock, until: deadline, name: "Window > Move Panel into Dock")
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(5))),
            failure: "the Files panel did not mount in the main window's tab bar"
        ) {
            guard let window = focusedWindow(app, pid: pid),
                  let canvas = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "Fixture Canvas"),
                  let tabs = ownedElement(canvas, kAXParentAttribute, pid: pid) else { return nil }
            return try unique(in: tabs, pid: pid, role: kAXRadioButtonRole, label: "Untitled") != nil ? true : nil
        }
        let folder = try await desktopControl("fixture-folder", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline)
        let fileName = "fixture-note.txt"
        if try unique(in: folder.window, pid: pid, role: kAXButtonRole, label: fileName) == nil {
            try press(folder.element, until: deadline, name: "expand fixture-folder")
        }

        for (rowName, first, second) in [
            ("fixture-folder", "New File…", "New Folder…"),
            (fileName, "Open", "Open on Canvas"),
        ] {
            let row = try await desktopControl(rowName, role: kAXButtonRole, app: app, pid: pid, until: deadline)
            guard let bounds = screenBounds(row.element), CFEqual(row.window, folder.window) else {
                throw ProbeError("Files row \(rowName) was outside the fixture window")
            }
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            let points = [0.12, 0.25, 0.5].map { CGPoint(x: bounds.minX + $0 * bounds.width, y: bounds.midY) }
            guard let point = points.first(where: { point in
                var raw: AXUIElement?
                guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &raw) == .success
                else { return false }
                var hit = raw
                for _ in 0..<4 {
                    guard let node = hit, owns(node, pid: pid) else { break }
                    if CFEqual(node, row.element) { return true }
                    hit = ownedElement(node, kAXParentAttribute, pid: pid)
                }
                return false
            }) else { throw ProbeError("no point on \(rowName) hit the native Files row") }
            try await postContextMenuClick(on: row, at: point, app: app, pid: pid)
            let menuName = "\(rowName) Menu"
            let _: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the verified Files row did not open \(menuName)"
            ) {
                if try unique(in: row.window, pid: pid, role: kAXMenuRole, label: "Files Menu") != nil {
                    throw ProbeError("right-clicking the verified \(rowName) row opened the background Files Menu")
                }
                return try unique(in: row.window, pid: pid, role: kAXMenuRole, label: menuName)
            }
            _ = try await desktopControl(first, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            for (key, label): (CGKeyCode, String) in [(125, first), (125, second), (126, first)] {
                try await pressShortcut(key, flags: [], app: app, pid: pid, until: deadline)
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    failure: "keyboard navigation did not focus \(label) in \(menuName)"
                ) {
                    guard let menu = try unique(in: row.window, pid: pid, role: kAXMenuRole, label: menuName),
                          let item = try unique(in: menu, pid: pid, role: kAXMenuItemRole, label: label),
                          let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid) else { return nil }
                    return CFEqual(focused, item) ? true : nil
                }
            }
            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "Escape did not dismiss \(menuName)"
            ) {
                try unique(in: row.window, pid: pid, role: kAXMenuRole, label: menuName) == nil ? true : nil
            }
            trace("\(menuName) handled Down, Down, Up and Escape")
        }
        try MacOSWindowProbe.printJSON(["filesFolderMenuKeyboard": true, "filesFileMenuKeyboard": true])
    }

    private static func verifyFilesRowActions(pid: Int32, workspace: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(42))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        let nested = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
        let note = nested.appendingPathComponent("fixture-note.txt")
        let folderName = "row-created-folder"
        let fileName = "row-created-file.txt"

        func createFromRow(_ kind: String, row: String, name: String) async throws {
            try await chooseFromContextMenu("New \(kind)…", target: row, app: app, pid: pid, until: deadline)
            try await replaceDesktopText("New \(kind.lowercased()) name", role: kAXTextFieldRole,
                                         from: "", to: name, app: app, pid: pid, until: deadline, activate: true)
            try await pressDesktopControl("Create \(kind)", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            guard !FileManager.default.fileExists(atPath: workspace.appendingPathComponent(name).path) else {
                throw ProbeError("the Files row created \(name) at the workspace root")
            }
        }

        try await createFromRow("Folder", row: "fixture-folder", name: folderName)
        let newFolder = nested.appendingPathComponent(folderName)
        guard try newFolder.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
            throw ProbeError("the Files folder row did not create its child folder")
        }
        try await createFromRow("File", row: note.lastPathComponent, name: fileName)
        guard try Data(contentsOf: nested.appendingPathComponent(fileName)).isEmpty else {
            throw ProbeError("the Files file row did not create an empty sibling file")
        }
        trace("the Files folder and file menus created entries in the expected nested directory")

        try await chooseFromContextMenu("Open", target: note.lastPathComponent, app: app, pid: pid, until: deadline)
        let canvasTab = try await desktopControl("Fixture Canvas", role: kAXRadioButtonRole,
                                                 app: app, pid: pid, until: deadline, activate: true)
        let noteTab = try await desktopControl(note.lastPathComponent, role: kAXRadioButtonRole,
                                               app: app, pid: pid, until: deadline, activate: true)
        guard let canvasBar = ownedElement(canvasTab.element, kAXParentAttribute, pid: pid),
              let noteBar = ownedElement(noteTab.element, kAXParentAttribute, pid: pid),
              CFEqual(canvasBar, noteBar), attribute(noteBar, kAXRoleAttribute) as? String == kAXTabGroupRole
        else { throw ProbeError("the Files row did not open the file in the window dock beside the canvas") }
        let expected = try String(contentsOf: note, encoding: .utf8)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, activate: true, expectedValue: expected)
        trace("the Files row opened the exact file as a dock tab beside the canvas")
    }

    static func verifyEditorConflicts(pid: Int32, report: URL, workspace: URL, peerHarness: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(68))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        let browsedFolder = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
        let conflictName = "fixture-conflict.txt"
        let conflictFile = browsedFolder.appendingPathComponent(conflictName)
        let conflictBase = "CATECONFLICTBASE\n"
        let reloadDraft = "CATERELOADDRAFT\n"
        let reloadDisk = "CATERELOADDISK\nGrüße 🐈\n"
        let keepDraft = "CATEKEEPDRAFT\nUne ligne 🐈\n"
        let keepDisk = "CATEKEEPDISK\n別の内容\n"

        func resolveDiskConflict(action: String, base: String, draft: String, disk: String,
                                 expectedEditorText: String) async throws {
            try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: base, to: draft,
                                         app: app, pid: pid, until: deadline, activate: true)
            try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
            guard try Data(contentsOf: conflictFile) == Data(base.utf8) else {
                throw ProbeError("typing the conflict draft changed the file before an explicit save")
            }
            try Data(disk.utf8).write(to: conflictFile, options: .atomic)

            let control: (window: AXUIElement, element: AXUIElement)
            do {
                control = try await desktopControl(action, role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline, activate: true)
            } catch {
                try? await MacOSWindowProbe.capture(pid: pid,
                    to: report.appendingPathComponent("file-conflict-action-missing.png"), emitSummary: false,
                    until: min(deadline, clock.now.advanced(by: .seconds(3))), desktop: true, expectedLabels: [])
                throw error
            }
            let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                                  until: deadline, expectedValue: draft)
            let sibling = try await desktopControl(action == "Reload" ? "Keep mine" : "Reload",
                                                   role: kAXButtonRole, app: app, pid: pid, until: deadline)
            guard CFEqual(sibling.window, control.window), CFEqual(control.window, editor.window),
                  try Data(contentsOf: conflictFile) == Data(disk.utf8) else {
                throw ProbeError("\(action) lost the displayed disk conflict before it could act")
            }
            try press(control.element, until: deadline, name: action)

            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                            failure: "\(action) did not settle the displayed conflict") {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, editor.window),
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Reload") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Keep mine") == nil,
                      let current = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents"),
                      attribute(current, kAXValueAttribute) as? String == expectedEditorText else { return nil }
                return true
            }
            guard try Data(contentsOf: conflictFile) == Data(disk.utf8) else {
                throw ProbeError("\(action) changed the externally replaced file without an explicit save")
            }
        }

        try Data(conflictBase.utf8).write(to: conflictFile, options: .withoutOverwriting)
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(conflictName, app: app, pid: pid, until: deadline)
        try await resolveDiskConflict(action: "Reload", base: conflictBase, draft: reloadDraft,
                                      disk: reloadDisk, expectedEditorText: reloadDisk)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-conflict-reload.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATERELOADDISK"],
                                          matchWords: true, absentLabels: ["CATERELOADDRAFT"])
        trace("Reload installed the observed external bytes and discarded only the unsaved draft")

        try await resolveDiskConflict(action: "Keep mine", base: reloadDisk, draft: keepDraft,
                                      disk: keepDisk, expectedEditorText: keepDraft)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-conflict-keep-draft.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATEKEEPDRAFT"],
                                          matchWords: true, absentLabels: ["CATEKEEPDISK"])
        guard try Data(contentsOf: conflictFile) == Data(keepDisk.utf8) else {
            throw ProbeError("Keep mine published the draft before Save")
        }
        try await pressEditorShortcut("Save", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "Save did not publish the exact retained draft") {
            try Data(contentsOf: conflictFile) == Data(keepDraft.utf8) ? true : nil
        }
        try await showFilesTree(app: app, pid: pid, until: deadline)
        try await pressDesktopControl(conflictName, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, expectedValue: keepDraft)
        trace("Keep mine preserved the draft and left the external file on disk until explicit Save")

        let sharedName = "fixture-shared-draft.txt"
        let sharedFile = browsedFolder.appendingPathComponent(sharedName)
        let sharedBase = "CATESHAREDBASE\n"
        let firstShared = "CATEFIRSTSHARED\nGrüße 🐈\n"
        let secondShared = "CATESECONDSHARED\n別の内容\n"
        let latestShared = "CATELATESTPEER\nUne ligne\n"
        let appliedDraft = "CATEAPPLIEDDRAFT\nLa dernière ligne 🐈\n"
        // Keep one local edit above the 128 KiB splice limit and below the
        // editor's total text limit, without delaying or intercepting the peer.
        let heldDraft = String(repeating: "local draft 0123456789abcdefghijklmnopqrstuvwxyz\n", count: 3_000)
        let limitWarning = "This edit exceeds the runtime's text or single-edit limit. Reduce the edit before saving."
        let competingWarning = "The shared buffer changed while a local edit was pending."

        func observePeer(expected: String, replacing: String? = nil) throws {
            guard clock.now < deadline else { throw ProbeError("the editor peer deadline has passed") }
            // Foundation can normalize non-ASCII environment values when it
            // creates the process. The peer must compare the original bytes.
            func hex(_ text: String) -> String {
                text.utf8.map { String(format: "%02x", UInt32($0)) }.joined()
            }
            var environment = ["CATE_TEST_DESKTOP_FIXTURE_WORKSPACE": workspace.path,
                               "CATE_TEST_DESKTOP_EDITOR_EXPECTED_HEX": hex(expected)]
            if let replacing { environment["CATE_TEST_DESKTOP_EDITOR_REPLACEMENT_HEX"] = hex(replacing) }
            let output = Pipe()
            let peer = Process()
            peer.executableURL = peerHarness
            peer.arguments = ["--ignored", "--exact", "editor_peer::edit_native_desktop_shared_draft"]
            peer.environment = environment
            peer.standardOutput = output
            try peer.run()
            let bytes = output.fileHandleForReading.readDataToEndOfFile()
            peer.waitUntilExit()
            let result = String(decoding: bytes, as: UTF8.self)
            guard peer.terminationStatus == 0, result.contains("1 passed; 0 failed") else {
                trace(result)
                throw ProbeError("the admitted editor peer did not confirm the fixture draft")
            }
        }

        func holdLocalDraft(from shared: String, peerEdit: String) async throws {
            try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: shared, to: heldDraft,
                                         app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Editor status", role: kAXStaticTextRole, app: app, pid: pid,
                                         until: deadline, activate: true, expectedValue: limitWarning)
            try observePeer(expected: shared, replacing: peerEdit)
            _ = try await desktopControl("Reload", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            _ = try await desktopControl("Keep mine", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                         until: deadline, expectedValue: heldDraft)
        }

        try Data(sharedBase.utf8).write(to: sharedFile, options: .withoutOverwriting)
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(sharedName, app: app, pid: pid, until: deadline, activate: true)
        try await holdLocalDraft(from: sharedBase, peerEdit: firstShared)
        try await pressDesktopControl("Reload", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, activate: true, expectedValue: firstShared)
        try observePeer(expected: firstShared)
        guard try Data(contentsOf: sharedFile) == Data(sharedBase.utf8) else {
            throw ProbeError("Reloading the shared draft changed the file without an explicit save")
        }
        trace("Reload dropped the local conflicting text and showed the admitted peer's draft")

        try await holdLocalDraft(from: firstShared, peerEdit: secondShared)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: heldDraft, to: appliedDraft,
                                     app: app, pid: pid, until: deadline, activate: true)
        let applyControl = try await desktopControl("Keep mine", role: kAXButtonRole, app: app, pid: pid,
                                                    until: deadline, activate: true)
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                        failure: "the editor did not acknowledge the smaller local draft") {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, applyControl.window),
                  try unique(in: window, pid: pid, role: kAXStaticTextRole, label: "Editor status") == nil
            else { return nil }
            return true
        }
        try observePeer(expected: secondShared, replacing: latestShared)
        _ = try await desktopControl("Editor status", role: kAXStaticTextRole, app: app, pid: pid,
                                     until: deadline, activate: true, expectedValue: competingWarning)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, activate: true, expectedValue: appliedDraft)
        try await pressDesktopControl("Keep mine", app: app, pid: pid, until: deadline, activate: true)
        try observePeer(expected: appliedDraft)
        try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
        guard try Data(contentsOf: sharedFile) == Data(sharedBase.utf8) else {
            throw ProbeError("Keeping the local draft changed the file without an explicit save")
        }
        trace("Keep mine published the exact local text to the admitted peer without saving the file")

        let parent = browsedFolder.appendingPathComponent("fixture-watched", isDirectory: true)
        let retired = browsedFolder.appendingPathComponent("fixture-retired", isDirectory: true)
        let replacement = browsedFolder.appendingPathComponent("fixture-replacement", isDirectory: true)
        let filename = "fixture-parent-recovery.txt"
        let file = parent.appendingPathComponent(filename)
        let base = "CATEPARENTBASE\nCATESEPARATOR\nCATEPARENTLAST\n"
        let draft = "CATEPARENTDRAFT\nCATESEPARATOR\nCATEPARENTLAST\n"
        let disk = "CATEPARENTBASE\nCATESEPARATOR\nCATEPARENTEXTERNAL\n"
        let merged = "CATEPARENTDRAFT\nCATESEPARATOR\nCATEPARENTEXTERNAL\n"
        let files = FileManager.default
        try files.createDirectory(at: parent, withIntermediateDirectories: false)
        try Data(base.utf8).write(to: file, options: .withoutOverwriting)
        try await showFilesTree(app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-watched", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(filename, app: app, pid: pid, until: deadline)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: base, to: draft,
                                     app: app, pid: pid, until: deadline)
        try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
        try files.moveItem(at: parent, to: retired)
        _ = try await desktopControl("Save to restore", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, expectedValue: draft)
        guard !files.fileExists(atPath: parent.path) else {
            throw ProbeError("the editor recreated the watched directory without a request")
        }
        trace("the editor kept the draft after the watched directory moved")

        try files.createDirectory(at: replacement, withIntermediateDirectories: false)
        try Data(disk.utf8).write(to: replacement.appendingPathComponent(filename), options: .withoutOverwriting)
        try files.moveItem(at: replacement, to: parent)
        try await pressDesktopControl("Keep both", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, expectedValue: merged)
        guard try Data(contentsOf: file) == Data(disk.utf8),
              try Data(contentsOf: retired.appendingPathComponent(filename)) == Data(base.utf8) else {
            throw ProbeError("merging after directory replacement changed one of the files on disk")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-parent-merged.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["CATEPARENTDRAFT", "CATEPARENTEXTERNAL"],
                                          matchWords: true)
        trace("Keep both combined the draft with external edits after the watched directory returned")
        try MacOSWindowProbe.printJSON(["reloadedObservedDiskConflict": true, "keptDraftWithoutImplicitSave": true,
                                       "savedAndReopenedKeptDraft": true, "usedSharedDraft": true,
                                       "appliedLocalDraftAfterPeerRevision": true,
                                       "mergedAfterWatchedParentReplacement": true])
    }

    /// Electron's in-panel Browser data entry points: the toolbar star and
    /// Bookmarks submenu, the History tab, and the Downloads popover.
    static func verifyBrowserLibrary(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(74))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let bookmarkURL = "https://fixture.invalid/example"
        let historyURL = "https://history.fixture.invalid/prior"
        struct StoredBookmarks: Decodable {
            struct Row: Decodable { let url: String }
            let bookmarks: [Row]
        }
        let bookmarkFile = try browserFixtureDocument(in: workspace).deletingLastPathComponent()
            .appendingPathComponent("browser/bookmarks.json")
        func storedBookmarks() throws -> [String] {
            do {
                return try JSONDecoder().decode(StoredBookmarks.self, from: Data(contentsOf: bookmarkFile))
                    .bookmarks.map(\.url)
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return []
            }
        }
        func awaitBookmarks(_ expected: [String], after action: String) async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                            failure: "\(action) did not publish the expected bookmarks") {
                try storedBookmarks() == expected ? true : nil
            }
        }
        func searchHistory(from old: String, to query: String) async throws {
            let label = "Search history"
            let field = try await desktopControl(label, role: kAXTextFieldRole, app: app, pid: pid,
                                                 until: deadline, expectedValue: old)
            guard query.count == query.utf16.count,
                  AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success
            else { throw ProbeError("could not focus the owned History search") }
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the History search did not receive focus") {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, field.window),
                      let current = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: label),
                      attribute(current, kAXFocusedAttribute) as? Bool == true else { return nil }
                return true
            }
            if !old.isEmpty {
                try postKey(layoutKeyCode(for: "a"), flags: .maskCommand, app: app, window: field.window, pid: pid)
                try postKey(51, app: app, window: field.window, pid: pid)
            }
            for (letter, character) in zip(query, query.utf16) {
                try postKey(layoutKeyCode(for: letter), character: character,
                            app: app, window: field.window, pid: pid)
            }
            _ = try await desktopControl(label, role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: query)
        }
        func menuOpen() throws -> Bool {
            guard let window = focusedWindow(app, pid: pid) else { return false }
            return try unique(in: window, pid: pid, role: kAXMenuItemRole, label: "New Tab") != nil
        }
        func openBrowserMenu() async throws {
            if try menuOpen() { return }
            let trigger = try await desktopControl("Browser menu", role: kAXButtonRole, app: app,
                                                   pid: pid, until: deadline, activate: true)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1, let windowID = windows.first, let bounds = screenBounds(trigger.element) else {
                throw ProbeError("the Browser menu did not expose a visible trigger in its owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: trigger.window,
                                                  windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: trigger.window, windowID: windowID,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the Browser menu did not open") {
                try menuOpen() ? true : nil
            }
        }
        func chooseBrowserMenu(_ label: String) async throws {
            try await openBrowserMenu()
            let item = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid,
                                                until: deadline)
            guard ownedWindowIDs(pid: pid).count == 1 else {
                throw ProbeError("the menu item appeared outside its owned Browser window")
            }
            try press(item.element, until: deadline, name: label)
        }
        func closeBrowserMenu() async throws {
            try await pressShortcut(CGKeyCode(kVK_Escape), flags: [], app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "Escape did not close the Browser menu") {
                try menuOpen() ? nil : true
            }
        }
        /// The `button` of the native prompt asking `question`, once it shows.
        func promptButton(_ question: String, _ button: String) async throws -> AXUIElement {
            try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                              failure: "no prompt asked \"\(question)\"") {
                var pending = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
                var asked = false
                var found: AXUIElement?
                var visited = 0
                while let element = pending.popLast(), visited < 8192 {
                    visited += 1
                    if hasLabel(element, question) { asked = true }
                    if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole, hasLabel(element, button) {
                        found = element
                    }
                    pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
                    pending.append(contentsOf: elements(element, "AXSheets"))
                }
                return asked ? found : nil
            }
        }
        func rightClickTab(_ label: String) async throws {
            let chip = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                                until: deadline, activate: true)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1, let windowID = windows.first, let bounds = screenBounds(chip.element) else {
                throw ProbeError("the Browser tab \(label) was not visible in its owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: chip.window,
                                                  windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: chip.window, windowID: windowID,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             mouseButton: .right, deadline: deadline)
        }
        func exerciseBrowserTabs() async throws {
            struct Tab: Codable, Equatable {
                let id: UInt64
                var url: String
                var navigation: UInt64
                var pinned: Bool
                let title: String?
            }
            struct Tabs: Codable, Equatable {
                struct Viewport: Codable, Equatable {
                    let preset: String
                    var width: UInt16? = nil
                    var height: UInt16? = nil
                }
                var tabs: [Tab]
                let activeTab: UInt64
                let lastTab: UInt64
                var viewport: Viewport? = nil
            }
            struct Published: Decodable {
                struct Document: Decodable {
                    struct Panel: Decodable {
                        struct Fields: Decodable {
                            let browser: Tabs?
                        }
                        let kind: String
                        let fields: Fields
                    }
                    let panels: [String: Panel]
                }
                let format: UInt64
                let sequence: UInt64
                let document: Document
            }
            struct Observation: Encodable {
                let action: String
                let sequence: UInt64
                let panel: String
                let state: Tabs
            }
            let decoder = JSONDecoder()
            let address = try browserFixtureDocument(in: workspace)
            func published() throws -> Published {
                let bytes = try Data(contentsOf: address)
                let value = try decoder.decode(Published.self, from: bytes)
                guard value.format == 1 else { throw ProbeError("unknown fixture document format") }
                return value
            }
            let initial: Observation = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the bookmarked Browser panel was not published by the workspace"
            ) {
                let value = try published()
                let browsers = value.document.panels.filter { $0.value.kind == "browser" }
                guard browsers.count == 1, let (id, panel) = browsers.first, let state = panel.fields.browser,
                      state.tabs.count == 1, state.tabs.first?.id == state.activeTab,
                      state.tabs.first?.url == bookmarkURL, state.tabs.first?.pinned == false else { return nil }
                return Observation(action: "bookmark", sequence: value.sequence, panel: id, state: state)
            }
            guard let original = initial.state.tabs.first else {
                throw ProbeError("the confirmed bookmark Browser panel had no tab")
            }
            func after(_ previous: Observation, action: String, expected: Tabs) async throws -> Observation {
                try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                  failure: "the workspace did not publish the expected Browser tab state after \(action)") {
                    let value = try published()
                    guard value.sequence > previous.sequence,
                          let panel = value.document.panels[previous.panel], panel.kind == "browser",
                          let observed = panel.fields.browser, observed == expected else { return nil }
                    return Observation(action: action, sequence: value.sequence, panel: previous.panel, state: observed)
                }
            }
            let blank = "cate://newtab"
            var tab = Tab(id: initial.state.lastTab + 1, url: blank, navigation: 0, pinned: false, title: nil)
            try await chooseBrowserMenu("New Tab")
            let opened = try await after(initial, action: "open",
                                         expected: Tabs(tabs: [original, tab], activeTab: tab.id, lastTab: tab.id))
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: "")

            // As in Electron, a right click on the tab chip pins or unpins it.
            try await rightClickTab("New Tab")
            tab.pinned = true
            let pinned = try await after(opened, action: "pin",
                                         expected: Tabs(tabs: [tab, original], activeTab: tab.id, lastTab: tab.id))
            _ = try await desktopControl("New Tab, pinned", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline)

            let typedAddress = "tabs.fixture.invalid/edited"
            let editedURL = "https://\(typedAddress)"
            let blankAddress = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                        until: deadline, activate: true, expectedValue: "")
            guard AXUIElementSetAttributeValue(blankAddress.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                    == .success else {
                throw ProbeError("the pinned tab's Web address did not accept focus")
            }
            try await replaceDesktopText("Web address", role: kAXTextFieldRole, from: "", to: typedAddress,
                                         app: app, pid: pid, until: deadline, activate: true)
            let addressField = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                        until: deadline, activate: true, expectedValue: typedAddress)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the Browser address field did not keep focus") {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, addressField.window),
                      let field = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address"),
                      attribute(field, kAXFocusedAttribute) as? Bool == true else { return nil }
                return true
            }
            try postKey(36, app: app, window: addressField.window, pid: pid)
            tab.url = editedURL
            tab.navigation += 1
            let navigated = try await after(pinned, action: "navigate-address-enter",
                                            expected: Tabs(tabs: [tab, original], activeTab: tab.id, lastTab: tab.id))
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: editedURL)

            try await rightClickTab("tabs.fixture.invalid, pinned")
            tab.pinned = false
            let unpinned = try await after(navigated, action: "unpin",
                                          expected: Tabs(tabs: [tab, original], activeTab: tab.id, lastTab: tab.id))
            let other = Tab(id: tab.id + 1, url: blank, navigation: 0, pinned: false, title: nil)
            try await pressDesktopControl("Open New Tab", app: app, pid: pid, until: deadline)
            let openedOther = try await after(unpinned, action: "open-another",
                                              expected: Tabs(tabs: [tab, original, other], activeTab: other.id,
                                                             lastTab: other.id))
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: "")
            try await pressDesktopControl("fixture.invalid", app: app, pid: pid, until: deadline)
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: bookmarkURL)
            let inactiveClose = "Close tabs.fixture.invalid"
            let originalClose = "Close fixture.invalid"
            let blankClose = "Close New Tab"
            let target = try await desktopControl(inactiveClose, role: kAXButtonRole, app: app, pid: pid,
                                                  until: deadline, activate: true)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1 else { throw ProbeError("expected one owned Browser workspace window") }
            try press(target.element, until: deadline, name: inactiveClose)
            let closedInactive = try await after(openedOther, action: "close-inactive",
                                                 expected: Tabs(tabs: [original, other], activeTab: other.id,
                                                                lastTab: other.id))
            var nextActivation = clock.now
            var closeState = "no native projection observed"
            do {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                                failure: "the Browser view did not confirm the inactive tab close") {
                    guard ownedWindowIDs(pid: pid) == windows else {
                        closeState = "owned workspace window changed"
                        return nil
                    }
                    guard let window = focusedWindow(app, pid: pid) else {
                        closeState = "owned workspace window lacked focus"
                        if clock.now >= nextActivation, let process = NSRunningApplication(processIdentifier: pid) {
                            try DisplayState().requireInputSession()
                            _ = process.activate()
                            nextActivation = clock.now.advanced(by: .milliseconds(500))
                        }
                        return nil
                    }
                    guard CFEqual(window, target.window) else {
                        closeState = "focused workspace window changed"
                        return nil
                    }
                    let inactive = try unique(in: window, pid: pid, role: kAXButtonRole, label: inactiveClose)
                    let original = try unique(in: window, pid: pid, role: kAXButtonRole, label: originalClose)
                    let blank = try unique(in: window, pid: pid, role: kAXButtonRole, label: blankClose)
                    let address = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address")
                    let preservedAddress = address.flatMap { attribute($0, kAXValueAttribute) as? String } == bookmarkURL
                    closeState = "inactive tab=\(inactive != nil), bookmark tab=\(original != nil), blank tab=\(blank != nil), bookmark address=\(preservedAddress)"
                    guard inactive == nil, original != nil, blank != nil, preservedAddress else { return nil }
                    return true
                }
            } catch {
                trace("Inactive Browser tab close after durable publication: \(closeState)")
                throw error
            }
            try await pressDesktopControl(originalClose, app: app, pid: pid, until: deadline, activate: true)
            let closedActive = try await after(closedInactive, action: "close-active",
                                               expected: Tabs(tabs: [other], activeTab: other.id, lastTab: other.id))
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: "")
            try await pressDesktopControl(blankClose, app: app, pid: pid, until: deadline, activate: true)
            let replacement = Tab(id: other.id + 1, url: blank, navigation: 0, pinned: false, title: nil)
            let closedLast = try await after(closedActive, action: "close-last",
                                               expected: Tabs(tabs: [replacement], activeTab: replacement.id,
                                                              lastTab: replacement.id))
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: "")
            var expected = closedLast.state
            expected.viewport = Tabs.Viewport(preset: "mobile")
            try await chooseBrowserMenu("Mobile")
            let mobile = try await after(closedLast, action: "viewport-mobile", expected: expected)
            // Custom keeps the current size; the open menu then edits it.
            try await chooseBrowserMenu("Custom")
            expected.viewport = Tabs.Viewport(preset: "custom", width: 390, height: 844)
            let customKept = try await after(mobile, action: "viewport-custom-kept", expected: expected)
            try await openBrowserMenu()
            try await replaceDesktopText("Width", role: kAXTextFieldRole, from: "390", to: "800",
                                         app: app, pid: pid, until: deadline, activate: true)
            try await replaceDesktopText("Height", role: kAXTextFieldRole, from: "844", to: "600",
                                         app: app, pid: pid, until: deadline, activate: true)
            try await pressDesktopControl("Apply", app: app, pid: pid, until: deadline)
            expected.viewport = Tabs.Viewport(preset: "custom", width: 800, height: 600)
            let custom = try await after(customKept, action: "viewport-custom", expected: expected)
            expected.viewport = nil
            try await chooseBrowserMenu("Fit panel")
            let compact = try await after(custom, action: "viewport-compact", expected: expected)
            if try menuOpen() { try await closeBrowserMenu() }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            try encoder.encode([initial, opened, pinned, navigated, unpinned, openedOther, closedInactive,
                                closedActive, closedLast, mobile, customKept, custom, compact])
                .write(to: report.appendingPathComponent("browser-tabs.json"), options: .atomic)
            trace("opened, pinned and edited a Browser tab, then closed the inactive and active tabs through confirmed workspace changes")
        }

        // A Browser panel on the Canvas hosts every entry point.
        try await pressDesktopControl("Add Browser Panel", app: app, pid: pid, until: deadline, activate: true)
        let position = "Create new browser at position 1"
        if let spot = try? await desktopControl(position, role: kAXButtonRole, app: app, pid: pid,
                                                until: deadline, maximumWait: .seconds(3)) {
            try press(spot.element, until: deadline, name: position)
        }
        try await openBrowserAddress(bookmarkURL, from: "", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: bookmarkURL)
        guard try storedBookmarks().isEmpty else {
            throw ProbeError("the Browser bookmark witness requires empty private bookmarks")
        }
        try await pressDesktopControl("Bookmark this page", app: app, pid: pid, until: deadline)
        try await awaitBookmarks([bookmarkURL], after: "the toolbar star")
        _ = try await desktopControl("Remove bookmark", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("bookmark.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])
        trace("the toolbar star bookmarked the Browser's displayed page")
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_BOOKMARK_CURRENT"] == "1" {
            try await pressDesktopControl("Remove bookmark", app: app, pid: pid, until: deadline)
            try await awaitBookmarks([], after: "the filled toolbar star")
            try await pressDesktopControl("Bookmark this page", app: app, pid: pid, until: deadline)
            try await awaitBookmarks([bookmarkURL], after: "bookmarking the page again")
            trace("the toolbar star removed and restored the exact address of the Browser's displayed tab")
        }
        try await exerciseBrowserTabs()
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_ADDRESS_SUGGESTIONS"] == "1" {
            let bookmarkQuery = "fixture.invalid/example"
            let historyQuery = "FIXTURECLEAR"
            let otherHistoryURL = "https://history.fixture.invalid/other"
            let blankAddress = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                        until: deadline, expectedValue: "")
            guard AXUIElementSetAttributeValue(blankAddress.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                    == .success else {
                throw ProbeError("the blank tab's Web address did not accept focus")
            }
            try await replaceDesktopText("Web address", role: kAXTextFieldRole, from: "", to: bookmarkQuery,
                                         app: app, pid: pid, until: deadline)
            let bookmark = try await desktopControl("Open \(bookmarkURL)", role: kAXButtonRole,
                                                    app: app, pid: pid, until: deadline)
            try await replaceDesktopText("Web address", role: kAXTextFieldRole, from: bookmarkQuery, to: historyQuery,
                                         app: app, pid: pid, until: deadline)
            let history = try await desktopControl("Open \(otherHistoryURL)", role: kAXButtonRole,
                                                   app: app, pid: pid, until: deadline)
            let field = try await desktopControl("Web address", role: kAXTextFieldRole,
                                                 app: app, pid: pid, until: deadline, expectedValue: historyQuery)
            guard CFEqual(bookmark.window, field.window), CFEqual(history.window, field.window),
                  attribute(field.element, kAXFocusedAttribute) as? Bool == true,
                  try unique(in: field.window, pid: pid, role: kAXButtonRole,
                             label: "Open \(bookmarkURL)") == nil else {
                throw ProbeError("the Browser address field kept an obsolete bookmark suggestion")
            }
            try postKey(CGKeyCode(kVK_DownArrow), app: app, window: field.window, pid: pid)
            try postKey(CGKeyCode(kVK_Return), app: app, window: field.window, pid: pid)
            _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                         until: deadline, expectedValue: otherHistoryURL)
            trace("the Browser address bar replaced the bookmark suggestion and opened the selected History URL")
        }

        // The Bookmarks submenu lists the bookmark and navigates the current tab.
        try await chooseBrowserMenu("Bookmarks")
        try await chooseBrowserMenu(bookmarkURL)
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: bookmarkURL)
        trace("the Bookmarks submenu opened its bookmark in the current Browser tab")
        try await pressDesktopControl("Remove bookmark", app: app, pid: pid, until: deadline)
        try await awaitBookmarks([], after: "removing the bookmark with the toolbar star")
        _ = try await desktopControl("Bookmark this page", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        try await chooseBrowserMenu("Bookmarks")
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                        failure: "the empty Bookmarks submenu did not say No bookmarks yet") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            for role in [kAXMenuItemRole, kAXStaticTextRole] {
                if try unique(in: window, pid: pid, role: role, label: "No bookmarks yet") != nil { return true }
            }
            return nil
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("removed.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["No bookmarks yet"])
        try await closeBrowserMenu()

        try await chooseBrowserMenu("Browser settings…")
        _ = try await desktopControl("Open links", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        try await pressDesktopControl("Hide Browser Settings", app: app, pid: pid, until: deadline)
        trace("opened Browser settings from the Browser toolbar menu and found Open links")

        // History opens as its own Browser tab.
        try await chooseBrowserMenu("History")
        _ = try await desktopControl("History", role: kAXGroupRole, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: "chrome://history/")
        _ = try await desktopControl("Search history", role: kAXTextFieldRole,
                                     app: app, pid: pid, until: deadline, expectedValue: "")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("history-unfiltered.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["FIXTUREVISIT", "FIXTURECLEAR"])
        trace("opened unfiltered History in a Browser tab from the Browser toolbar menu")
        try await searchHistory(from: "", to: "prior")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("history-open-search.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["FIXTUREVISIT"], absentLabels: ["FIXTURECLEAR"])
        let visit = try await desktopControl("FIXTUREVISIT", role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline)
        guard attribute(visit.element, kAXValueAttribute) as? String == historyURL else {
            throw ProbeError("the History row did not carry its exact address")
        }
        try press(visit.element, until: deadline, name: "FIXTUREVISIT")
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: historyURL)
        trace("a History row opened its address in the same Browser tab")
        try await chooseBrowserMenu("History")
        try await searchHistory(from: "", to: "visit")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("history-remove-search.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["FIXTUREVISIT"], absentLabels: ["FIXTURECLEAR"])
        try await pressDesktopControl("Remove FIXTUREVISIT from history", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("No matching history", role: kAXStaticTextRole, app: app, pid: pid,
                                     until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("history-filtered-empty.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["No matching history"])
        let clearQuestion = "Clear all browsing history in this workspace?"
        try await pressDesktopControl("Clear history", app: app, pid: pid, until: deadline)
        let cancel = try await promptButton(clearQuestion, "Cancel")
        try press(cancel, until: deadline, name: "Cancel")
        try await searchHistory(from: "visit", to: "")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("history-clear-cancelled.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["FIXTURECLEAR"], absentLabels: ["FIXTUREVISIT"])
        try await pressDesktopControl("Clear history", app: app, pid: pid, until: deadline)
        let clear = try await promptButton(clearQuestion, "Clear History")
        try press(clear, until: deadline, name: "Clear History")
        _ = try await desktopControl("No browsing history", role: kAXStaticTextRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("history.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["No browsing history"])

        // The toolbar Downloads popover lists the workspace's download.
        let filename = "CATEDOWNLOAD"
        let reveal = "Show \(filename) in folder"
        let cancelSave = "Cancel \(filename)"
        func downloadsControl(_ label: String) async throws -> (window: AXUIElement, element: AXUIElement) {
            if let window = focusedWindow(app, pid: pid),
               try unique(in: window, pid: pid, role: kAXGroupRole, label: "Downloads") == nil {
                try await pressDesktopControl("Downloads", app: app, pid: pid, until: deadline, activate: true)
            }
            return try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                            activate: true)
        }
        _ = try await downloadsControl("Close downloads")
        _ = try await downloadsControl(filename)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("downloads-menu.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [filename], matchWords: true)
        trace("opened the seeded download from the Browser toolbar Downloads popover")

        let destination = workspace.appendingPathComponent(filename)
        let original = workspace.deletingLastPathComponent().appendingPathComponent(filename)
        let expectedSize = try original.resourceValues(forKeys: [.fileSizeKey]).fileSize
        guard let expectedSize, expectedSize > 1 else {
            throw ProbeError("the signed download fixture has an invalid source size")
        }
        func privateStages() throws -> [URL] {
            try FileManager.default.contentsOfDirectory(at: workspace, includingPropertiesForKeys: nil)
                .filter { $0.lastPathComponent.hasPrefix(".cate-download-") }
        }
        guard !FileManager.default.fileExists(atPath: destination.path) else {
            throw ProbeError("the isolated download destination already exists")
        }
        // Show in folder saves the workspace copy first; the relay holds it mid-transfer.
        try press(try await downloadsControl(reveal).element, until: deadline, name: reveal)
        let stagedBytes: Int = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "the real download never staged a partial transfer"
        ) {
            let stages = try privateStages()
            guard stages.count == 1, let stage = stages.first,
                  let staged = try? stage.appendingPathComponent("payload")
                      .resourceValues(forKeys: [.fileSizeKey]).fileSize,
                  staged > 0, staged < expectedSize,
                  !FileManager.default.fileExists(atPath: destination.path) else { return nil }
            return staged
        }
        trace("observed \(stagedBytes) of \(expectedSize) bytes in the private save stage")
        try press(try await downloadsControl(cancelSave).element, until: deadline, name: cancelSave)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(7))),
            failure: "cancelling the active download left its staging directory or destination"
        ) {
            guard try privateStages().isEmpty,
                  !FileManager.default.fileExists(atPath: destination.path) else { return nil }
            return true
        }
        let retry = try await downloadsControl(reveal)
        guard try unique(in: retry.window, pid: pid, role: kAXButtonRole, label: cancelSave) == nil else {
            throw ProbeError("the cancelled download still offered Cancel")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("download-cancelled.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [filename], matchWords: true)
        // The retry saves the exact bytes, then reveals them (Finder may take focus).
        try press(retry.element, until: deadline, name: reveal)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(10))),
            failure: "Show in folder did not save the complete download"
        ) {
            guard try privateStages().isEmpty,
                  let saved = try? destination.resourceValues(forKeys: [.fileSizeKey]).fileSize,
                  saved == expectedSize else { return nil }
            return true
        }
        trace("Show in folder saved the complete workspace download into the download directory")
    }

    static func verifyDesktop(pid: Int32, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(14))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        var activated = false
        let ready: (window: AXUIElement, button: AXUIElement) = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the owned Cate workspace window did not expose a focused Open Folder… control"
        ) {
            if !activated, let process = NSRunningApplication(processIdentifier: pid) {
                try DisplayState().requireInputSession()
                activated = process.activate()
            }
            return try workspaceWindow(app, pid: pid)
        }

        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("before.png"),
                                          emitSummary: false, until: deadline, desktop: true)
        try DisplayState().requireInputSession()
        guard let current = try workspaceWindow(app, pid: pid),
              CFEqual(current.window, ready.window), CFEqual(current.button, ready.button),
              ownedWindowIDs(pid: pid).count == 1 else {
            throw ProbeError("the owned Cate workspace window or Open Folder… control changed before input")
        }
        let baseline = ownedWindowIDs(pid: pid)
        trace("pressing Open Folder… in the focused Cate workspace window")
        try press(current.button, until: deadline, name: "Open Folder…")

        var nextDiagnostic = clock.now
        var diagnosticsRemaining = 3
        let shown: Set<UInt32> = try await waitFor(
            until: deadline,
            failure: "Open Folder… did not present a distinct foreground window owned by Cate"
        ) {
            if let windows = presentedPicker(app, pid: pid, workspace: ready.window,
                                              openButton: ready.button, baseline: baseline) {
                return windows
            }
            if diagnosticsRemaining > 0, clock.now >= nextDiagnostic {
                tracePickerState(app, pid: pid, workspace: ready.window, openButton: ready.button)
                diagnosticsRemaining -= 1
                nextDiagnostic = clock.now.advanced(by: .seconds(1))
            }
            return nil
        }
        try DisplayState().requireInputSession()
        guard presentedPicker(app, pid: pid, workspace: ready.window, openButton: ready.button,
                              baseline: baseline) == shown else {
            throw ProbeError("the owned folder picker changed before input")
        }
        let cancelAction: String
        if let picker = folderPicker(app, pid: pid, workspace: ready.window) {
            try press(picker.cancel, until: deadline, name: "folder picker cancel")
            cancelAction = "AXPress on Cancel"
        } else {
            guard let window = focusedWindow(app, pid: pid), !CFEqual(window, ready.window) else {
                throw ProbeError("the Cate picker lost focus before cancellation")
            }
            if supportsAction("AXCancel", on: window) {
                try perform("AXCancel", on: window, until: deadline, name: "folder picker cancel")
                cancelAction = "AXCancel on picker window"
            } else if let close = ownedElement(window, kAXCloseButtonAttribute, pid: pid),
                      attribute(close, kAXEnabledAttribute) as? Bool == true,
                      supportsAction(kAXPressAction, on: close) {
                try press(close, until: deadline, name: "folder picker close")
                cancelAction = "AXPress on Close"
            } else {
                throw ProbeError("the Cate-owned native picker appeared, but its Accessibility window exposes no cancel action or enabled close control")
            }
        }

        let _: AXUIElement = try await waitFor(
            until: deadline,
            failure: "cancel did not restore the focused Cate workspace window and its Open Folder… control"
        ) {
            guard let current = try workspaceWindow(app, pid: pid), CFEqual(current.window, ready.window),
                  ownedWindowIDs(pid: pid) == baseline else {
                return nil
            }
            return current.window
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("after.png"),
                                          emitSummary: false, until: deadline, desktop: true)
        guard clock.now < deadline,
              let restored = try workspaceWindow(app, pid: pid), CFEqual(restored.window, ready.window) else {
            throw ProbeError("the restored Cate workspace window changed during capture")
        }
        try MacOSWindowProbe.printJSON(DesktopResult(pid: pid, action: "AXPress", cancelAction: cancelAction,
                                                     dialogObserved: true, returnedToWorkspaceWindow: true))
    }

    static func ownedWindowIDs(pid: Int32) -> Set<UInt32> {
        let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
            as? [[String: Any]] ?? []
        return Set(windows.compactMap { window in
            guard window[kCGWindowOwnerPID as String] as? Int32 == pid,
                  window[kCGWindowLayer as String] as? Int == 0 else { return nil }
            return window[kCGWindowNumber as String] as? UInt32
        })
    }

    static func presentedPicker(_ app: AXUIElement, pid: Int32, workspace: AXUIElement,
                                openButton: AXUIElement, baseline: Set<UInt32>) -> Set<UInt32>? {
        let visible = ownedWindowIDs(pid: pid)
        guard visible.count == 2, baseline.count == 1, baseline.isSubset(of: visible),
              let focused = focusedWindow(app, pid: pid), !CFEqual(focused, workspace),
              attribute(openButton, kAXEnabledAttribute) as? Bool == false else { return nil }
        return visible
    }

    static func waitFor<T>(until deadline: ContinuousClock.Instant, failure: String,
                           match: () throws -> T?) async throws -> T {
        let clock = ContinuousClock()
        while clock.now < deadline {
            if let value = try match(), clock.now < deadline {
                return value
            }
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(100))), tolerance: .zero)
        }
        throw ProbeError(failure)
    }

    static func workspaceWindow(_ app: AXUIElement, pid: Int32) throws
        -> (window: AXUIElement, button: AXUIElement)? {
        guard let window = focusedWindow(app, pid: pid),
              (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
              let button = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Open Folder…"),
              attribute(button, kAXEnabledAttribute) as? Bool == true else { return nil }
        return (window, button)
    }

    static func folderPicker(_ app: AXUIElement, pid: Int32, workspace: AXUIElement)
        -> (window: AXUIElement, cancel: AXUIElement)? {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { return nil }
        let windows = pickerWindows(app, pid: pid, workspace: workspace)
        let pickers = windows.compactMap { window -> (window: AXUIElement, cancel: AXUIElement)? in
            guard let role = attribute(window, kAXRoleAttribute) as? String,
                  role == kAXWindowRole || role == kAXSheetRole,
                  let accept = ownedElement(window, kAXDefaultButtonAttribute, pid: pid),
                  attribute(accept, kAXRoleAttribute) as? String == kAXButtonRole,
                  hasLabel(accept, "Open Workspace"),
                  let cancel = ownedElement(window, kAXCancelButtonAttribute, pid: pid),
                  !CFEqual(cancel, accept),
                  attribute(cancel, kAXRoleAttribute) as? String == kAXButtonRole,
                  attribute(cancel, kAXEnabledAttribute) as? Bool == true else { return nil }
            return (window, cancel)
        }
        return pickers.count == 1 ? pickers.first : nil
    }

    static func pickerWindows(_ app: AXUIElement, pid: Int32, workspace: AXUIElement) -> [AXUIElement] {
        let active = ownedElement(app, kAXFocusedWindowAttribute, pid: pid)
        let candidates = [active].compactMap { $0 }
            + elements(app, kAXWindowsAttribute)
            + elements(workspace, "AXSheets")
        var owned: [AXUIElement] = []
        for window in candidates where owns(window, pid: pid) && !CFEqual(window, workspace) {
            if !owned.contains(where: { CFEqual($0, window) }) { owned.append(window) }
        }
        return owned
    }

    static func elements(_ parent: AXUIElement, _ name: String) -> [AXUIElement] {
        var values: CFArray?
        guard AXUIElementCopyAttributeValues(parent, name as CFString, 0, 8, &values) == .success else {
            return []
        }
        return values as? [AXUIElement] ?? []
    }

    static func tracePickerState(_ app: AXUIElement, pid: Int32, workspace: AXUIElement, openButton: AXUIElement) {
        let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
        let focused = describeElement(app, kAXFocusedWindowAttribute, pid: pid, workspace: workspace)
        let enabled = attribute(openButton, kAXEnabledAttribute) as? Bool
        let counts = (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
                      as? [[String: Any]] ?? []).filter { $0[kCGWindowOwnerPID as String] as? Int32 == pid }
        let layers = counts.compactMap { $0[kCGWindowLayer as String] as? Int }.sorted().prefix(8)
        let candidates = pickerWindows(app, pid: pid, workspace: workspace)
        trace("picker probe: frontmost=\(frontmost), focused=\(focused), Open Folder enabled=\(String(describing: enabled)), owned on-screen layers=\(Array(layers)), AX picker candidates=\(candidates.count)")
        for window in candidates.prefix(4) {
            let role = attribute(window, kAXRoleAttribute) as? String ?? "unavailable"
            let subrole = attribute(window, kAXSubroleAttribute) as? String ?? "unavailable"
            let accept = describeElement(window, kAXDefaultButtonAttribute, pid: pid, expectedLabel: "Open Workspace")
            let cancel = describeElement(window, kAXCancelButtonAttribute, pid: pid)
            trace("picker candidate: role=\(role), subrole=\(subrole), default=\(accept), cancel=\(cancel)")
        }
    }

    static func describeElement(_ parent: AXUIElement, _ name: String, pid: Int32,
                                workspace: AXUIElement? = nil, expectedLabel: String? = nil) -> String {
        var raw: CFTypeRef?
        let status = AXUIElementCopyAttributeValue(parent, name as CFString, &raw)
        guard status == .success, let raw, CFGetTypeID(raw) == AXUIElementGetTypeID() else {
            return "AXError \(status.rawValue)"
        }
        let element = raw as! AXUIElement
        guard owns(element, pid: pid) else { return "other-owner" }
        if let workspace, CFEqual(element, workspace) { return "workspace" }
        let role = attribute(element, kAXRoleAttribute) as? String ?? "unavailable"
        let enabled = attribute(element, kAXEnabledAttribute) as? Bool
        let labelMatches = expectedLabel.map { hasLabel(element, $0) }
        return "owned \(role), enabled=\(String(describing: enabled)), expected label=\(String(describing: labelMatches))"
    }

    static func boundMessaging(_ element: AXUIElement) throws {
        let status = AXUIElementSetMessagingTimeout(element, 1)
        guard status == .success else {
            throw ProbeError("could not bound Accessibility messaging (AXError \(status.rawValue))")
        }
    }

    static func press(_ target: AXUIElement, until deadline: ContinuousClock.Instant, name: String) throws {
        try perform(kAXPressAction, on: target, until: deadline, name: name)
    }

    static func supportsAction(_ action: String, on target: AXUIElement) -> Bool {
        var names: CFArray?
        return AXUIElementCopyActionNames(target, &names) == .success
            && (names as? [String])?.contains(action) == true
    }

    static func perform(_ action: String, on target: AXUIElement,
                        until deadline: ContinuousClock.Instant, name: String) throws {
        try boundMessaging(target)
        let clock = ContinuousClock()
        let started = clock.now
        guard started.advanced(by: .seconds(1)) < deadline else {
            throw ProbeError("the input deadline leaves no time to press \(name)")
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_INPUT_AUDIT"] == "1" {
            var pid: pid_t = 0
            guard AXUIElementGetPid(target, &pid) == .success else {
                throw ProbeError("signed focus audit interrupted: input target had no owning app")
            }
            try auditInputFocus("Accessibility \(action)", pid: pid,
                                expectedWindow: ownedElement(target, kAXWindowAttribute, pid: pid))
        }
        let status = AXUIElementPerformAction(target, action as CFString)
        trace("\(action) on \(name) returned AXError \(status.rawValue) after \(started.duration(to: clock.now))")
        guard status == .success else {
            throw ProbeError("the owned \(name) control did not confirm the Accessibility press (AXError \(status.rawValue))")
        }
    }

    static func hasCounter(in window: AXUIElement, pid: Int32, count: Int) throws -> Bool {
        try unique(in: window, pid: pid, role: kAXStaticTextRole, label: "Probe clicks: \(count)") != nil
    }

    static func hasRenderedCounter(in image: URL, count: Int) async throws -> Bool {
        try await Task.detached {
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = false
            try VNImageRequestHandler(url: image).perform([request])
            let counters = (request.results ?? []).compactMap { line in
                line.topCandidates(1).first?.string.trimmingCharacters(in: .whitespacesAndNewlines)
            }.filter { $0.hasPrefix("Probe clicks:") }
            return counters == ["Probe clicks: \(count)"]
        }.value
    }

    static func trace(_ message: String) {
        FileHandle.standardError.write(Data("\(message)\n".utf8))
    }

    static func focusedWindow(_ app: AXUIElement, pid: Int32) -> AXUIElement? {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              let window = ownedElement(app, kAXFocusedWindowAttribute, pid: pid),
              attribute(window, kAXRoleAttribute) as? String == kAXWindowRole else { return nil }
        return window
    }

    static func ownedElement(_ parent: AXUIElement, _ name: String, pid: Int32) -> AXUIElement? {
        guard let raw = attribute(parent, name), CFGetTypeID(raw) == AXUIElementGetTypeID() else { return nil }
        let element = raw as! AXUIElement
        return owns(element, pid: pid) ? element : nil
    }

    static func unique(in window: AXUIElement, pid: Int32, role: String, label: String,
                       nodeBudget: Int = 1024, expectedValue: String? = nil) throws -> AXUIElement? {
        var pending = [window]
        var visited: [AXUIElement] = []
        var matched: AXUIElement?
        while let element = pending.popLast() {
            guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
            guard visited.count < nodeBudget, pending.count < nodeBudget else {
                throw ProbeError("the probe Accessibility tree exceeded its node budget")
            }
            visited.append(element)
            if attribute(element, kAXRoleAttribute) as? String == role, hasLabel(element, label),
               expectedValue == nil || (attribute(element, kAXValueAttribute) as? String ?? "") == expectedValue {
                guard matched == nil else { throw ProbeError("the probe Accessibility selector matched multiple controls (\(role) \"\(label)\")") }
                matched = element
            }
            let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
            guard children.count <= nodeBudget - pending.count else {
                throw ProbeError("the probe Accessibility tree exceeded its node budget")
            }
            pending.append(contentsOf: children)
        }
        return matched
    }

    /// The message dialog Cate draws in `window` whose buttons include every
    /// one of `labels`.
    static func messageDialog(in window: AXUIElement, pid: Int32, titled title: String? = nil,
                              offering labels: [String]) -> AXUIElement? {
        var pending = [window]
        var visited = 0
        while let element = pending.popLast(), visited < 8192 {
            visited += 1
            guard owns(element, pid: pid) else { continue }
            if attribute(element, kAXSubroleAttribute) as? String == kAXDialogSubrole,
               title.map({ hasLabel(element, $0) }) ?? true,
               labels.allSatisfy({ (try? unique(in: element, pid: pid, role: kAXButtonRole, label: $0)) ?? nil != nil }) {
                return element
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return nil
    }

    static func hasLabel(_ element: AXUIElement, _ label: String) -> Bool {
        [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains {
            attribute(element, $0) as? String == label
        }
    }

    static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }

    static func owns(_ element: AXUIElement, pid: Int32) -> Bool {
        var owner: pid_t = 0
        return AXUIElementGetPid(element, &owner) == .success && owner == pid
    }
}
