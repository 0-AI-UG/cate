import AppKit
import ApplicationServices
import Foundation
import Network

/// The app shell's remaining legacy entries: Help > Show Tutorial (the
/// first-run tour), Settings › Sidebar, then File > New Window and
/// Shift-Command-N. A new main window starts on Welcome, shows the first
/// window's workspace too (as its own client) and closes without touching
/// the first. With `CATE_NATIVE_APP_SHELL_BROWSER=1` (a bundle with the
/// routed browser host) a Browser page shown in a second window survives
/// closing the window that launched the host. Then a terminal running a
/// program asks before it closes (Cancel keeps it), and after Settings ›
/// General Warn before quit, Cancel keeps Cate and a second Command-Q with
/// Quit ends it while the fixture runtime keeps running.
@available(macOS 14.0, *)
extension MacOSProbeInput {
    private struct AppShellReport: Encodable {
        var steps: [String] = []
        var newWindowMenu: String = ""
    }

    static func verifyAppShell(pid: Int32, report: URL, workspace: URL, data: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(270))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        var summary = AppShellReport()
        func step(_ name: String) {
            summary.steps.append(name)
            trace("app shell step passed: \(name)")
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(30))

        let environment = ProcessInfo.processInfo.environment
        if environment["CATE_NATIVE_APP_SHELL_NORMAL_QUIT"] == "1" {
            try await verifyNormalQuit(app: app, pid: pid, until: deadline)
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_CRASH_RECOVERY"] == "1" {
            try await verifyCrashRecovery(app: app, pid: pid, workspace: workspace, until: deadline)
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_BROWSER_ADDRESS"] == "1" {
            let origin = try AppShellBrowserOrigin()
            defer { origin.stop() }
            let clock = ContinuousClock()
            let port: NWEndpoint.Port = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: "the private Browser origin did not open"
            ) {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.port
            }
            let address = "http://127.0.0.1:\(port.rawValue)\(origin.page)"
            let browser = try await openAppShellBrowser(address, app: app, pid: pid, until: deadline)
            _ = try await waitForBrowserPageKeyboard(in: browser, app: app, pid: pid, until: deadline)
            try await captureAppShellPage("browser-address.png", window: browser, address: address,
                                          changed: false, origin: origin, pid: pid, report: report,
                                          until: min(deadline, clock.now.advanced(by: .seconds(20))))
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON([
                "browserAddressEnteredAndLoaded": true, "browserPageFocusedWithoutClick": true,
            ])
            return
        }
        let claimProbe = environment["CATE_NATIVE_APP_SHELL_PANEL_CLAIMS"]
        if ["browser-only", "browser-clipboard", "browser-zoom", "browser-zoom-out", "browser-zoom-burst"]
            .contains(claimProbe ?? "") {
            let clipboardOnly = claimProbe == "browser-clipboard"
            let zoomOnly = claimProbe != "browser-only"
            let zoomOut = claimProbe == "browser-zoom-out"
            let zoomSteps = claimProbe == "browser-zoom-burst" ? 3 : 1
            let origin = try AppShellBrowserOrigin(panelClaims: !clipboardOnly, clipboard: clipboardOnly)
            defer { origin.stop() }
            let clock = ContinuousClock()
            let port: NWEndpoint.Port = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: "the private Browser origin did not open"
            ) {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.port
            }
            let address = "http://127.0.0.1:\(port.rawValue)\(origin.page)"
            let window = try await openAppShellBrowser(address, app: app, pid: pid, until: deadline)
            if clipboardOnly {
                try await verifyBrowserClipboard(origin: origin, in: window, app: app, pid: pid, until: deadline)
                try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
                try MacOSWindowProbe.printJSON(["browserCopiedExactFixtureText": true, "browserPastedExactFixtureText": true])
                return
            }
            try await verifyBrowserClaims(origin: origin, in: window, workspace: workspace, app: app, pid: pid,
                                          checkFindShortcut: !zoomOnly, checkZoom: zoomOnly, zoomOut: zoomOut,
                                          zoomSteps: zoomSteps, until: deadline)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            var result = ["browserPageFocusedWithoutClick": true]
            if zoomOnly {
                result["browserZoomKeptCanvasZoom"] = true
                result["browserZoomResetKeptCanvasZoom"] = true
                if zoomSteps == 3 { result["browserZoomBurstReached150Percent"] = true }
            } else {
                result["browserReceivedUnclaimedShortcut"] = true
                result["browserReceivedModifiedAndNavigationKeys"] = true
            }
            try MacOSWindowProbe.printJSON(result)
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_MESSAGE_DIALOG"] == "1" {
            try await verifyMessageDialog(app: app, pid: pid, report: report, workspace: workspace, until: deadline)
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_CLI_REINSTALL"] == "1" {
            try await verifyCliSkillReinstall(workspace: workspace, app: app, pid: pid, until: deadline)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON([
                "reinstalledOneAgentTarget": true,
                "restoredExactSkillBytes": true,
                "keptNeighboringFile": true,
            ])
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_CLI_SETTINGS"] == "1" {
            try await verifyCliSettings(app: app, pid: pid, until: deadline)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_WORKSPACE_POPOVER"] == "1" {
            try await verifyWorkspacePopover(app: app, pid: pid)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON(["workspacePopoverAnchoredAndDismissed": true])
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_ALL_PANELS"] == "1" {
            try await verifyAllMountedPanelKinds(app: app, pid: pid, report: report)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON(["mountedNonCanvasPanels": ["terminal", "editor", "browser", "review", "surface"]])
            return
        }
        if environment["CATE_NATIVE_APP_SHELL_PALETTE_TITLES"] == "1" {
            try await verifyPalettePanelTitle(app: app, pid: pid, until: deadline)
            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON(["nativePaletteMatchedPanelTitle": true])
            return
        }
        if let dismissal = environment["CATE_NATIVE_APP_SHELL_SEARCH_DISMISSAL"] {
            guard dismissal == "match" || dismissal == "file" else {
                throw ProbeError("unknown Files search dismissal fixture")
            }
            try await verifyFilesSearchDismissal(file: dismissal == "file", app: app, pid: pid,
                                                workspace: workspace, report: report)
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON(["nativeSearchDismissed": dismissal])
            return
        }
        let welcomeSettings = environment["CATE_NATIVE_APP_SHELL_WELCOME_SETTINGS"]
        let welcomeProvidersOnly = welcomeSettings == "providers"
        let welcomeSettingsOnly = welcomeSettings == "1" || welcomeProvidersOnly
        let focusRoutingOnly = environment["CATE_NATIVE_APP_SHELL_FOCUS_ROUTING"] == "1"
        if !focusRoutingOnly && !welcomeSettingsOnly {
            try await verifyTutorial(pid: pid, report: report, data: data)
            step("Help > Show Tutorial replays the tour; Get started and Skip tour complete it")
        }

        // File > New Window, first in File with Shift-Command-N (legacy).
        guard let entry = appShellMenuItem("File", "New Window", app: app) else {
            throw ProbeError("the File menu has no New Window item")
        }
        let key = attribute(entry, kAXMenuItemCmdCharAttribute) as? String ?? ""
        let modifiers = attribute(entry, kAXMenuItemCmdModifiersAttribute) as? Int ?? -1
        summary.newWindowMenu = "\(key) \(modifiers)"
        guard key.uppercased() == "N", modifiers == 1 else {
            throw ProbeError("File > New Window shows key \(key) modifiers \(modifiers), expected Shift-Command-N")
        }
        let first = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline, activate: true).window
        try press(entry, until: deadline, name: "File > New Window")
        let second = try await newWelcomeWindow(besides: first, app: app, pid: pid, until: deadline)
        step("File > New Window opens a second main window on Welcome")
        if welcomeSettingsOnly {
            try await verifyWelcomeSettings(in: second, app: app, pid: pid)
            if welcomeProvidersOnly {
                try await verifyWelcomeProviders(in: second, app: app, pid: pid)
            }
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON([
                "nativeWelcomeSettingsHasNoScopeTabs": true,
                "nativeWelcomeProvidersAsksForWorkspace": welcomeProvidersOnly,
            ])
            return
        }

        // The new window shows the workspace the first window shows, as its
        // own client in the next document recovery slot (legacy parity).
        let name = workspace.lastPathComponent
        let row: AXUIElement = try await waitFor(until: deadline,
            failure: "the new window's Welcome does not list the open workspace") {
            try appShellButtons(in: second, pid: pid) { label in
                label == name || label.hasSuffix("/" + name)
            }.first
        }
        try press(row, until: deadline, name: "the open workspace row")
        _ = try await waitFor(until: deadline, failure: "the new window did not show the open workspace") {
            try unique(in: second, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil ? true : nil
        }
        guard try unique(in: first, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil else {
            throw ProbeError("the first window stopped showing its workspace")
        }
        step("the new window shows the workspace the first window shows")

        if focusRoutingOnly {
            try await verifyMainWindowFocusRouting(first: first, second: second, app: app, pid: pid)
            step("the View menu follows the focused main window and falls back after it closes")
            try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON(summary)
            return
        }

        try closeAppShellWindow(second, pid: pid, until: deadline)
        _ = try await waitFor(until: deadline, failure: "closing the new window left \(ownedWindowIDs(pid: pid).count) windows") {
            ownedWindowIDs(pid: pid).count == 1 ? true : nil
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        step("closing the new window keeps Cate and the first window's workspace")

        try await pressShortcut(try layoutKeyCode(for: "n"), flags: [.maskCommand, .maskShift],
                                app: app, pid: pid, until: deadline)
        let third = try await newWelcomeWindow(besides: first, app: app, pid: pid, until: deadline)
        try closeAppShellWindow(third, pid: pid, until: deadline)
        _ = try await waitFor(until: deadline, failure: "closing the Shift-Command-N window left extra windows") {
            ownedWindowIDs(pid: pid).count == 1 ? true : nil
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        step("Shift-Command-N opens another main window on Welcome")

        if ProcessInfo.processInfo.environment["CATE_NATIVE_APP_SHELL_BROWSER"] == "1" {
            try await verifyBrowserOutlivesLaunchingWindow(app: app, pid: pid, report: report,
                                                           workspace: workspace, until: deadline)
            step("a Browser page in a second window survives closing the window that launched its host")
        }
        try await verifyTerminalCloseGuard(app: app, pid: pid, until: deadline)
        step("closing a terminal that runs a program asks; Cancel keeps it and Close removes it")
        try await verifyCancelThenQuit(app: app, pid: pid, until: deadline)
        step("Warn before quit: Cancel keeps Cate, then Quit ends it")
        try MacOSWindowProbe.printJSON(summary)
    }

    private static func verifyWorkspacePopover(app: AXUIElement, pid: Int32) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(12))
        let window = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true).window
        let label = "Open Workspace…"
        let trigger: AXUIElement = try await waitFor(until: deadline, failure: "the workspace sidebar has no Open Workspace plus button") {
            try unique(in: window, pid: pid, role: kAXButtonRole, label: label)
        }
        guard let anchor = screenBounds(trigger), let frame = screenBounds(window),
              let previousPointer = CGEvent(source: nil)?.location else {
            throw ProbeError("the workspace picker fixture has no screen geometry")
        }
        defer { _ = CGWarpMouseCursorPosition(previousPointer) }
        let center = CGPoint(x: anchor.midX, y: anchor.midY)
        guard let windowID = windowAt(center), ownedWindowIDs(pid: pid).contains(windowID) else {
            throw ProbeError("the workspace picker trigger is obscured")
        }
        func send(_ kind: CGEventType, at location: CGPoint) throws {
            try DisplayState().requireInputSession()
            guard frame.contains(location), windowAt(location) == windowID,
                  NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  CGPreflightPostEventAccess(),
                  let target = focusedWindow(app, pid: pid), CFEqual(target, window),
                  let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                      mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("workspace picker input requires its focused, unobscured window")
            }
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
        }
        func pickerFrame() throws -> CGRect? {
            try appShellElements(in: window, pid: pid) {
                (attribute($0, kAXSubroleAttribute) as? String) == "AXDialog" && hasLabel($0, "Open a workspace")
            }.first.flatMap(screenBounds)
        }
        func openPicker() async throws -> CGRect {
            try send(.mouseMoved, at: center)
            try send(.leftMouseDown, at: center)
            try send(.leftMouseUp, at: center)
            return try await waitFor(until: deadline, failure: "the sidebar plus button did not open a picker in the workspace") {
                try pickerFrame()
            }
        }

        let picker = try await openPicker()
        let expectedLeft = max(frame.minX, min(anchor.minX, frame.maxX - picker.width))
        guard abs(picker.minX - expectedLeft) <= 16,
              picker.minY >= anchor.maxY - 2, picker.minY <= anchor.maxY + 24 else {
            throw ProbeError("Open Workspace is not anchored below its sidebar button: anchor \(anchor), picker \(picker)")
        }
        try send(.leftMouseDown, at: center)
        var pressed = true
        defer { if pressed { try? send(.leftMouseUp, at: center) } }
        try await clock.sleep(for: .milliseconds(150))
        guard try pickerFrame() != nil else {
            throw ProbeError("pointer down on the trigger dismissed the picker as an outside click")
        }
        try send(.leftMouseUp, at: center)
        pressed = false
        let _: Bool = try await waitFor(until: deadline, failure: "completing the trigger click did not toggle the picker closed") {
            try pickerFrame() == nil ? true : nil
        }

        let reopened = try await openPicker()
        let outside = CGPoint(x: frame.maxX - 18, y: frame.maxY - 18)
        guard !reopened.contains(outside), !anchor.contains(outside) else {
            throw ProbeError("the workspace fixture has no safe outside click point")
        }
        try send(.mouseMoved, at: outside)
        try send(.leftMouseDown, at: outside)
        try send(.leftMouseUp, at: outside)
        let _: Bool = try await waitFor(until: deadline, failure: "outside click did not dismiss the picker and keep the workspace") {
            guard try pickerFrame() == nil else { return nil }
            return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil ? true : nil
        }
    }

    private static func verifyAllMountedPanelKinds(app: AXUIElement, pid: Int32, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(35))
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        for label in ["Reveal Rendered Terminal", "Reveal Rendered Editor"] {
            try await pressDesktopControl(label, app: app, pid: pid,
                                           until: min(deadline, clock.now.advanced(by: .seconds(8))))
        }
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        let bodies = ["Focus terminal", "File contents", "Browser start page", "Review actions", "Open a surface"]
        var waiting: [String] = bodies
        do {
            let _: Bool = try await waitFor(until: deadline, failure: "not every non-Canvas panel mounted") {
                guard let window = focusedWindow(app, pid: pid), let frame = screenBounds(window) else { return nil }
                let visible = try appShellElements(in: window, pid: pid) {
                    screenBounds($0)?.intersects(frame) == true
                }
                waiting = bodies.filter { label in !visible.contains(where: { hasLabel($0, label) }) }
                guard waiting.isEmpty else { return nil }
                let errors = ["Unknown panel type", "hit an error", "Browser surface unavailable"]
                guard !visible.contains(where: { item in errors.contains(where: { hasLabel(item, $0) }) }) else {
                    throw ProbeError("one of the mounted panels exposed an error or unknown renderer")
                }
                guard visible.contains(where: {
                    hasLabel($0, "File contents")
                        && (attribute($0, kAXValueAttribute) as? String) == "CATE NATIVE RENDER PROBE\n"
                }) else {
                    waiting = ["editor fixture contents"]
                    return nil
                }
                return true
            }
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("renderer-panels.png"),
                emitSummary: false, until: clock.now.advanced(by: .seconds(5)), desktop: true)
            throw ProbeError("\(error); still waiting for \(waiting)")
        }
    }

    private static func verifyCrashRecovery(app: AXUIElement, pid: Int32, workspace: URL,
                                             until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        guard let desktop = NSRunningApplication(processIdentifier: pid)?.executableURL else {
            throw ProbeError("cannot identify the isolated crash fixture executable")
        }
        let executable = desktop.resolvingSymlinksInPath()
        let first = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline, activate: true).window
        guard let entry = appShellMenuItem("File", "New Window", app: app) else {
            throw ProbeError("the File menu has no New Window item")
        }
        try press(entry, until: deadline, name: "Open the second crash fixture window")
        let second = try await newWelcomeWindow(besides: first, app: app, pid: pid,
                                                until: min(deadline, clock.now.advanced(by: .seconds(10))))
        let name = workspace.lastPathComponent
        let row: AXUIElement = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                                                failure: "the second window did not list the isolated workspace") {
            try appShellButtons(in: second, pid: pid) { $0 == name || $0.hasSuffix("/" + name) }.first
        }
        try press(row, until: deadline, name: "Open the isolated workspace in the second window")
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                                        failure: "the second crash fixture window did not mount the workspace") {
            try unique(in: second, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") == nil ? nil : true
        }
        guard let firstFrame = screenBounds(first), let secondFrame = screenBounds(second) else {
            throw ProbeError("the two crash fixture windows had no native geometry")
        }
        var shifted = CGPoint(x: secondFrame.minX + 80, y: secondFrame.minY + 45)
        if shifted.x + secondFrame.width > (NSScreen.main?.visibleFrame.maxX ?? shifted.x) {
            shifted.x = max(0, secondFrame.minX - 80)
        }
        guard let point = AXValueCreate(.cgPoint, &shifted),
              AXUIElementSetAttributeValue(second, kAXPositionAttribute as CFString, point) == .success else {
            throw ProbeError("the second fixture window could not be moved")
        }
        let moved: CGRect = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                               failure: "the crash fixture did not establish distinct window positions") {
            guard let bounds = screenBounds(second), bounds != firstFrame, bounds != secondFrame else { return nil }
            return bounds
        }
        try await clock.sleep(for: .seconds(1))
        try DisplayState().requireInputSession()
        try auditInputFocus("crash the isolated fixture app", pid: pid, expectedWindow: second)
        guard NSRunningApplication(processIdentifier: pid)?.executableURL?.resolvingSymlinksInPath() == executable,
              kill(pid, SIGABRT) == 0 else {
            throw ProbeError("SIGABRT did not reach the isolated test app")
        }
        trace("sent SIGABRT to isolated Cate pid \(pid) with two workspace windows")
        let reopened: NSRunningApplication = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(25))), failure: "the isolated Cate app did not restart"
        ) {
            NSWorkspace.shared.runningApplications.first {
                $0.processIdentifier != pid && !$0.isTerminated
                    && $0.executableURL?.resolvingSymlinksInPath() == executable
            }
        }
        let newPID = reopened.processIdentifier
        let newApp = AXUIElementCreateApplication(newPID)
        try boundMessaging(newApp)
        func matches(_ actual: CGRect, _ expected: CGRect) -> Bool {
            abs(actual.minX - expected.minX) <= 12 && abs(actual.minY - expected.minY) <= 12
                && abs(actual.width - expected.width) <= 12 && abs(actual.height - expected.height) <= 12
        }
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(45))),
                                        failure: "the restarted app did not restore both workspaces and frames") {
            let windows = elements(newApp, kAXWindowsAttribute).filter { owns($0, pid: newPID) }
            guard windows.count == 2, windows.allSatisfy({ hasLabel($0, name + " · Cate") }),
                  try windows.allSatisfy({ try unique(in: $0, pid: newPID, role: kAXButtonRole, label: "Hide Sidebar") != nil })
            else { return nil }
            let frames = windows.compactMap(screenBounds)
            return frames.contains { matches($0, firstFrame) } && frames.contains { matches($0, moved) } ? true : nil
        }
        trace("isolated Cate pid \(newPID) restored both workspace windows and their frames")
        guard reopened.activate() else { throw ProbeError("the restarted fixture app could not take focus for cleanup") }
        let _: AXUIElement = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                failure: "the restarted fixture app did not regain a key window") {
            focusedWindow(newApp, pid: newPID)
        }
        try await quitUnwarnedAppShell(app: newApp, pid: newPID, until: deadline)
        try MacOSWindowProbe.printJSON(["signedCrashRecovery": true, "sameWorkspaceWindowsAndFrames": true])
    }

    private static func verifyNormalQuit(app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        guard let desktop = NSRunningApplication(processIdentifier: pid)?.executableURL else {
            throw ProbeError("cannot identify the isolated quit fixture executable")
        }
        let executable = desktop.resolvingSymlinksInPath().path
        func runningFixturePIDs() throws -> [pid_t] {
            let count = proc_listallpids(nil, 0)
            guard count > 0 else { throw ProbeError("cannot count native processes for the quit check") }
            var pids = [pid_t](repeating: 0, count: Int(count) + 64)
            let returned = pids.withUnsafeMutableBytes { proc_listallpids($0.baseAddress, Int32($0.count)) }
            guard returned > 0, returned < pids.count else { throw ProbeError("cannot sample native processes for the quit check") }
            return pids.prefix(Int(returned)).filter { candidate in
                var path = [UInt8](repeating: 0, count: 4096)
                let length = path.withUnsafeMutableBytes { proc_pidpath(candidate, $0.baseAddress, UInt32($0.count)) }
                return length > 0 && String(decoding: path.prefix(while: { $0 != 0 }), as: UTF8.self) == executable
            }
        }
        let clock = ContinuousClock()
        let initial: [pid_t] = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                 failure: "the signed fixture did not start its crash supervisor") {
            let candidates = try runningFixturePIDs()
            return candidates.count == 2 && candidates.contains(pid) ? candidates : nil
        }
        trace("before normal Quit, isolated Cate PIDs: \(initial.sorted())")
        try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                        failure: "a Cate process remained after normal Quit") {
            let remaining = try runningFixturePIDs()
            guard remaining.allSatisfy(initial.contains) else {
                throw ProbeError("Cate relaunched while quitting with PIDs \(remaining)")
            }
            return remaining.isEmpty ? true : nil
        }
        let quietUntil = clock.now.advanced(by: .seconds(12))
        while clock.now < quietUntil {
            try DisplayState().requireInputSession()
            let returned = try runningFixturePIDs()
            guard returned.isEmpty else { throw ProbeError("Cate returned after normal Quit with PIDs \(returned)") }
            try await clock.sleep(for: .milliseconds(150))
        }
        try MacOSWindowProbe.printJSON(["normalQuit": true, "appAndSupervisorExitedAndStayedGone": true])
    }

    private static func quitUnwarnedAppShell(app: AXUIElement, pid: Int32,
                                            until deadline: ContinuousClock.Instant) async throws {
        guard let window = focusedWindow(app, pid: pid) else {
            throw ProbeError("the private app-shell fixture lost its focused window before Quit")
        }
        try postAppShellKey(try layoutKeyCode(for: "q"), flags: .maskCommand,
                            to: window, app: app, pid: pid, until: deadline)
        let running = NSRunningApplication(processIdentifier: pid)
        let _: Bool = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(10))),
            failure: "the private app-shell fixture did not quit"
        ) { running?.isTerminated != false ? true : nil }
    }

    private static func verifyPalettePanelTitle(app: AXUIElement, pid: Int32,
                                                until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let matched = "Fixture reference manual"
        let other = "Fixture project notes"
        for title in [matched, other] {
            guard let create = appShellMenuItem("File", "New Browser", app: app) else {
                throw ProbeError("File had no New Browser item for the palette fixture")
            }
            try press(create, until: deadline, name: "New Browser")
            try await pressDesktopControl("Create new browser at position 1", app: app, pid: pid,
                                           until: min(deadline, clock.now.advanced(by: .seconds(8))))
            try await pressDesktopControl("Reveal Browser", app: app, pid: pid,
                                           until: min(deadline, clock.now.advanced(by: .seconds(8))))
            try await waitForPanelToStandStill("Browser", role: kAXRadioButtonRole, app: app, pid: pid,
                                                until: deadline)
            guard let rename = appShellMenuItem("File", "Rename Panel", app: app) else {
                throw ProbeError("File had no Rename Panel item")
            }
            try press(rename, until: deadline, name: "Rename Panel")
            try await replaceDesktopText("Panel title", role: kAXTextFieldRole, from: "Browser", to: title,
                                         app: app, pid: pid, until: min(deadline, clock.now.advanced(by: .seconds(8))))
            try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
            _ = try await desktopControl("Reveal \(title)", role: kAXButtonRole, app: app, pid: pid,
                                         until: min(deadline, clock.now.advanced(by: .seconds(8))))
        }
        guard let openPalette = appShellMenuItem("View", "Command Palette", app: app) else {
            throw ProbeError("View had no Command Palette action for the title fixture")
        }
        try press(openPalette, until: deadline, name: "View > Command Palette")
        func currentPalette() throws -> AXUIElement? {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            return try appShellElements(in: window, pid: pid) { hasLabel($0, "Command palette") }.first
        }
        let _: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the mounted command palette did not open",
            match: currentPalette
        )
        func hasPanel(_ title: String) throws -> Bool {
            guard let palette = try currentPalette() else { return false }
            return try !appShellElements(in: palette, pid: pid) { hasLabel($0, title) }.isEmpty
        }
        func type(_ query: String) async throws {
            for letter in query {
                let code: CGKeyCode = letter == " " ? 49 : try layoutKeyCode(for: letter)
                try await pressShortcut(code, flags: [], app: app, pid: pid, until: deadline)
            }
        }
        // The unfiltered virtual list starts with commands. Narrow to the two
        // unique fixture titles before checking the stricter title search.
        try await type("fixture")
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the shared title query did not show both fixture panels"
        ) {
            try hasPanel(matched) && hasPanel(other) ? true : nil
        }
        try await type(" reference manual")
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "search by title did not keep only the matching fixture panel"
        ) {
            try hasPanel(matched) && !hasPanel(other) ? true : nil
        }
    }

    private static func verifyWelcomeSettings(in window: AXUIElement, app: AXUIElement, pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(8))
        guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true else {
            throw ProbeError("the Welcome window lost focus before the Settings shortcut")
        }
        try postAppShellKey(43, flags: .maskCommand, to: window, app: app, pid: pid, until: deadline)
        let _: AXUIElement = try await waitFor(
            until: deadline, failure: "Settings did not open in the native Welcome window"
        ) {
            let query = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Search settings")
            guard let query else { return nil }
            return query
        }
        let tabs = try appShellElements(in: window, pid: pid) { element in
            let role = attribute(element, kAXRoleAttribute) as? String
            return role == "AXTabGroup" || (role == kAXRadioButtonRole
                && (hasLabel(element, "Device") || hasLabel(element, "Workspace")))
        }
        guard tabs.isEmpty else { throw ProbeError("Settings without a workspace shows scope tabs") }
    }

    private static func verifyWelcomeProviders(in window: AXUIElement, app: AXUIElement, pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(8))
        try await replaceDesktopText("Search settings", role: kAXTextFieldRole,
                                     from: "", to: "providers", app: app, pid: pid, until: deadline)
        let row: AXUIElement = try await waitFor(
            until: deadline, failure: "Welcome Settings did not offer Providers"
        ) {
            try unique(in: window, pid: pid, role: kAXButtonRole, label: "Agents")
        }
        try press(row, until: deadline, name: "Agents")
        let _: Bool = try await waitFor(
            until: deadline, failure: "Providers did not ask for a workspace from Welcome"
        ) {
            let guidance = try appShellElements(in: window, pid: pid) { element in
                attribute(element, kAXRoleAttribute) as? String == kAXStaticTextRole
                    && [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains { key in
                        (attribute(element, key) as? String)?.contains("Open a workspace") == true
                    }
            }
            return guidance.isEmpty ? nil : true
        }
        let controls = try appShellElements(in: window, pid: pid) { element in
            attribute(element, kAXRoleAttribute) as? String == kAXButtonRole
                && ["Auto", "On", "Off"].contains(where: { hasLabel(element, $0) })
        }
        guard controls.isEmpty else {
            throw ProbeError("Providers offered hook mode controls before a workspace was opened")
        }
    }

    private static func verifyFilesSearchDismissal(file: Bool, app: AXUIElement, pid: Int32,
                                                  workspace: URL, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(25))
        let first = "dismiss-a.txt"
        let second = "dismiss-b.txt"
        let query = "catedismisswitness"
        try Data("\(query) first\n\(query) second\n".utf8)
            .write(to: workspace.appendingPathComponent(first), options: .withoutOverwriting)
        try Data("\(query) control\n".utf8)
            .write(to: workspace.appendingPathComponent(second), options: .withoutOverwriting)

        let files = try await showFocusedFilesSearch(containing: first, app: app, pid: pid, until: deadline)
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        guard let search = try unique(in: files.panel, pid: pid, role: kAXTextFieldRole, label: "Search",
                                      expectedValue: ""),
              AXUIElementSetAttributeValue(search, kAXValueAttribute as CFString, query as CFString) == .success
        else {
            throw ProbeError("the focused Files panel did not accept the search text")
        }
        let firstLine = "\(first), line 1"
        let otherLine = "\(first), line 2"
        let controlLine = "\(second), line 1"
        let target = try await desktopControl(firstLine, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        for label in [otherLine, controlLine] {
            _ = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        }
        let label = file ? "Dismiss file" : "Dismiss match"
        let groupLabel = "\(first), 2 matches"
        let hoverTarget: String
        if file {
            guard let group = ownedElement(target.element, kAXParentAttribute, pid: pid),
                  hasLabel(group, groupLabel) else {
                throw ProbeError("the mounted search has no file group to dismiss")
            }
            hoverTarget = "Collapse \(first)"
        } else {
            hoverTarget = firstLine
        }
        try await hoverDesktopControl(hoverTarget, app: app, pid: pid, until: deadline)
        let action: AXUIElement
        do {
            action = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the mounted search did not expose \(label)"
            ) {
                try unique(in: target.window, pid: pid, role: kAXButtonRole, label: label)
            }
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("search-hover.png"), emitSummary: false,
                until: clock.now.advanced(by: .seconds(2)), desktop: true,
                expectedLabels: [], windowID: ownedWindowIDs(pid: pid).first
            )
            throw error
        }
        try press(action, until: deadline, name: label)
        let _: Bool = try await waitFor(
            until: deadline, failure: "\(label) did not remove only its intended search results"
        ) {
            let removed = try unique(in: target.window, pid: pid, role: kAXButtonRole, label: firstLine) == nil
            let sibling = try unique(in: target.window, pid: pid, role: kAXButtonRole, label: otherLine) != nil
            let control = try unique(in: target.window, pid: pid, role: kAXButtonRole, label: controlLine) != nil
            let groupRemoved = if file {
                try unique(in: target.window, pid: pid, role: kAXGroupRole, label: groupLabel) == nil
            } else {
                true
            }
            return removed && sibling == !file && control && groupRemoved ? true : nil
        }
    }

    private static func showFocusedFilesSearch(containing name: String, app: AXUIElement, pid: Int32,
                                               until deadline: ContinuousClock.Instant) async throws
        -> (window: AXUIElement, panel: AXUIElement) {
        let clock = ContinuousClock()
        // Honor placement, then use the sidebar's Reveal action to focus the new panel.
        try await addFilesPanel(app: app, pid: pid, until: deadline)
        let reveal = try await desktopControl("Reveal Untitled", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try press(reveal.element, until: deadline, name: "Reveal the Files panel")
        let panel: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(6))),
            failure: "the revealed Files panel did not mount its tree and claim Find in Files"
        ) {
            let panels = try filesPanels(in: reveal.window, pid: pid)
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, reveal.window) }) == true,
                  let command = appShellMenuItem("Edit", "Find in Files", app: app),
                  attribute(command, kAXEnabledAttribute) as? Bool == true,
                  panels.count == 1, let panel = panels.first?.panel,
                  try unique(in: panel, pid: pid, role: kAXButtonRole, label: name) != nil
            else { return nil }
            return panel
        }
        try await waitForPanelToStandStill("Canvas Files", role: kAXGroupRole, app: app, pid: pid,
                                            until: deadline)
        trace("Files tree mounted and Find in Files is enabled for the revealed panel")
        try await pressShortcut(try layoutKeyCode(for: "f"), flags: [.maskCommand, .maskShift],
                                app: app, pid: pid, until: deadline)
        let _: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(6))),
            failure: "Shift-Command-F did not show Search in the focused Files panel"
        ) {
            try unique(in: panel, pid: pid, role: kAXTextFieldRole, label: "Search")
        }
        trace("Find in Files opened Search in the same Files panel")
        return (reveal.window, panel)
    }

    private static func verifyMainWindowFocusRouting(first: AXUIElement, second: AXUIElement,
                                                     app: AXUIElement, pid: Int32) async throws {
        func hasSidebar(_ window: AXUIElement) throws -> Bool {
            try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil
        }

        func toggle(_ window: AXUIElement) async throws {
            let item: AXUIElement = try await waitFor(
                until: ContinuousClock().now.advanced(by: .seconds(10)),
                failure: "the focused main window had no Toggle Sidebar action"
            ) {
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      let item = appShellMenuItem("View", "Toggle Sidebar", app: app),
                      attribute(item, kAXEnabledAttribute) as? Bool == true
                else { return nil }
                return item
            }
            try press(item, until: ContinuousClock().now.advanced(by: .seconds(10)), name: "View > Toggle Sidebar")
        }

        func observe(_ detail: String, _ matches: () throws -> Bool) async throws {
            let _: Bool = try await waitFor(
                until: ContinuousClock().now.advanced(by: .seconds(10)), failure: detail
            ) { try matches() ? true : nil }
        }

        try await toggle(second)
        try await observe("Toggle Sidebar did not affect only the second main window") {
            try hasSidebar(first) && !hasSidebar(second)
        }

        _ = AXUIElementPerformAction(first, kAXRaiseAction as CFString)
        try await toggle(first)
        try await observe("raising the first main window did not move the menu action to it") {
            try !hasSidebar(first) && !hasSidebar(second)
        }
        try await toggle(first)
        try await observe("the second action did not restore just the first main window sidebar") {
            try hasSidebar(first) && !hasSidebar(second)
        }

        try closeAppShellWindow(first, pid: pid, until: ContinuousClock().now.advanced(by: .seconds(10)))
        try await observe("the surviving main window did not become focused after closure") {
            ownedWindowIDs(pid: pid).count == 1 && focusedWindow(app, pid: pid).map({ CFEqual($0, second) }) == true
        }
        try await toggle(second)
        try await observe("the surviving main window did not receive the menu action") {
            try hasSidebar(second)
        }
    }

    // MARK: Browser page across windows

    /// Opens a Browser in the launching window A, shows the workspace in a
    /// new window B, closes A and requires B's page to keep its pixels with
    /// no new document request, then to repaint from a held fetch: the page
    /// itself survived, not only its last frame.
    @MainActor
    private static func verifyBrowserOutlivesLaunchingWindow(app: AXUIElement, pid: Int32, report: URL,
                                                             workspace: URL,
                                                             until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let origin = try AppShellBrowserOrigin()
        defer { origin.stop() }
        let port: NWEndpoint.Port = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "the private Browser origin did not open"
        ) {
            if let failure = origin.failure { throw ProbeError(failure) }
            return origin.port
        }
        let address = "http://127.0.0.1:\(port.rawValue)\(origin.page)"

        let first = try await openAppShellBrowser(address, app: app, pid: pid, until: deadline)
        try await captureAppShellPage("browser-window-a.png", window: first, address: address, changed: false,
                                      origin: origin, pid: pid, report: report,
                                      until: min(deadline, clock.now.advanced(by: .seconds(20))))
        trace("window A shows the Browser page after \(origin.pageRequests) document requests")

        guard let entry = appShellMenuItem("File", "New Window", app: app) else {
            throw ProbeError("the File menu has no New Window item")
        }
        try press(entry, until: deadline, name: "File > New Window")
        let second = try await newWelcomeWindow(besides: first, app: app, pid: pid, until: deadline)
        let name = workspace.lastPathComponent
        let row: AXUIElement = try await waitFor(until: deadline,
            failure: "the new window's Welcome does not list the open workspace") {
            try appShellButtons(in: second, pid: pid) { label in
                label == name || label.hasSuffix("/" + name)
            }.first
        }
        try press(row, until: deadline, name: "the open workspace row")
        _ = try await waitFor(until: deadline, failure: "window B did not show the Browser panel") {
            try unique(in: second, pid: pid, role: kAXTextFieldRole, label: "Web address",
                       expectedValue: address) != nil ? true : nil
        }
        // Fit window B, then read the live page frame in the pixel witness.
        try await zoomCanvasToFit(app: app, pid: pid, in: second, until: deadline)
        try await captureAppShellPage("browser-window-b.png", window: second, address: address, changed: false,
                                      origin: origin, pid: pid, report: report,
                                      until: min(deadline, clock.now.advanced(by: .seconds(20))))
        let requests = origin.pageRequests
        guard (1...2).contains(requests) else {
            throw ProbeError("two windows made \(requests) document requests for one Browser page")
        }

        // Close window A, the window that launched the browser host.
        try closeAppShellWindow(first, pid: pid, until: deadline)
        _ = try await waitFor(until: deadline, failure: "closing window A left \(ownedWindowIDs(pid: pid).count) windows") {
            ownedWindowIDs(pid: pid).count == 1 ? true : nil
        }
        try await captureAppShellPage("browser-window-b-after-close.png", window: second, address: address,
                                      changed: false, origin: origin, pid: pid, report: report,
                                      until: min(deadline, clock.now.advanced(by: .seconds(10))))
        let settled = clock.now.advanced(by: .seconds(3))
        while clock.now < settled {
            if let failure = origin.failure { throw ProbeError(failure) }
            guard origin.pageRequests == requests else {
                throw ProbeError("closing window A reloaded the Browser page window B shows")
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        guard origin.heldChanges > 0 else {
            throw ProbeError("no live Browser page kept its held fetch after window A closed")
        }
        origin.releaseChanges()
        try await captureAppShellPage("browser-window-b-repainted.png", window: second, address: address,
                                      changed: true, origin: origin, pid: pid, report: report,
                                      until: min(deadline, clock.now.advanced(by: .seconds(10))))
        guard origin.pageRequests == requests, origin.failure == nil else {
            throw ProbeError("window B's Browser reloaded instead of repainting its live page")
        }
        trace("window B kept and repainted its Browser page after window A closed (\(requests) document requests)")
    }

    private static func openAppShellBrowser(_ address: String, app: AXUIElement, pid: Int32,
                                            until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        let window = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true).window
        try await pressDesktopControl("Add Browser Panel", app: app, pid: pid, until: deadline)
        let position = "Create new browser at position 1"
        let needsPlacement: Bool = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(6))),
            failure: "the Canvas neither offered a Browser placement nor showed the new address"
        ) {
            if try unique(in: window, pid: pid, role: kAXButtonRole, label: position) != nil { return true }
            if try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address",
                          expectedValue: "") != nil { return false }
            return nil
        }
        if needsPlacement {
            try await pressDesktopControl(position, app: app, pid: pid, until: deadline)
        }
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        try await openBrowserAddress(address, from: "", app: app, pid: pid, until: deadline)
        return window
    }

    /// Captures `window` until its Browser page shows the fixture's colors:
    /// blue then amber, or swapped once `changed`. An unfocused Canvas node
    /// dims the page by 22%.
    @MainActor
    private static func captureAppShellPage(_ name: String, window: AXUIElement, address: String, changed: Bool,
                                            origin: AppShellBrowserOrigin, pid: Int32, report: URL,
                                            until deadline: ContinuousClock.Instant) async throws {
        guard let id = appShellWindowID(window, pid: pid) else {
            throw ProbeError("the Browser window has no single on-screen window ID")
        }
        let blue = [29, 103, 187]
        let amber = [241, 169, 43]
        let (left, right) = changed ? (amber, blue) : (blue, amber)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent(name), emitSummary: false, until: deadline,
            desktop: true, expectedLabels: [], windowID: id,
            prepareSample: {
                if let failure = origin.failure { throw ProbeError(failure) }
                return true
            }
        ) { image, frame in
            guard try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address",
                             expectedValue: address) != nil,
                  let element = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser page"),
                  let page = screenBounds(element), page.width > 40, page.height > 40,
                  frame.contains(page) else { return false }
            return appShellPageColors(image, window: frame, region: page, left: left, right: right)
        }
    }

    private static func appShellPageColors(_ image: CGImage, window: CGRect, region: CGRect,
                                           left: [Int], right: [Int], brightness: [Double] = [1.0, 0.78]) -> Bool {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let canvas = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                                     bytesPerRow: image.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = canvas.data else { return false }
        canvas.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        func matches(_ fractions: [CGFloat], _ color: [Int], dim: Double) -> Bool {
            let expected = color.map { Int((Double($0) * dim).rounded()) }
            var correct = 0
            for y in [0.42, 0.50, 0.58] {
                let row = Int((region.minY + region.height * y - window.minY) / window.height * CGFloat(image.height))
                for x in fractions {
                    let column = Int((region.minX + region.width * x - window.minX) / window.width
                        * CGFloat(image.width))
                    guard (0..<image.height).contains(row), (0..<image.width).contains(column) else { continue }
                    let offset = 4 * (row * image.width + column)
                    if bytes[offset + 3] >= 250,
                       (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - expected[$0]) <= 8 }) {
                        correct += 1
                    }
                }
            }
            return correct >= 7
        }
        return brightness.contains { dim in
            matches([0.20, 0.25, 0.30], left, dim: dim) && matches([0.70, 0.75, 0.80], right, dim: dim)
        }
    }

    @MainActor
    private static func verifyMessageDialog(app: AXUIElement, pid: Int32, report: URL, workspace: URL,
                                             until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let panelClaims = ProcessInfo.processInfo.environment["CATE_NATIVE_APP_SHELL_PANEL_CLAIMS"] == "1"
        let menuMode = ProcessInfo.processInfo.environment["CATE_NATIVE_APP_SHELL_SHARED_MENU"]
        let menuOnly = menuMode == "only" || menuMode == "home-ax"
        if !menuOnly {
            try await enableQuitWarning(app: app, pid: pid, until: deadline)
        }
        if panelClaims {
            try await verifyFilesAndEditorClaims(workspace: workspace, app: app, pid: pid, until: deadline)
        }
        let first = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                             until: deadline).window
        let terminalsBefore = try appShellCount(in: first, pid: pid, role: kAXButtonRole, label: "Focus terminal")
        try await openRunningTerminal(in: first, after: terminalsBefore, app: app, pid: pid, until: deadline)
        if panelClaims {
            let before = try revealedPanelCount(in: first, pid: pid)
            let log = report.appendingPathComponent("probe.log")
            try postAppShellKey(try layoutKeyCode(for: "f"), flags: [.maskCommand, .maskShift],
                                to: first, app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(6))),
                failure: "the focused terminal did not log its Shift-Command-F event"
            ) {
                (try? String(contentsOf: log, encoding: .utf8))?
                    .contains("Focused terminal received Shift-Command-F") == true ? true : nil
            }
            try await clock.sleep(for: .milliseconds(300))
            try requireNoFilesPanel(in: first, count: before, pid: pid)
        }
        let sharedMenu = menuMode == "1" || menuMode == "only" || menuMode == "home-ax"
        if sharedMenu {
            try await verifySharedContextMenu(in: first, workspace: workspace, app: app, pid: pid, until: deadline,
                                              homeOnly: menuMode == "home-ax")
            if menuOnly {
                try await pressDesktopControl("Focus terminal", app: app, pid: pid, until: deadline)
                try postAppShellKey(try layoutKeyCode(for: "c"), flags: .maskControl,
                                    to: first, app: app, pid: pid, until: deadline)
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(6))),
                    failure: "the shared menu fixture's running command did not stop before Quit"
                ) {
                    try unique(in: first, pid: pid, role: kAXRadioButtonRole, label: "sleep") == nil ? true : nil
                }
                try await quitUnwarnedAppShell(app: app, pid: pid, until: deadline)
                let result = menuMode == "home-ax" ? "tabMenuHomeAXFocused" : "sharedContextMenuAccepted"
                try MacOSWindowProbe.printJSON([result: true])
                return
            }
            try await pressDesktopControl("Focus terminal", app: app, pid: pid, until: deadline)
        }
        let closeQuestion = "\u{201c}sleep\u{201d} is still running. Close this terminal?"
        let closeKey = try layoutKeyCode(for: "w")
        let interruptKey = try layoutKeyCode(for: "c")
        let quitKey = try layoutKeyCode(for: "q")
        let quitQuestion = "Quit Cate?"
        func send(_ code: CGKeyCode, _ flags: CGEventFlags = [], to window: AXUIElement? = nil) throws {
            try postAppShellKey(code, flags: flags, to: window ?? first, app: app, pid: pid, until: deadline)
        }
        func sleeping() throws -> Bool {
            try !appShellElements(in: first, pid: pid, { hasLabel($0, "sleep") }).isEmpty
        }
        func answer(_ question: String, _ button: String) async throws {
            let control = try await appShellPromptButton(question, button: button, app: app, pid: pid, until: deadline)
            try press(control, until: deadline, name: button)
        }
        func wait(_ failure: String, _ condition: () throws -> Bool) async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))), failure: failure) {
                try condition() ? true : nil
            }
        }

        try send(closeKey, .maskCommand)
        _ = try await appShellPromptButton(closeQuestion, button: "Cancel", app: app, pid: pid, until: deadline)
        try send(interruptKey, .maskControl)
        try await clock.sleep(for: .milliseconds(300))
        try send(53) // Escape
        try await wait("Escape did not dismiss the terminal close dialog") {
            messageDialog(in: first, pid: pid, titled: closeQuestion, offering: ["Close", "Cancel"]) == nil
        }
        try await clock.sleep(for: .milliseconds(300))
        guard try sleeping() else { throw ProbeError("Control-C reached the terminal under the dialog") }
        // The same key must interrupt the same PTY once the dialog releases focus.
        try send(interruptKey, .maskControl)
        try await wait("Control-C did not reach the terminal after Escape") { try !sleeping() }
        try await runTerminalSleep(in: first, app: app, pid: pid, until: deadline)

        try send(closeKey, .maskCommand)
        _ = try await appShellPromptButton(closeQuestion, button: "Close", app: app, pid: pid, until: deadline)
        // A system quit event can ask while the dialog holds keyboard focus.
        guard let running = NSRunningApplication(processIdentifier: pid), running.terminate() else {
            throw ProbeError("could not send a quit Apple Event while the terminal question was open")
        }
        let cancelQuit: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(10))),
            failure: "the quit question did not cover the terminal close question"
        ) {
            let quit = messageDialog(in: first, pid: pid, titled: quitQuestion, offering: ["Quit", "Cancel"])
                ?? messageDialog(in: first, pid: pid, titled: "Quitting stops \(workspace.lastPathComponent)",
                                 offering: ["Stop and Quit", "Cancel"])
            guard let quit else { return nil }
            return try unique(in: quit, pid: pid, role: kAXButtonRole, label: "Cancel")
        }
        try press(cancelQuit, until: deadline, name: "Cancel quit")
        try await answer(closeQuestion, "Close")
        try await wait("answering the restored question did not close the terminal") {
            try appShellCount(in: first, pid: pid, role: kAXButtonRole, label: "Focus terminal") == terminalsBefore
        }

        let origin = try AppShellBrowserOrigin(panelClaims: panelClaims)
        defer { origin.stop() }
        let port: NWEndpoint.Port = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: "the private Browser origin did not open"
        ) {
            if let failure = origin.failure { throw ProbeError(failure) }
            return origin.port
        }
        let address = "http://127.0.0.1:\(port.rawValue)\(origin.page)"
        let browserWindow = try await openAppShellBrowser(address, app: app, pid: pid, until: deadline)
        if panelClaims {
            try await verifyBrowserClaims(origin: origin, in: browserWindow, workspace: workspace,
                                          app: app, pid: pid, until: deadline)
            trace("focused panel claims passed for Files, both Editors, Terminal and Browser")
        }
        // A Browser node can sit below the quit dialog on a fitted canvas.
        // Dock it so the fixture page occupies the area behind the dialog.
        guard let moveBrowser = appShellMenuItem("Window", "Move Panel into Dock", app: app),
              let windowBounds = screenBounds(browserWindow) else {
            throw ProbeError("the Browser could not be docked for the dialog layering check")
        }
        try press(moveBrowser, until: deadline, name: "Window > Move Panel into Dock")
        try await wait("the docked Browser did not fill the area behind the quit dialog") {
            guard let page = try unique(in: browserWindow, pid: pid, role: kAXGroupRole, label: "Browser page"),
                  let bounds = screenBounds(page) else { return false }
            return bounds.contains(CGPoint(x: windowBounds.midX, y: windowBounds.minY + 160))
        }
        try await captureAppShellPage("dialog-browser-before.png", window: browserWindow, address: address,
                                      changed: false, origin: origin, pid: pid, report: report,
                                      until: min(deadline, clock.now.advanced(by: .seconds(20))))
        guard let browserWindowID = appShellWindowID(browserWindow, pid: pid) else {
            throw ProbeError("the Browser window had no unique native ID before the second window opened")
        }
        guard let newWindow = appShellMenuItem("File", "New Window", app: app) else {
            throw ProbeError("the File menu has no New Window command")
        }
        try press(newWindow, until: deadline, name: "File > New Window")
        let second = try await newWelcomeWindow(besides: browserWindow, app: app, pid: pid, until: deadline)
        guard let secondID = ownedWindowIDs(pid: pid).subtracting([browserWindowID]).first else {
            throw ProbeError("the second fixture window had no separate native ID")
        }
        let name = workspace.lastPathComponent
        let row: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(10))), failure: "the second window did not list the workspace"
        ) {
            try appShellButtons(in: second, pid: pid) { $0 == name || $0.hasSuffix("/" + name) }.first
        }
        try press(row, until: deadline, name: "Open the workspace in the second window")
        try await wait("the second window did not open the workspace") {
            try unique(in: second, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil
        }
        _ = AXUIElementPerformAction(browserWindow, kAXRaiseAction as CFString)
        try await wait("the Browser window did not regain focus") {
            focusedWindow(app, pid: pid).map { CFEqual($0, browserWindow) } == true
        }
        guard ownedWindowIDs(pid: pid).contains(browserWindowID),
              let page = try unique(in: browserWindow, pid: pid, role: kAXGroupRole, label: "Browser page"),
              let pageBounds = screenBounds(page) else {
            throw ProbeError("the original Browser page had no visible bounds just before Quit")
        }
        try send(quitKey, .maskCommand, to: browserWindow)
        _ = try await appShellPromptButton(quitQuestion, button: "Cancel", app: app, pid: pid, until: deadline)
        try await captureDialogAboveBrowser(in: browserWindow, windowID: browserWindowID, pageBounds: pageBounds,
                                           pid: pid, report: report,
                                           until: min(deadline, clock.now.advanced(by: .seconds(12))))

        guard let closeWindow = appShellMenuItem("File", "Close Window", app: app) else {
            throw ProbeError("the File menu had no Close Window action")
        }
        try auditInputFocus("close the window showing the quit question", pid: pid, expectedWindow: browserWindow)
        try press(closeWindow, until: deadline, name: "File > Close Window")
        do {
            try await wait("the asking window did not close without quitting the app") {
                let windows = ownedWindowIDs(pid: pid)
                return !running.isTerminated && !windows.contains(browserWindowID) && windows.contains(secondID)
            }
        } catch {
            let windows = ownedWindowIDs(pid: pid)
            trace("after closing the quit question's window: terminated \(running.isTerminated), "
                  + "asking window \(browserWindowID), surviving window \(secondID), open IDs \(windows.sorted())")
            for windowID in windows.intersection([browserWindowID, secondID]) {
                try? await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("dialog-after-close-\(windowID).png"),
                    emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    desktop: true, expectedLabels: [], windowID: windowID
                )
            }
            throw error
        }
        _ = AXUIElementPerformAction(second, kAXRaiseAction as CFString)
        try await wait("the surviving window did not become key") {
            focusedWindow(app, pid: pid).map { CFEqual($0, second) } == true
        }
        try send(quitKey, .maskCommand, to: second)
        try await answer(quitQuestion, "Quit")
        try await wait("answering Quit in the surviving window did not end Cate") { running.isTerminated }
        var result = [
            "escapeCanceledClose": true, "dialogKeptKeysFromTerminal": true,
            "bothStackedPromptsAnswered": true, "quitAskedAgainAfterWindowClosed": true,
            "dialogVisibleAboveBrowser": true,
        ]
        if sharedMenu { result["sharedContextMenuAccepted"] = true }
        if panelClaims {
            result["focusedFilesOpenedSearch"] = true
            result["terminalAndBrowserReceivedUnclaimedShortcut"] = true
            result["browserZoomKeptCanvasZoom"] = true
            result["commandSSavedMainAndDetachedEditors"] = true
        }
        try MacOSWindowProbe.printJSON(result)
    }

    private static func verifyFilesAndEditorClaims(workspace: URL, app: AXUIElement, pid: Int32,
                                                   until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let name = "claims-shortcut.txt"
        let file = workspace.appendingPathComponent(name)
        let before = "CATECLAIMSORIGINAL\n"
        let mainEdit = "CATECLAIMSMAIN\n"
        let detachedEdit = "CATECLAIMSDETACHED\n"
        try Data(before.utf8).write(to: file, options: .withoutOverwriting)
        let files = try await showFocusedFilesSearch(containing: name, app: app, pid: pid, until: deadline)
        guard let tree = try unique(in: files.panel, pid: pid, role: kAXButtonRole, label: "Files sidebar") else {
            throw ProbeError("the Files panel with Search had no explorer toggle")
        }
        try press(tree, until: deadline, name: "Files sidebar")
        try await pressDesktopControl(name, app: app, pid: pid, until: deadline)

        func save(from original: String, to edited: String, in window: AXUIElement) async throws {
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true else {
                throw ProbeError("the requested Editor window was not focused before editing")
            }
            try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: original, to: edited,
                                         app: app, pid: pid, until: deadline)
            try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
            guard let editor = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents"),
                  AXUIElementSetAttributeValue(editor, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success,
                  try Data(contentsOf: file) == Data(original.utf8) else {
                throw ProbeError("the Editor did not hold an unsaved draft before Command-S")
            }
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: "the Editor did not take keyboard focus"
            ) {
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      let liveEditor = try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                                                  expectedValue: edited) else { return nil }
                let focused = attribute(liveEditor, kAXFocusedAttribute) as? Bool == true
                    || ownedElement(app, kAXFocusedUIElementAttribute, pid: pid).map { CFEqual($0, liveEditor) } == true
                return focused ? true : nil
            }
            try postAppShellKey(try layoutKeyCode(for: "s"), flags: .maskCommand,
                                to: window, app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))), failure: "Command-S did not write the focused Editor's draft"
            ) {
                try Data(contentsOf: file) == Data(edited.utf8) ? true : nil
            }
        }
        try await save(from: before, to: mainEdit, in: files.window)
        guard let detach = appShellMenuItem("Window", "Move Panel into New Window", app: app) else {
            throw ProbeError("the Window menu did not offer to detach the focused Editor")
        }
        try press(detach, until: deadline, name: "Window > Move Panel into New Window")
        let detached: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(10))), failure: "the Editor did not mount in a detached window"
        ) {
            guard ownedWindowIDs(pid: pid).count == 2, let target = focusedWindow(app, pid: pid),
                  !CFEqual(target, files.window),
                  try unique(in: target, pid: pid, role: kAXTextAreaRole, label: "File contents",
                             expectedValue: mainEdit) != nil else { return nil }
            return target
        }
        try await save(from: mainEdit, to: detachedEdit, in: detached)
        trace("Command-S saved exact file bytes from both the main and detached Editors")
        try closeAppShellWindow(detached, pid: pid, until: deadline)
        var confirmedClose = false
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))), failure: "the saved detached Editor did not close"
        ) {
            if ownedWindowIDs(pid: pid).count == 1,
               focusedWindow(app, pid: pid).map({ CFEqual($0, files.window) }) == true {
                return true
            }
            if messageDialog(in: detached, pid: pid, offering: ["Save", "Don't Save", "Cancel"]) != nil {
                throw ProbeError("the detached Editor asked to save again after Command-S wrote its draft")
            }
            if !confirmedClose, let question = messageDialog(in: detached, pid: pid,
                    titled: "Close this window and its 1 panel?", offering: ["OK", "Cancel"]),
               let ok = try unique(in: question, pid: pid, role: kAXButtonRole, label: "OK") {
                try press(ok, until: deadline, name: "Close the saved detached panel")
                confirmedClose = true
            }
            return nil
        }
    }

    private static func revealedPanelCount(in window: AXUIElement, pid: Int32) throws -> Int {
        try appShellElements(in: window, pid: pid) { element in
            attribute(element, kAXRoleAttribute) as? String == kAXButtonRole
                && [kAXTitleAttribute, kAXDescriptionAttribute].contains { key in
                    (attribute(element, key) as? String)?.hasPrefix("Reveal ") == true
                }
        }.count
    }

    private static func requireNoFilesPanel(in window: AXUIElement, count: Int, pid: Int32) throws {
        guard try revealedPanelCount(in: window, pid: pid) == count,
              try filesPanels(in: window, pid: pid).isEmpty else {
            throw ProbeError("Shift-Command-F created an unclaimed Files panel")
        }
    }

    @MainActor
    private static func verifyBrowserClaims(origin: AppShellBrowserOrigin, in window: AXUIElement,
                                            workspace: URL, app: AXUIElement, pid: Int32,
                                            checkFindShortcut: Bool = true, checkZoom: Bool = true,
                                            zoomOut: Bool = false, zoomSteps: Int = 1,
                                            until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let _: AppShellBrowserOrigin.PageMetrics = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(12))), failure: "the Browser page did not report its initial viewport"
        ) {
            if let failure = origin.failure { throw ProbeError(failure) }
            return origin.metrics
        }
        let count = try revealedPanelCount(in: window, pid: pid)
        let page = try await waitForBrowserPageKeyboard(in: window, app: app, pid: pid, until: deadline)
        trace("the fixture page acquired keyboard focus without a click")
        if checkFindShortcut {
            try postAppShellKey(try layoutKeyCode(for: "f"), flags: [.maskCommand, .maskShift],
                                to: window, app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(7))), failure: "the web page did not receive Shift-Command-F"
            ) {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.findShortcutReceipts == 1 ? true : nil
            }
            try requireNoFilesPanel(in: window, count: count, pid: pid)
            let keys: [(code: CGKeyCode, flags: CGEventFlags, receipt: String)] = [
                (try layoutKeyCode(for: "k"), .maskControl, "control-k"),
                (try layoutKeyCode(for: "j"), .maskAlternate, "option"),
                (53, [], "escape"),
                (121, [], "page-down"),
            ]
            for key in keys {
                try postAppShellKey(key.code, flags: key.flags, to: window, app: app, pid: pid, until: deadline)
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(5))),
                    failure: "the web page did not receive \(key.receipt)"
                ) {
                    if let failure = origin.failure { throw ProbeError(failure) }
                    return origin.keyReceipts.contains(key.receipt) ? true : nil
                }
            }
        }
        guard checkZoom else { return }
        let zoom = try await canvasZoom(app: app, pid: pid, until: deadline)
        guard let bounds = screenBounds(page) else { throw ProbeError("the visible Browser page had no screen bounds") }
        try await clock.sleep(for: .milliseconds(200))
        guard let before = origin.metrics else { throw ProbeError("the Browser did not retain its initial viewport") }
        let zoomKey = try zoomOut ? layoutKeyCode(for: "-") : (try? layoutKeyCode(for: "=")) ?? layoutKeyCode(for: "+")
        let shortcut = zoomOut ? "Command-minus" : "Command-plus or equal"
        let document = try browserFixtureDocument(in: workspace)
        let expected = zoomOut ? 0.9 : zoomSteps == 3 ? 1.5 : 1.1
        trace("posting \(zoomSteps) \(shortcut) presses via key code \(zoomKey), Canvas \(zoom)")
        for _ in 0..<zoomSteps {
            try postAppShellKey(zoomKey, flags: .maskCommand, to: window, app: app, pid: pid, until: deadline)
        }
        func waitForPersistedZoom(_ expected: Double) async throws {
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the fixture Browser did not persist page zoom at \(Int(expected * 100))%"
            ) {
                let snapshot = try JSONDecoder().decode(BrowserFixtureDocument.self, from: Data(contentsOf: document))
                let browsers = snapshot.document.panels.values.compactMap(\.fields.browser)
                    .filter { $0.tabs.contains { $0.url.hasSuffix(origin.page) } }
                guard browsers.count == 1, let browser = browsers.first else { return nil }
                return (browser.zoom ?? 1) == expected ? true : nil
            }
        }
        try await waitForPersistedZoom(expected)
        do {
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "\(shortcut) did not zoom the live web page"
            ) {
                if let failure = origin.failure { throw ProbeError(failure) }
                guard let metrics = origin.metrics else { return nil }
                let changed = zoomOut
                    ? metrics.width > before.width || metrics.pixelRatio < before.pixelRatio
                    : metrics.width < before.width || metrics.pixelRatio > before.pixelRatio
                return changed ? true : nil
            }
        } catch {
            if let metrics = origin.metrics {
                trace("Browser viewport width \(before.width) to \(metrics.width), pixel ratio \(before.pixelRatio) to \(metrics.pixelRatio)")
            }
            if let current = try? await canvasZoom(app: app, pid: pid, until: deadline) {
                trace("Canvas zoom \(zoom) to \(current)")
            }
            throw error
        }
        let livePage = try await waitForBrowserPageKeyboard(in: window, app: app, pid: pid, until: deadline)
        guard try await canvasZoom(app: app, pid: pid, until: deadline) == zoom,
              let observed = screenBounds(livePage),
              abs(observed.width - bounds.width) <= 1, abs(observed.height - bounds.height) <= 1 else {
            throw ProbeError("the Browser zoom key also changed Canvas zoom or panel geometry")
        }
        try postAppShellKey(try layoutKeyCode(for: "0"), flags: .maskCommand, to: window, app: app, pid: pid,
                            until: deadline)
        try await waitForPersistedZoom(1)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "Command-0 did not reset the live Browser viewport"
        ) {
            if let failure = origin.failure { throw ProbeError(failure) }
            guard let metrics = origin.metrics else { return nil }
            return metrics.width == before.width && metrics.pixelRatio == before.pixelRatio ? true : nil
        }
        let resetPage = try await waitForBrowserPageKeyboard(in: window, app: app, pid: pid, until: deadline)
        guard try await canvasZoom(app: app, pid: pid, until: deadline) == zoom,
              let resetBounds = screenBounds(resetPage),
              abs(resetBounds.width - bounds.width) <= 1, abs(resetBounds.height - bounds.height) <= 1 else {
            throw ProbeError("resetting Browser zoom also changed Canvas zoom or panel geometry")
        }
        try requireNoFilesPanel(in: window, count: count, pid: pid)
    }

    @MainActor
    private static func verifyBrowserClipboard(origin: AppShellBrowserOrigin, in window: AXUIElement,
                                               app: AXUIElement, pid: Int32,
                                               until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        _ = try await waitForBrowserPageKeyboard(in: window, app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))), failure: "the clipboard fixture field did not focus"
        ) {
            if let failure = origin.failure { throw ProbeError(failure) }
            return origin.clipboardReady ? true : nil
        }
        let pasteboard = NSPasteboard.general
        let original = try ProbeClipboardSnapshot(pasteboard)
        var fixtureChange: Int?
        func checkCancellation() throws {
            if let path = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_CANCEL_FILE"],
               FileManager.default.fileExists(atPath: path) {
                throw ProbeError("signed focus audit interrupted: clipboard probe cancelled")
            }
        }
        do {
            try checkCancellation()
            try postAppShellKey(try layoutKeyCode(for: "a"), flags: .maskCommand, to: window, app: app, pid: pid,
                                until: deadline)
            try checkCancellation()
            guard pasteboard.changeCount == original.changeCount else {
                throw ProbeError("the clipboard changed before the fixture copied")
            }
            try postAppShellKey(try layoutKeyCode(for: "c"), flags: .maskCommand, to: window, app: app, pid: pid,
                                until: deadline)
            let copied: Int = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "Command-C did not copy the exact selected Browser fixture text"
            ) {
                let count = pasteboard.changeCount
                if count != original.changeCount, pasteboard.string(forType: .string) == origin.copyText,
                   pasteboard.changeCount == count {
                    fixtureChange = count
                }
                try checkCancellation()
                return fixtureChange
            }
            fixtureChange = copied
            guard pasteboard.changeCount == copied else {
                throw ProbeError("the clipboard changed before the fixture pasted")
            }
            fixtureChange = pasteboard.clearContents()
            guard pasteboard.setString(origin.pasteText, forType: .string) else {
                throw ProbeError("could not write the synthetic Browser clipboard fixture")
            }
            fixtureChange = pasteboard.changeCount
            try checkCancellation()
            try postAppShellKey(try layoutKeyCode(for: "a"), flags: .maskCommand, to: window, app: app, pid: pid,
                                until: deadline)
            try checkCancellation()
            guard pasteboard.changeCount == fixtureChange else {
                throw ProbeError("the clipboard changed before Command-V")
            }
            try postAppShellKey(try layoutKeyCode(for: "v"), flags: .maskCommand, to: window, app: app, pid: pid,
                                until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "Command-V did not paste the exact synthetic clipboard text into the Browser field"
            ) {
                try checkCancellation()
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.pastedFixture ? true : nil
            }
        } catch {
            if let fixtureChange { try original.restore(pasteboard, after: fixtureChange) }
            throw error
        }
        if let fixtureChange { try original.restore(pasteboard, after: fixtureChange) }
    }

    private static func verifySharedContextMenu(in window: AXUIElement, workspace: URL, app: AXUIElement,
                                                pid: Int32, until deadline: ContinuousClock.Instant,
                                                homeOnly: Bool) async throws {
        let clock = ContinuousClock()
        guard let frame = screenBounds(window), let originalMouse = CGEvent(source: nil)?.location else {
            throw ProbeError("the shared menu fixture has no owned window geometry")
        }
        defer { _ = CGWarpMouseCursorPosition(originalMouse) }
        func key(_ code: CGKeyCode, flags: CGEventFlags = []) throws {
            try postAppShellKey(code, flags: flags, to: window, app: app, pid: pid, until: deadline)
        }
        func menu(_ label: String) async throws -> AXUIElement {
            let menu = try await desktopControl(label, role: kAXMenuRole, app: app, pid: pid,
                                                until: min(deadline, clock.now.advanced(by: .seconds(5))))
            guard CFEqual(menu.window, window), let bounds = screenBounds(menu.element),
                  !bounds.isEmpty, frame.contains(bounds) else {
                throw ProbeError("\(label) exceeded the owned window’s edges")
            }
            return menu.element
        }
        func requireItem(_ label: String, in menu: AXUIElement) throws {
            guard try unique(in: menu, pid: pid, role: kAXMenuItemRole, label: label) != nil else {
                throw ProbeError("the shared menu did not offer \(label)")
            }
        }
        func dismiss(_ labels: [String]) async throws {
            try key(53) // Escape
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "Escape did not dismiss \(labels.joined(separator: ", "))"
            ) {
                for label in labels where try unique(in: window, pid: pid, role: kAXMenuRole, label: label) != nil {
                    return nil
                }
                return true
            }
        }
        func click(_ element: AXUIElement, at point: CGPoint? = nil) async throws {
            guard let bounds = screenBounds(element) else { throw ProbeError("the menu trigger has no bounds") }
            try await postContextMenuClick(on: (window, element), at: point ?? CGPoint(x: bounds.midX, y: bounds.midY),
                                           app: app, pid: pid)
        }
        func navigableRows(in menu: AXUIElement) throws -> [AXUIElement] {
            try appShellElements(in: menu, pid: pid) {
                attribute($0, kAXRoleAttribute) as? String == kAXMenuItemRole
                    && attribute($0, kAXEnabledAttribute) as? Bool != false
            }
        }
        func focus(_ index: Int, after keyName: String) async throws {
            var tabMenuOpen = false
            var focusedRole = "none"
            var focusedLabel = "none"
            do {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    failure: "\(keyName) did not focus Tab Menu row \(index + 1)"
                ) {
                    let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                    focusedRole = focused.flatMap { attribute($0, kAXRoleAttribute) as? String } ?? "none"
                    focusedLabel = focused.flatMap { element in
                        [kAXTitleAttribute, kAXDescriptionAttribute]
                            .compactMap { attribute(element, $0) as? String }
                            .first { !$0.isEmpty }
                    } ?? "none"
                    let liveMenu = try unique(in: window, pid: pid, role: kAXMenuRole, label: "Tab Menu")
                    tabMenuOpen = liveMenu != nil
                    guard let liveMenu, let focused else { return nil }
                    let rows = try navigableRows(in: liveMenu)
                    guard rows.indices.contains(index), CFEqual(focused, rows[index]) else { return nil }
                    return true
                }
            } catch {
                trace("Tab Menu focus after \(keyName): open \(tabMenuOpen), focused role \(focusedRole), label \(focusedLabel)")
                throw error
            }
        }

        if homeOnly {
            guard let dock = appShellMenuItem("Window", "Move Panel into Dock", app: app) else {
                throw ProbeError("the Tab Menu fixture could not dock the focused Terminal")
            }
            try press(dock, until: deadline, name: "Window > Move Panel into Dock")
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the Terminal did not mount as the main window's new tab"
            ) {
                guard let canvas = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "Fixture Canvas"),
                      let tabs = ownedElement(canvas, kAXParentAttribute, pid: pid) else { return nil }
                return try unique(in: tabs, pid: pid, role: kAXRadioButtonRole, label: "sleep") != nil ? true : nil
            }
        }
        let tab = try await desktopControl("sleep", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        try await click(tab.element)
        let tabMenu = try await menu("Tab Menu")
        try requireItem("Rename Panel", in: tabMenu)
        try requireItem("Close Panel", in: tabMenu)
        guard try navigableRows(in: tabMenu).count >= 2 else {
            throw ProbeError("the tab menu did not offer two navigable actions")
        }
        try key(115) // Home
        try await focus(0, after: "Home")
        if homeOnly {
            try await dismiss(["Tab Menu"])
            return
        }
        try key(125) // Down
        try await focus(1, after: "Down")
        try key(126) // Up
        try await focus(0, after: "Up")
        try key(try layoutKeyCode(for: "c"), flags: .maskControl)
        try await dismiss(["Tab Menu"])
        try await clock.sleep(for: .milliseconds(300))
        guard try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "sleep") != nil else {
            throw ProbeError("Control-C reached the terminal under the context menu")
        }

        guard let tabBounds = screenBounds(tab.element),
              let strip = try appShellElements(in: window, pid: pid, { hasLabel($0, "Canvas node title bar") })
                .compactMap({ element in screenBounds(element).map { (element, $0) } })
                .filter({ $0.1.minX < tabBounds.midX && tabBounds.midX < $0.1.maxX
                    && abs($0.1.maxY - tabBounds.minY) < 14 })
                .min(by: { abs($0.1.maxY - tabBounds.minY) < abs($1.1.maxY - tabBounds.minY) })
        else { throw ProbeError("the terminal tab's node title bar was not mounted") }
        try await click(strip.0, at: CGPoint(x: strip.1.minX + 8, y: strip.1.midY))
        try requireItem("Rename Panel", in: try await menu("Node Menu"))
        try await dismiss(["Node Menu"])

        let row = try await desktopControl(workspace.path, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await click(row.element)
        try requireItem("Rename Workspace", in: try await menu("Workspace Menu"))
        try await dismiss(["Workspace Menu"])

        let canvas = try await desktopControl("Fixture Canvas", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        guard let bar = ownedElement(canvas.element, kAXParentAttribute, pid: pid),
              attribute(bar, kAXRoleAttribute) as? String == kAXTabGroupRole,
              let barBounds = screenBounds(bar) else { throw ProbeError("the main tab bar was not mounted") }
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        let edge = stride(from: min(barBounds.maxX, frame.maxX) - 6, through: frame.maxX - 160, by: -8.0)
            .map { CGPoint(x: $0, y: barBounds.midY) }
            .first { point in
                var hit: AXUIElement?
                return barBounds.contains(point)
                    && AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success
                    && hit.map { CFEqual($0, bar) } == true
            }
        guard let edge else { throw ProbeError("the main tab bar had no empty target near the right window edge") }
        try await click(bar, at: edge)
        let barMenu = try await menu("Tab Bar Menu")
        guard let menuBounds = screenBounds(barMenu), edge.x + menuBounds.width > frame.maxX else {
            throw ProbeError("the right-edge click did not exercise menu clamping")
        }
        try requireItem("Close All Tabs", in: barMenu)
        try key(115) // Home selects New Tab.
        try key(124) // Right opens its submenu.
        try requireItem("Terminal", in: try await menu("New Tab"))
        try await dismiss(["New Tab", "Tab Bar Menu"])
        trace("shared menu accepted on the terminal tab, canvas node and workspace row, with its submenu clamped at the window edge")
    }

    @MainActor
    private static func captureDialogAboveBrowser(in window: AXUIElement, windowID: CGWindowID, pageBounds: CGRect,
                                                  pid: Int32, report: URL,
                                                  until deadline: ContinuousClock.Instant) async throws {
        guard ownedWindowIDs(pid: pid).contains(windowID),
              let dialog = messageDialog(in: window, pid: pid, titled: "Quit Cate?", offering: ["Quit", "Cancel"]),
              let card = screenBounds(dialog) else {
            throw ProbeError("the quit dialog did not expose its card bounds in the original Browser window")
        }
        let cardOverlap = pageBounds.intersection(card.insetBy(dx: 4, dy: 4))
        let leftPage = CGRect(x: pageBounds.minX, y: pageBounds.minY,
                              width: pageBounds.width / 2, height: pageBounds.height)
        let rightPage = leftPage.offsetBy(dx: leftPage.width, dy: 0)
        let leftOverlap = cardOverlap.intersection(leftPage)
        let rightOverlap = cardOverlap.intersection(rightPage)
        let leftWidth = leftOverlap.isNull ? 0 : leftOverlap.width
        let rightWidth = rightOverlap.isNull ? 0 : rightOverlap.width
        let beneath = leftWidth >= rightWidth ? leftOverlap : rightOverlap
        let belowTop = max(pageBounds.minY, card.maxY + 8)
        let below = CGRect(x: pageBounds.minX, y: belowTop,
                           width: pageBounds.width, height: pageBounds.maxY - belowTop)
        guard !beneath.isNull, beneath.width >= 16,
              beneath.height >= 12, pageBounds.maxY - belowTop >= 24 else {
            throw ProbeError("the quit dialog did not overlap the Browser page with painted page left below it. "
                             + "Card \(card), page \(pageBounds)")
        }
        let blue = [29, 103, 187]
        let amber = [241, 169, 43]
        let coveredColor = leftWidth >= rightWidth ? blue : amber
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dialog-above-browser.png"),
            emitSummary: false, until: deadline, desktop: true, expectedLabels: [], windowID: windowID,
            pixelWitness: { image, frame in
                let visible = Array(stride(from: 0.30, through: 1.0, by: 0.05))
                return frame.contains(beneath) && frame.contains(below)
                    && appShellPageColors(image, window: frame, region: below, left: blue, right: amber, brightness: visible)
                    && !appShellPageColors(image, window: frame, region: beneath,
                                            left: coveredColor, right: coveredColor, brightness: visible)
            })
    }

    static func appShellWindowID(_ window: AXUIElement, pid: Int32) -> CGWindowID? {
        guard let bounds = screenBounds(window),
              let records = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                       kCGNullWindowID) as? [[String: Any]] else { return nil }
        let matches: [CGWindowID] = records.compactMap { record in
            guard record[kCGWindowOwnerPID as String] as? Int32 == pid,
                  record[kCGWindowLayer as String] as? Int == 0,
                  let raw = record[kCGWindowBounds as String] as? [String: Any],
                  let frame = CGRect(dictionaryRepresentation: raw as CFDictionary),
                  abs(frame.minX - bounds.minX) <= 1, abs(frame.minY - bounds.minY) <= 1,
                  abs(frame.width - bounds.width) <= 1, abs(frame.height - bounds.height) <= 1 else { return nil }
            return record[kCGWindowNumber as String] as? UInt32
        }
        return matches.count == 1 ? matches.first : nil
    }

    /// Posts a key to Cate once `window` is focused (any number of windows).
    private static func postAppShellKey(_ code: CGKeyCode, character: UInt16? = nil, flags: CGEventFlags = [],
                                        to window: AXUIElement, app: AXUIElement, pid: Int32,
                                        until deadline: ContinuousClock.Instant) throws {
        try DisplayState().requireInputSession()
        guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
              let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
              let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
            throw ProbeError("the key's target Cate window is not focused")
        }
        down.flags = flags
        up.flags = flags
        if var character {
            down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
        }
        try postAuditedKeys(down, up, pid: pid, in: window)
    }

    // MARK: Terminal close guard

    /// A new terminal runs `sleep`; closing it with Command-W asks first.
    /// Cancel keeps the terminal and its program, Close removes it.
    private static func verifyTerminalCloseGuard(app: AXUIElement, pid: Int32,
                                                 until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let window = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true).window
        let terminalsBefore = try appShellCount(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal")
        try await openRunningTerminal(in: window, after: terminalsBefore, app: app, pid: pid, until: deadline)
        let question = "\u{201c}sleep\u{201d} is still running. Close this terminal?"
        try postAppShellKey(try layoutKeyCode(for: "w"), flags: .maskCommand, to: window, app: app, pid: pid,
                            until: deadline)
        try press(try await appShellPromptButton(question, button: "Cancel", app: app, pid: pid, until: deadline),
                  until: deadline, name: "Cancel")
        try await clock.sleep(for: .seconds(1))
        guard try appShellCount(in: window, pid: pid, role: kAXButtonRole,
                                label: "Focus terminal") == terminalsBefore + 1,
              try !appShellElements(in: window, pid: pid, { hasLabel($0, "sleep") }).isEmpty else {
            throw ProbeError("Cancel did not keep the terminal and its running program")
        }
        try postAppShellKey(try layoutKeyCode(for: "w"), flags: .maskCommand, to: window, app: app, pid: pid,
                            until: deadline)
        try press(try await appShellPromptButton(question, button: "Close", app: app, pid: pid, until: deadline),
                  until: deadline, name: "Close")
        _ = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                              failure: "Close did not remove the running terminal") {
            try appShellCount(in: window, pid: pid, role: kAXButtonRole,
                              label: "Focus terminal") == terminalsBefore ? true : nil
        }
    }

    private static func openRunningTerminal(in window: AXUIElement, after terminalsBefore: Int,
                                            app: AXUIElement, pid: Int32,
                                            until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        if let spot = try? await desktopControl("Create new terminal at position 1", role: kAXButtonRole,
                                                app: app, pid: pid, until: deadline,
                                                maximumWait: .seconds(3)) {
            try press(spot.element, until: deadline, name: "Create new terminal at position 1")
        }
        let focus: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(15))),
            failure: "Add Terminal did not show a new terminal"
        ) {
            guard try appShellCount(in: window, pid: pid, role: kAXButtonRole,
                                    label: "Focus terminal") == terminalsBefore + 1 else { return nil }
            return try appShellElements(in: window, pid: pid) { element in
                attribute(element, kAXRoleAttribute) as? String == kAXButtonRole && hasLabel(element, "Focus terminal")
            }.last
        }
        try press(focus, until: deadline, name: "Focus terminal")
        try await clock.sleep(for: .seconds(2))
        try await runTerminalSleep(in: window, app: app, pid: pid, until: deadline)
    }

    private static func runTerminalSleep(in window: AXUIElement, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        for character in "sleep 600" {
            let code: CGKeyCode = character == " " ? 49 : try layoutKeyCode(for: character)
            try postAppShellKey(code, character: character.utf16.first, to: window, app: app, pid: pid,
                                until: deadline)
        }
        try postAppShellKey(36, to: window, app: app, pid: pid, until: deadline)
        // The tab of a default-titled terminal names its foreground program.
        _ = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(15))),
                              failure: "the new terminal's tab did not name its running sleep") {
            try appShellElements(in: window, pid: pid) { hasLabel($0, "sleep") }.first
        }
    }

    // MARK: Cancel, then Quit

    /// Turns on Settings › General Warn before quit. Command-Q asks; Cancel
    /// keeps Cate. A second Command-Q asks again and Quit ends the process.
    private static func verifyCancelThenQuit(app: AXUIElement, pid: Int32,
                                             until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        try await enableQuitWarning(app: app, pid: pid, until: deadline)
        let quitKey = try layoutKeyCode(for: "q")
        try await pressShortcut(quitKey, app: app, pid: pid, until: deadline)
        try press(try await appShellPromptButton("Quit Cate?", button: "Cancel", app: app, pid: pid,
                                                 until: deadline), until: deadline, name: "Cancel")
        try await clock.sleep(for: .seconds(1))
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        guard kill(pid, 0) == 0 else { throw ProbeError("Cancel on the quit question still quit Cate") }

        try await pressShortcut(quitKey, app: app, pid: pid, until: deadline)
        try press(try await appShellPromptButton("Quit Cate?", button: "Quit", app: app, pid: pid,
                                                 until: deadline), until: deadline, name: "Quit")
        let running = NSRunningApplication(processIdentifier: pid)
        _ = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                              failure: "Quit after an earlier Cancel did not end Cate") {
            running?.isTerminated != false ? true : nil
        }
    }

    private static func enableQuitWarning(app: AXUIElement, pid: Int32,
                                          until deadline: ContinuousClock.Instant) async throws {
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
        try await pressDesktopControl("General", app: app, pid: pid, until: deadline)
        let warn: AXUIElement = try await waitFor(until: deadline, failure: "Settings has no Warn before quit") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            return try appShellElements(in: window, pid: pid) { hasLabel($0, "Warn before quit") }.first
        }
        func warns(_ element: AXUIElement) -> Bool {
            let value = attribute(element, kAXValueAttribute)
            return value as? Bool == true || value as? Int == 1
        }
        if !warns(warn) {
            try press(warn, until: deadline, name: "Warn before quit")
        }
        let _: Bool = try await waitFor(until: deadline, failure: "Warn before quit did not turn on") {
            guard let window = focusedWindow(app, pid: pid),
                  let element = try appShellElements(in: window, pid: pid, { hasLabel($0, "Warn before quit") }).first
            else { return nil }
            return warns(element) ? true : nil
        }
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
    }

    /// The `button` of the prompt asking `question`, once it shows.
    private static func appShellPromptButton(_ question: String, button: String, app: AXUIElement, pid: Int32,
                                             until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                          failure: "no prompt asked \"\(question)\"") {
            guard let window = focusedWindow(app, pid: pid),
                  let dialog = messageDialog(in: window, pid: pid, titled: question, offering: [button])
            else { return nil }
            return try unique(in: dialog, pid: pid, role: kAXButtonRole, label: button)
        }
    }

    private static func appShellElements(in window: AXUIElement, pid: Int32,
                                         _ matches: (AXUIElement) -> Bool) throws -> [AXUIElement] {
        var pending = [window]
        var found: [AXUIElement] = []
        var visited = 0
        while !pending.isEmpty {
            let element = pending.removeFirst()
            guard owns(element, pid: pid) else { continue }
            visited += 1
            guard visited < 8192 else { throw ProbeError("the probe Accessibility tree exceeded its node budget") }
            if matches(element) { found.append(element) }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return found
    }

    private static func appShellCount(in window: AXUIElement, pid: Int32, role: String, label: String) throws -> Int {
        try appShellElements(in: window, pid: pid) { element in
            attribute(element, kAXRoleAttribute) as? String == role && hasLabel(element, label)
        }.count
    }

    /// The other focused main window, once it shows Welcome's Open Folder….
    private static func newWelcomeWindow(besides first: AXUIElement, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(until: deadline, failure: "no second main window showed Welcome") {
            guard ownedWindowIDs(pid: pid).count == 2,
                  let window = focusedWindow(app, pid: pid), !CFEqual(window, first),
                  (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
                  let open = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Open Folder…"),
                  attribute(open, kAXEnabledAttribute) as? Bool == true else { return nil }
            return window
        }
    }

    private static func closeAppShellWindow(_ window: AXUIElement, pid: Int32,
                                            until deadline: ContinuousClock.Instant) throws {
        guard let close = ownedElement(window, kAXCloseButtonAttribute, pid: pid) else {
            throw ProbeError("the new window has no close button")
        }
        try press(close, until: deadline, name: "the new window's close button")
    }

    static func appShellMenuItem(_ menu: String, _ item: String, app: AXUIElement) -> AXUIElement? {
        guard let raw = attribute(app, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
            return nil
        }
        let bar = raw as! AXUIElement
        for top in attribute(bar, kAXChildrenAttribute) as? [AXUIElement] ?? []
        where attribute(top, kAXTitleAttribute) as? String == menu {
            for list in attribute(top, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
                for entry in attribute(list, kAXChildrenAttribute) as? [AXUIElement] ?? []
                where attribute(entry, kAXTitleAttribute) as? String == item {
                    return entry
                }
            }
        }
        return nil
    }

    /// Enabled buttons in `window` whose label passes `matches`, in tree order.
    private static func appShellButtons(in window: AXUIElement, pid: Int32,
                                        _ matches: (String) -> Bool) throws -> [AXUIElement] {
        var pending = [window]
        var found: [AXUIElement] = []
        var visited = 0
        while !pending.isEmpty {
            let element = pending.removeFirst()
            guard owns(element, pid: pid) else { continue }
            visited += 1
            guard visited < 2048 else { throw ProbeError("the probe Accessibility tree exceeded its node budget") }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
               attribute(element, kAXEnabledAttribute) as? Bool == true,
               [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: {
                   (attribute(element, $0) as? String).map(matches) == true
               }) {
                found.append(element)
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return found
    }
}

/// A private loopback origin for the cross-window Browser witness. Its page
/// is blue then amber and fetches `<page>/change`, which the origin holds
/// until `releaseChanges`; "paint" swaps the two colors. Any other request
/// fails the probe.
@MainActor
private final class AppShellBrowserOrigin {
    struct PageMetrics {
        let width: Int
        let pixelRatio: Double
    }

    let page = "/app-shell-" + UUID().uuidString.lowercased()
    let copyText = "cate-copy-" + UUID().uuidString.lowercased()
    let pasteText = "cate-paste-" + UUID().uuidString.lowercased()
    private let panelClaims: Bool
    private let clipboard: Bool
    private let listener: NWListener
    private let queue = DispatchQueue(label: "cate.fixture.app-shell-browser")
    private var connections: [ObjectIdentifier: NWConnection] = [:]
    private var held: [NWConnection] = []
    private(set) var port: NWEndpoint.Port?
    private(set) var pageRequests = 0
    private(set) var findShortcutReceipts = 0
    private(set) var keyReceipts: Set<String> = []
    private(set) var clipboardReady = false
    private(set) var pastedFixture = false
    private(set) var metrics: PageMetrics?
    private(set) var failure: String?
    var heldChanges: Int { held.count }

    init(panelClaims: Bool = false, clipboard: Bool = false) throws {
        self.panelClaims = panelClaims
        self.clipboard = clipboard
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
        listener.stateUpdateHandler = { [weak self] state in
            Task { @MainActor in
                guard let self else { return }
                switch state {
                case .ready: self.port = self.listener.port
                case .failed(let error): self.failure = "private HTTP listener failed: \(error)"
                default: break
                }
            }
        }
        listener.newConnectionHandler = { [weak self] connection in
            Task { @MainActor in
                guard let self, self.connections.count < 16 else {
                    connection.cancel()
                    return
                }
                self.connections[ObjectIdentifier(connection)] = connection
                connection.start(queue: self.queue)
                self.read(connection, bytes: Data())
            }
        }
        listener.start(queue: queue)
    }

    func stop() {
        listener.cancel()
        for connection in connections.values { connection.cancel() }
        connections.removeAll()
        held.removeAll()
    }

    func releaseChanges() {
        let waiting = held
        held.removeAll()
        for connection in waiting { send(connection, contentType: "text/plain", body: "paint") }
    }

    private func read(_ connection: NWConnection, bytes: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 4097 - bytes.count) {
            [weak self] incoming, _, complete, error in
            Task { @MainActor in
                guard let self else { return }
                var request = bytes
                if let incoming { request.append(incoming) }
                if let end = request.range(of: Data("\r\n\r\n".utf8)) {
                    self.handle(connection, headers: request[..<end.lowerBound])
                } else if error != nil || complete || request.count > 4096 {
                    // A page retired mid-request; only a full request counts.
                    connection.cancel()
                } else {
                    self.read(connection, bytes: request)
                }
            }
        }
    }

    private func handle(_ connection: NWConnection, headers: Data) {
        let line = String(data: headers, encoding: .utf8)?.components(separatedBy: "\r\n").first ?? ""
        if line == "GET \(page) HTTP/1.1" {
            pageRequests += 1
            let claimsScript = panelClaims ? """
                addEventListener('keydown', event => {
                    if ((event.code === 'KeyF' || event.key.toLowerCase() === 'f') &&
                        event.metaKey && event.shiftKey && !event.repeat) {
                        event.preventDefault();
                        fetch('\(page)/find-shortcut');
                    }
                    let receipt;
                    if (event.ctrlKey && !event.altKey && !event.metaKey && event.key.toLowerCase() === 'k') {
                        receipt = 'control-k';
                    } else if (event.altKey && !event.ctrlKey && !event.metaKey) {
                        receipt = 'option';
                    } else if (event.key === 'Escape') {
                        receipt = 'escape';
                    } else if (event.key === 'PageDown') {
                        receipt = 'page-down';
                    }
                    if (receipt) fetch('\(page)/key/' + receipt);
                });
                let last = '';
                function reportViewport() {
                    const viewport = innerWidth + '/' + devicePixelRatio;
                    if (viewport === last) return;
                    last = viewport;
                    fetch('\(page)/viewport/' + viewport);
                }
                reportViewport();
                setInterval(reportViewport, 100);
                """ : ""
            let clipboardField = clipboard ? """
                <input id="clipboard" aria-label="Clipboard fixture" value="\(copyText)">
                <script>
                const field = document.getElementById('clipboard');
                field.addEventListener('focus', () => fetch('\(page)/clipboard-ready'), {once: true});
                field.addEventListener('input', () => {
                    if (field.value === '\(pasteText)') fetch('\(page)/clipboard-pasted');
                });
                field.focus();
                </script>
                """ : ""
            send(connection, contentType: "text/html; charset=utf-8", body: """
                <!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
                <style>html{background:#1d67bb}body{margin:0}
                aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
                html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}</style><aside></aside>
                \(clipboardField)
                <script>fetch('\(page)/change').then(r=>r.text()).then(body=>{
                if(body==='paint')document.documentElement.classList.add('changed')});
                \(claimsScript)</script>
                """)
        } else if line == "GET \(page)/change HTTP/1.1" {
            held.append(connection)
        } else if panelClaims && line == "GET \(page)/find-shortcut HTTP/1.1" {
            findShortcutReceipts += 1
            send(connection, contentType: "text/plain", body: "ok")
        } else if panelClaims && line.hasPrefix("GET \(page)/key/") && line.hasSuffix(" HTTP/1.1") {
            let receipt = String(line.dropFirst("GET \(page)/key/".count).dropLast(" HTTP/1.1".count))
            keyReceipts.insert(receipt)
            send(connection, contentType: "text/plain", body: "ok")
        } else if clipboard && line == "GET \(page)/clipboard-ready HTTP/1.1" {
            clipboardReady = true
            send(connection, contentType: "text/plain", body: "ok")
        } else if clipboard && line == "GET \(page)/clipboard-pasted HTTP/1.1" {
            pastedFixture = true
            send(connection, contentType: "text/plain", body: "ok")
        } else if panelClaims && line.hasPrefix("GET \(page)/viewport/") && line.hasSuffix(" HTTP/1.1") {
            let values = line.dropFirst("GET \(page)/viewport/".count).dropLast(" HTTP/1.1".count).split(separator: "/")
            guard values.count == 2, let width = Int(values[0]), width > 0,
                  let ratio = Double(values[1]), ratio.isFinite, ratio > 0 else {
                failure = "the Browser reported an invalid viewport"
                connection.cancel()
                return
            }
            metrics = PageMetrics(width: width, pixelRatio: ratio)
            send(connection, contentType: "text/plain", body: "ok")
        } else {
            failure = "unexpected Browser request: \(line)"
            connection.cancel()
        }
    }

    private func send(_ connection: NWConnection, contentType: String, body: String) {
        let data = Data(body.utf8)
        let header = "HTTP/1.1 200 OK\r\nContent-Type: \(contentType)\r\nContent-Length: \(data.count)\r\n" +
            "Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        let id = ObjectIdentifier(connection)
        connection.send(content: Data(header.utf8) + data, completion: .contentProcessed { [weak self] _ in
            connection.cancel()
            Task { @MainActor in
                self?.connections.removeValue(forKey: id)
            }
        })
    }
}
