import AppKit
import ApplicationServices
import Carbon
import CoreGraphics
import Foundation
import Vision

@available(macOS 14.0, *)
@MainActor enum MacOSProbeInput {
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

    /// Right-clicks the control labelled `target` (a Files tree row by
    /// default) and chooses `label` from its context menu.
    static func chooseFromContextMenu(_ label: String, target: String, role: String = kAXButtonRole,
                                      app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant) async throws {
        let control = try await desktopControl(target, role: role, app: app, pid: pid,
                                               until: deadline, activate: true)
        try await chooseFromContextMenu(label, on: control, app: app, pid: pid, until: deadline)
    }

    static func chooseFromContextMenu(_ label: String,
                                      on control: (window: AXUIElement, element: AXUIElement),
                                      app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant) async throws {
        guard let area = screenBounds(control.element) else {
            throw ProbeError("the owned context-menu target has no screen bounds")
        }
        let location = CGPoint(x: area.midX, y: area.midY)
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
        if ProcessInfo.processInfo.environment["CATE_NATIVE_EDITOR_CLOSE_TAG_BASELINE"] == "1" {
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

    static func verifyFiles(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(140))
        let app = AXUIElementCreateApplication(pid)
        let original = "CATEFILEFIXTURE\n"
        try boundMessaging(app)

        func verifyEditorText(_ expected: String) async throws {
            _ = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                         until: deadline, activate: true, expectedValue: expected)
        }

        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-note.txt", app: app, pid: pid, until: deadline)
        try await verifyEditorText(original)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("file-open.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: [])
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
        try await showFilesTree(app: app, pid: pid, until: deadline, activate: true)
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
            try await chooseBrowserMenu("Viewport")
            try await chooseBrowserMenu("Mobile")
            let mobile = try await after(closedLast, action: "viewport-mobile", expected: expected)
            // Custom keeps the current size; the open menu then edits it.
            try await chooseBrowserMenu("Viewport")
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
            try await chooseBrowserMenu("Viewport")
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
        // Without a bookmark the submenu is off.
        try await openBrowserMenu()
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("removed.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(7))),
                                          desktop: true, expectedLabels: ["Bookmarks"])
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

    static func elements(_ parent: AXUIElement, _ name: String) -> [AXUIElement] {
        var values: CFArray?
        guard AXUIElementCopyAttributeValues(parent, name as CFString, 0, 8, &values) == .success else {
            return []
        }
        return values as? [AXUIElement] ?? []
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
