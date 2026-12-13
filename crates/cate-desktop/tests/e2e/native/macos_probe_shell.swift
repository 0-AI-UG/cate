import AppKit
import ApplicationServices
import Foundation
import Vision

/// The app shell: the menu bar (legacy order and keys), its items and
/// shortcuts driving the sidebar, Settings, palette, What's New, canvas
/// zoom, new panels, Close Panel and Find in Files, then the sidebar's
/// workspace and panel row menus.
@available(macOS 14.0, *)
extension MacOSProbeInput {
    private struct ShellReport: Encodable {
        var menuBar: [String: [String]] = [:]
        var steps: [String] = []
    }

    static func verifyShell(pid: Int32, report: URL, workspace: URL) async throws {
        if ProcessInfo.processInfo.environment["CATE_NATIVE_SHELL_CANVAS_ZOOM"] == "1" {
            try await verifyCanvasZoom(pid: pid)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_SHARED_SURFACES"] == "1" {
            try await verifySharedSurfaces(pid: pid)
            return
        }
        if let probe = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_CANVAS_CAPTURE"] {
            try await verifyCanvasCapture(pid: pid, workspace: workspace, probe: probe)
            return
        }
        if let probe = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_MARKDOWN_CLIPBOARD"] {
            try await verifyMarkdownClipboard(pid: pid, workspace: workspace, probe: probe, verifyCopy: false)
            return
        }
        if let probe = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_MARKDOWN_COPY_FEEDBACK"] {
            try await verifyMarkdownClipboard(pid: pid, workspace: workspace, probe: probe, verifyCopy: true)
            return
        }
        if let menuCase = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_BROWSER_MENU_CASE"] {
            try await verifyBrowserMenu(pid: pid, menuCase: menuCase)
            return
        }
        if let source = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_PASSWORD_IMPORT_ROOT"] {
            try await verifyPasswordImportSettings(pid: pid, workspace: workspace, report: report,
                                                   source: URL(fileURLWithPath: source, isDirectory: true))
            return
        }
        switch ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_AGENT_LAUNCHER"] {
        case "1":
            try await verifyEmptyAgentLauncher(pid: pid, report: report)
            return
        case "setup-navigation":
            try await verifySetupNavigation(pid: pid, workspace: workspace)
            return
        default:
            break
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(110))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        var summary = ShellReport()
        func step(_ name: String) {
            summary.steps.append(name)
            trace("shell step passed: \(name)")
        }
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(30))

        // The application menu title follows the signed bundle, while the
        // feature menus have a fixed order and retain their legacy shortcuts.
        let menus = menuBar(app)
        let names = menus.map(\.name)
        let featureMenus = ["File", "Edit", "View", "Go", "Panel", "Window", "Help"]
        guard names.count >= featureMenus.count + 2,
              Array(names.dropFirst(2).prefix(featureMenus.count)) == featureMenus else {
            throw ProbeError("the menu bar is not in product order: \(names)")
        }
        let expected: [(String, String, String, Int)] = [
            ("File", "New Files Panel", "N", 0), ("File", "New Terminal", "T", 0),
            ("File", "New Browser", "B", 1), ("File", "Open Workspace…", "O", 0),
            ("File", "Open Folder…", "O", 1), ("File", "Save", "S", 0), ("File", "Close Panel", "W", 0),
            ("Edit", "Undo", "Z", 0), ("Edit", "Redo", "Z", 1), ("Edit", "Find in Files", "F", 1),
            ("View", "Command Palette", "K", 0), ("View", "Toggle Sidebar", "B", 0),
            ("View", "Zoom In", "=", 0), ("View", "Zoom Out", "-", 0), ("View", "Reset Zoom", "0", 0),
            ("View", "Zoom to Fit", "1", 0), ("View", "Toggle Minimap", "M", 1),
        ]
        for (menu, item, key, modifiers) in expected {
            guard let found = menus.first(where: { $0.name == menu })?.items.first(where: { $0.title == item }) else {
                throw ProbeError("the \(menu) menu has no \(item) item")
            }
            guard found.key.uppercased() == key, found.modifiers == modifiers else {
                throw ProbeError("\(menu) > \(item) shows key \(found.key) modifiers \(found.modifiers), expected \(key) \(modifiers)")
            }
        }
        for (menu, item) in [("Go", "Next Panel"), ("Go", "Previous Panel"), ("View", "Enter Full Screen"),
                             ("Window", "Main Window")] {
            guard menus.first(where: { $0.name == menu })?.items.contains(where: { $0.title == item }) == true else {
                throw ProbeError("the \(menu) menu has no \(item) item")
            }
        }
        for menu in menus.dropFirst() {
            summary.menuBar[menu.name] = menu.items.map { item in
                item.key.isEmpty ? item.title : "\(item.title) [\(item.key) \(item.modifiers)]"
            }
        }
        step("menu bar order and keys")

        try await pressMenu("View", "Toggle Sidebar", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Show Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(11, app: app, pid: pid, until: deadline) // Command-B
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        step("View > Toggle Sidebar and Command-B")

        let priorFocus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
        try await pressMenu(names[1], "Settings…", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Appearance", present: true, app: app, pid: pid, until: deadline)
        try await verifyOverlayTabCycle("Settings", app: app, pid: pid, until: deadline)
        let settingsSearch = try await desktopControl("Search settings", role: kAXTextFieldRole,
                                                       app: app, pid: pid, until: deadline)
        guard AXUIElementSetAttributeValue(settingsSearch.element, kAXFocusedAttribute as CFString,
                                           kCFBooleanTrue) == .success else {
            throw ProbeError("Settings search did not accept native focus")
        }
        try await pressShortcut(try layoutKeyCode(for: "z"), flags: [], app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Search settings", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: "z")
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Search settings", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: "")
        try await waitLabel("Hide Appearance", present: true, app: app, pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Appearance", present: false, app: app, pid: pid, until: deadline)
        if let priorFocus {
            let _: Bool = try await waitFor(until: deadline, failure: "Settings did not return keyboard focus") {
                ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                    .map { CFEqual($0, priorFocus) } == true ? true : nil
            }
        }
        step("Settings traps Tab, clears search on Escape, and returns focus on close")

        try await waitLabel("Command palette", present: false, app: app, pid: pid, until: deadline)
        try await pressMenu("View", "Command Palette", app: app, pid: pid, until: deadline)
        try await waitLabel("Command palette", present: true, app: app, pid: pid, until: deadline)
        try await verifyOverlayTabCycle("Command palette", app: app, pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Command palette", present: false, app: app, pid: pid, until: deadline)
        step("Command Palette and Escape")

        func paletteRow(_ label: String, present: Bool) async throws {
            var labels = Set<String>()
            do {
                let _: Bool = try await waitFor(
                    until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                    failure: "the palette did not \(present ? "show" : "hide") \(label)"
                ) {
                    guard let palette = try labelledNow("Command palette", app: app, pid: pid) else { return nil }
                    labels.removeAll()
                    var pending = [palette]
                    var visited = 0
                    while let item = pending.popLast() {
                        visited += 1
                        guard visited <= 8192 else {
                            throw ProbeError("the palette Accessibility tree exceeded its node budget")
                        }
                        for key in [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute] {
                            if let text = attribute(item, key) as? String, !text.isEmpty {
                                labels.insert(text)
                            }
                        }
                        pending.append(contentsOf: attribute(item, kAXChildrenAttribute) as? [AXUIElement] ?? [])
                    }
                    return labels.contains(label) == present ? true : nil
                }
            } catch {
                throw ProbeError("\(error). Observed palette labels: \(labels.sorted().prefix(24))")
            }
        }
        try await pressShortcut(try layoutKeyCode(for: "k"), app: app, pid: pid, until: deadline)
        try await waitLabel("Command palette", present: true, app: app, pid: pid, until: deadline)
        try await paletteRow("New Terminal", present: true)
        for letter in "toggle sidebar" {
            let code: CGKeyCode = letter == " " ? 49 : try layoutKeyCode(for: letter)
            try await pressShortcut(code, flags: [], app: app, pid: pid, until: deadline)
        }
        try await paletteRow("New Terminal", present: false)
        try await paletteRow("Toggle Sidebar", present: true)
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline) // Return
        try await waitLabel("Command palette", present: false, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Show Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(try layoutKeyCode(for: "b"), app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        step("Command Palette filters its commands and Return closes it and runs the selection")


        // Legacy navigation: only the shown page's group lists its pages.
        // The device Tools group holds Editor, Browser (Open links) and
        // Shortcuts; General holds Updates.
        try await pressMenu(names[1], "Settings…", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Appearance", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Runtime settings", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Power", present: false, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Device Tools settings", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Editor Settings", present: true, app: app, pid: pid, until: deadline)
        _ = try await labelled("Editor font size", app: app, pid: pid, until: deadline)
        _ = try await labelled("Editor font family", app: app, pid: pid, until: deadline)
        try await waitLabel("Appearance", present: false, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Browser Settings", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Browser Settings", present: true, app: app, pid: pid, until: deadline)
        _ = try await labelled("Open links", app: app, pid: pid, until: deadline)
        try await replaceDesktopText("Search settings", role: kAXTextFieldRole, from: "", to: "rename panel",
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Shortcuts", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Shortcuts", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Rename Panel shortcut ⌘R", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Zoom In shortcut ⌘=", present: false, app: app, pid: pid, until: deadline)
        try await replaceDesktopText("Search settings", role: kAXTextFieldRole, from: "rename panel", to: "",
                                     app: app, pid: pid, until: deadline)
        try await waitLabel("Quit Cate shortcut ⌘Q", present: false, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Show all 53 shortcuts", app: app, pid: pid, until: deadline)
        try await waitLabel("Select All Panels shortcut ⌘A", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Delete Selected Panels shortcut ⌫", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Zoom In shortcut ⌘=", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Quit Cate shortcut ⌘Q", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Command Palette shortcut ⌘K", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Device General settings", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Notifications", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Notifications", present: true, app: app, pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Notifications", present: false, app: app, pid: pid, until: deadline)
        step("Settings navigation, Editor, Browser, Shortcuts and Notifications")

        // Settings › General: Warn before quit, then Command-Q asks first.
        try await pressMenu(names[1], "Settings…", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("General", app: app, pid: pid, until: deadline)
        let warn = try await labelled("Warn before quit", app: app, pid: pid, until: deadline)
        try press(warn, until: deadline, name: "Warn before quit")
        let _: Bool = try await waitFor(until: deadline, failure: "Warn before quit did not turn on") {
            guard let element = try? labelledNow("Warn before quit", app: app, pid: pid) else { return nil }
            let value = attribute(element, kAXValueAttribute)
            return (value as? Bool == true || value as? Int == 1) ? true : nil
        }
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Hide General", present: false, app: app, pid: pid, until: deadline)
        /// The Cancel button of the "Quit Cate?" question, once it shows.
        func quitQuestionCancel(_ source: String) async throws -> AXUIElement {
            try await waitFor(until: deadline, failure: "\(source) did not ask \"Quit Cate?\"") {
                guard let window = focusedWindow(app, pid: pid),
                      let dialog = messageDialog(in: window, pid: pid, titled: "Quit Cate?", offering: ["Cancel", "Quit"])
                else { return nil }
                return try unique(in: dialog, pid: pid, role: kAXButtonRole, label: "Cancel")
            }
        }
        try await pressShortcut(12, app: app, pid: pid, until: deadline) // Command-Q
        try press(try await quitQuestionCancel("Command-Q"), until: deadline, name: "Cancel")
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                     activate: true)
        guard kill(pid, 0) == 0 else { throw ProbeError("Cancel on the quit question still quit Cate") }
        step("Settings › General Warn before quit and the Command-Q question")

        // A system quit request (the quit Apple Event that Dock Quit sends)
        // asks the same question; Cancel keeps Cate running.
        guard let running = NSRunningApplication(processIdentifier: pid), running.terminate() else {
            throw ProbeError("could not send Cate the quit Apple Event")
        }
        try press(try await quitQuestionCancel("The quit Apple Event"), until: deadline, name: "Cancel")
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                     activate: true)
        guard kill(pid, 0) == 0, !running.isTerminated else {
            throw ProbeError("Cancel on the system quit question still quit Cate")
        }
        step("Dock and system quit requests ask \"Quit Cate?\" and Cancel keeps Cate")

        try await pressMenu("Help", "What's New", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide What's New", present: true, app: app, pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Hide What's New", present: false, app: app, pid: pid, until: deadline)
        step("What's New and Escape")

        // Canvas zoom from the View menu.
        try await pressMenu("View", "Reset Zoom", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
        try await pressMenu("View", "Zoom In", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(110, app: app, pid: pid, until: deadline)
        try await pressMenu("View", "Zoom Out", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
        step("View > Reset Zoom, Zoom In, Zoom Out")

        // Find in Files shows Files with its search field focused.
        try await pressMenu("Edit", "Find in Files", app: app, pid: pid, until: deadline)
        // Typing goes to the focused search field.
        let search: AXUIElement = try await waitFor(until: deadline, failure: "Find in Files did not show the Files search") {
            try labelledNow("Search", app: app, pid: pid)
        }
        try await pressShortcut(12, flags: [], app: app, pid: pid, until: deadline) // q
        let _: Bool = try await waitFor(until: deadline, failure: "Find in Files did not focus the Files search") {
            attribute(search, kAXValueAttribute) as? String == "q" ? true : nil
        }
        // A sidebar panel row shows the canvas again (legacy `revealPanel`).
        guard let reveal = try matching(role: kAXButtonRole, app: app, pid: pid, label: {
            $0.hasPrefix("Reveal ")
        }).first else {
            throw ProbeError("the sidebar listed no panel to show the canvas again")
        }
        try press(reveal, until: deadline, name: "Reveal panel")
        _ = try await desktopControl("Reset Zoom", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        step("Edit > Find in Files")

        // New panels from the File menu and the keys; Close Panel both ways.
        // A terminal row shows its tab title (caption, else the program in
        // its foreground), so count every sidebar panel row.
        let panelRows = { try matching(role: kAXButtonRole, app: app, pid: pid) {
            ($0 as String).hasPrefix("Reveal ")
        } }
        let terminals = { try panelRows().count }
        let before = try terminals()
        // The canvas has nodes, so each new terminal waits in the legacy
        // placement picker for its spot.
        let bestSpot = "Create new terminal at position 1"
        try await pressMenu("File", "New Terminal", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(bestSpot, app: app, pid: pid, until: deadline)
        try await waitCount(before + 1, "File > New Terminal", terminals, until: deadline)
        try await pressShortcut(17, app: app, pid: pid, until: deadline) // Command-T
        try await pressDesktopControl(bestSpot, app: app, pid: pid, until: deadline)
        try await waitCount(before + 2, "Command-T", terminals, until: deadline)
        // Close Panel closes the focused panel: select a new terminal's node
        // (the sidebar lists the fixture's terminals first).
        func selectNewTerminal() throws {
            guard let reveal = try panelRows().last else {
                throw ProbeError("the sidebar lost the new terminal's row")
            }
            try press(reveal, until: deadline, name: "Reveal Terminal")
        }
        try selectNewTerminal()
        try await pressShortcut(13, app: app, pid: pid, until: deadline) // Command-W
        do {
            try await waitCount(before + 1, "Command-W", terminals, until: deadline)
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("shell-command-w-failed.png"),
                until: ContinuousClock().now.advanced(by: .seconds(3)), desktop: true, expectedLabels: [],
                windowID: ownedWindowIDs(pid: pid).first
            )
            throw error
        }
        try selectNewTerminal()
        try await pressMenu("File", "Close Panel", app: app, pid: pid, until: deadline)
        try await waitCount(before, "File > Close Panel", terminals, until: deadline)
        step("File > New Terminal, Command-T, Command-W, File > Close Panel")

        // A panel row's menu: Rename in place, then Close.
        let untitled = { try count(role: kAXButtonRole, label: "Reveal Untitled", app: app, pid: pid) }
        let files = try untitled()
        try await pressShortcut(45, app: app, pid: pid, until: deadline) // Command-N
        let filesSpot = "Create new files at position 1"
        if (try? await desktopControl(filesSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                      maximumWait: .seconds(3))) != nil {
            try await pressDesktopControl(filesSpot, app: app, pid: pid, until: deadline)
        }
        try await waitCount(files + 1, "Command-N", untitled, until: deadline)
        let renamed = "Shell Probe Notes"
        try await chooseFromContextMenu("Rename Panel", target: "Reveal Untitled", app: app, pid: pid, until: deadline)
        try await replaceDesktopText("Panel title", role: kAXTextFieldRole, from: "Untitled", to: renamed,
                                     app: app, pid: pid, until: deadline)
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline) // Return
        _ = try await desktopControl("Reveal \(renamed)", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await chooseFromContextMenu("Close Panel", target: "Reveal \(renamed)", app: app, pid: pid, until: deadline)
        let renamedRows = { try count(role: kAXButtonRole, label: "Reveal \(renamed)", app: app, pid: pid) }
        try await waitCount(0, "the panel row's Close", renamedRows, until: deadline)
        step("Command-N, panel row Rename and Close")

        // A workspace row's menu: Copy Working Directory.
        let pasteboard = NSPasteboard.general
        let previous = pasteboard.string(forType: .string)
        defer {
            pasteboard.clearContents()
            if let previous { pasteboard.setString(previous, forType: .string) }
        }
        pasteboard.clearContents()
        try await chooseFromContextMenu("Copy Working Directory", target: workspace.path, app: app, pid: pid,
                                        until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "Copy Working Directory did not copy the folder") {
            pasteboard.string(forType: .string) == workspace.path ? true : nil
        }
        step("workspace row Copy Working Directory")

        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("shell.png"), emitSummary: false,
                          until: deadline, desktop: true, expectedLabels: [])
        try MacOSWindowProbe.printJSON(summary)
    }

    private static func verifySharedSurfaces(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(22))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let canvas = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
        let dialog = try await desktopControl("Settings", role: kAXWindowRole, app: app, pid: pid,
                                              until: deadline)
        let close = try await desktopControl("Hide Appearance", role: kAXButtonRole,
                                             app: app, pid: pid, until: deadline)
        func parent(of element: AXUIElement) -> AXUIElement? {
            guard let raw = attribute(element, kAXParentAttribute),
                  CFGetTypeID(raw) == AXUIElementGetTypeID() else { return nil }
            return (raw as! AXUIElement)
        }
        var ancestor = parent(of: close.element)
        var belongsToDialog = false
        for _ in 0..<32 {
            guard let element = ancestor, owns(element, pid: pid) else { break }
            if CFEqual(element, dialog.element) {
                belongsToDialog = true
                break
            }
            ancestor = parent(of: element)
        }
        let role = attribute(dialog.element, kAXRoleAttribute) as? String ?? ""
        let subrole = attribute(dialog.element, kAXSubroleAttribute) as? String ?? ""
        let modal = attribute(dialog.element, kAXModalAttribute) as? Bool ?? false
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Appearance", present: false, app: app, pid: pid, until: deadline)
        let returned = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                                until: deadline)
        let button = try await desktopControl("Hand Tool", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline)
        guard let windowID = ownedWindowIDs(pid: pid).first, let bounds = screenBounds(button.element),
              let windowBounds = screenBounds(button.window) else {
            throw ProbeError("the private toolbar did not expose its Hand tool bounds")
        }
        func tooltip() -> AXUIElement? {
            var pending = [button.window]
            var seen = Set<AXUIElement>()
            while let element = pending.popLast(), seen.count < 4096 {
                guard owns(element, pid: pid), seen.insert(element).inserted else { continue }
                if attribute(element, kAXSubroleAttribute) as? String == "AXUserInterfaceTooltip" {
                    return element
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return nil
        }
        let quiet = CGRect(x: windowBounds.midX - 18, y: windowBounds.midY - 18, width: 36, height: 36)
        let restore = try placeBrowserPointer(app: app, pid: pid, window: button.window, windowID: windowID, page: quiet)
        defer { restore() }
        func handToolFocused() -> Bool {
            attribute(button.element, kAXFocusedAttribute) as? Bool == true
                || ownedElement(app, kAXFocusedUIElementAttribute, pid: pid).map { CFEqual($0, button.element) } == true
        }
        var tabPresses = 0
        while !handToolFocused(), tabPresses < 24 {
            try await pressShortcut(48, flags: [], app: app, pid: pid, until: deadline)
            tabPresses += 1
            try await ContinuousClock().sleep(for: .milliseconds(50))
        }
        try await ContinuousClock().sleep(for: .milliseconds(750))
        let buttonFocused = handToolFocused()
        let tooltipOnFocus = tooltip() != nil
        if tooltipOnFocus {
            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
            try await ContinuousClock().sleep(for: .milliseconds(300))
        }
        let tooltipAfterEscape = tooltip() != nil
        let restoreHover = try placeBrowserPointer(
            app: app, pid: pid, window: button.window, windowID: windowID, page: bounds
        )
        defer { restoreHover() }
        _ = try await postBrowserPointer(app: app, pid: pid, window: button.window, windowID: windowID,
                                         page: bounds, click: false, wheel: false, physicalInput: true,
                                         deadline: deadline)
        try await ContinuousClock().sleep(for: .milliseconds(750))
        let tooltipOnHover = tooltip() != nil
        struct SharedSurface: Encodable {
            let dialogRole: String
            let dialogSubrole: String
            let dialogLabel = "Settings"
            let modal: Bool
            let ownedDismissButton: Bool
            let returnedToOriginalWindow: Bool
            let buttonFocused: Bool
            let tabPresses: Int
            let tooltipOnFocus: Bool
            let tooltipAfterEscape: Bool
            let tooltipOnHover: Bool
        }
        try MacOSWindowProbe.printJSON(SharedSurface(
            dialogRole: role, dialogSubrole: subrole, modal: modal, ownedDismissButton: belongsToDialog,
            returnedToOriginalWindow: CFEqual(canvas.window, returned.window), buttonFocused: buttonFocused,
            tabPresses: tabPresses, tooltipOnFocus: tooltipOnFocus, tooltipAfterEscape: tooltipAfterEscape,
            tooltipOnHover: tooltipOnHover
        ))
    }

    private static func verifyCanvasZoom(pid: Int32) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(85))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let title = try await desktopControl("Fixture Canvas", role: kAXRadioButtonRole, app: app,
                                             pid: pid, until: deadline, activate: true)
        let window = title.window
        let left = "Left Fixture Panel"
        let right = "Right Fixture Panel"
        guard let windowID = appShellWindowID(window, pid: pid), let windowFrame = screenBounds(window),
              let bar = ownedElement(title.element, kAXParentAttribute, pid: pid),
              attribute(bar, kAXRoleAttribute) as? String == kAXTabGroupRole,
              let tabBar = screenBounds(bar), windowFrame.maxY > tabBar.maxY else {
            throw ProbeError("the fixture Canvas did not expose its scene bounds")
        }
        // The singly docked Canvas fills the space directly underneath its tab bar.
        let scene = CGRect(x: tabBar.minX, y: tabBar.maxY, width: tabBar.width,
                           height: windowFrame.maxY - tabBar.maxY)
        func frame(_ name: String) throws -> CGRect? {
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: name),
                  let group = ownedElement(tab, kAXParentAttribute, pid: pid),
                  attribute(group, kAXRoleAttribute) as? String == kAXTabGroupRole,
                  let bounds = screenBounds(group), !bounds.isEmpty else { return nil }
            return bounds
        }
        func settled(_ name: String) async throws -> CGRect {
            try await waitForPanelToStandStill(name, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
            guard let bounds = try frame(name) else { throw ProbeError("the settled \(name) tab lost its bounds") }
            return bounds
        }
        func key(_ code: CGKeyCode, _ flags: CGEventFlags = .maskCommand) async throws {
            try await pressShortcut(code, flags: flags, app: app, pid: pid, until: deadline)
        }
        func focusCanvas() async throws {
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            let candidates = [0.2, 0.8, 0.5].map { x in
                CGPoint(x: scene.minX + x * scene.width, y: scene.minY + 0.84 * scene.height)
            }
            guard let point = candidates.first(where: { point in
                var hit: AXUIElement?
                guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                      let hit, owns(hit, pid: pid) else { return false }
                if CFEqual(hit, window) { return true }
                guard attribute(hit, kAXRoleAttribute) as? String == kAXGroupRole,
                      [kAXTitleAttribute, kAXDescriptionAttribute].allSatisfy({
                          (attribute(hit, $0) as? String ?? "").isEmpty
                      }), let bounds = screenBounds(hit) else { return false }
                return bounds.width >= scene.width * 0.9 && bounds.height >= scene.height * 0.9
            }) else { throw ProbeError("the fixture Canvas did not have an empty focus target") }
            let hitArea = CGRect(x: point.x - 3, y: point.y - 3, width: 6, height: 6)
            let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: hitArea)
            defer { restore() }
            try auditInputFocus("focus empty Canvas", pid: pid, expectedWindow: window)
            _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                             page: hitArea, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
        }

        try await pressMenu("View", "Reset Zoom", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
        try await pressMenu("View", "Zoom In", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(110, app: app, pid: pid, until: deadline)
        try await pressMenu("View", "Zoom Out", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
        for (steps, button, limit) in [(-7, "Zoom Out", 30), (20, "Zoom In", 300)] {
            try await stepCanvasZoom(steps, app: app, pid: pid, until: deadline)
            try await pressDesktopControl(button, app: app, pid: pid, until: deadline)
            try await waitForCanvasZoom(limit, app: app, pid: pid, until: deadline)
            guard try await canvasZoom(app: app, pid: pid, until: deadline) == "\(limit)%" else {
                throw ProbeError("the Canvas zoom card stepped past its \(limit)% limit")
            }
        }
        trace("Canvas zoom stepped by ten points in the View menu and card, clamping at 30% and 300%")

        // The fixture seeds two 240×160 panels whose combined bounds are 520×160.
        let fitZoom = min(3.0, max(0.3, min(scene.width / 640, scene.height / 280)))
        let expectedFit = Int((fitZoom * 100).rounded())
        try await zoomCanvasToFit(app: app, pid: pid, in: window, until: deadline)
        let fitLeft = try await settled(left)
        let fitRight = try await settled(right)
        let fitLabel = try await canvasZoom(app: app, pid: pid, until: deadline)
        guard let fitPercent = Int(fitLabel.dropLast()), abs(fitPercent - expectedFit) <= 1,
              abs(fitLeft.union(fitRight).midX - scene.midX) < 3 else {
            throw ProbeError("Canvas Fit showed \(fitLabel); 60-point padding predicts \(expectedFit)% centered in \(scene)")
        }
        trace("Canvas Fit framed both fixture panels with 60 canvas points of padding at \(fitLabel)")

        try await stepCanvasZoom(-1, app: app, pid: pid, until: deadline)
        try await focusCanvas()
        let start = try await settled(right)
        let route: [(CGKeyCode, CGFloat, CGFloat)] = [(124, -120, 0), (125, -120, -120), (123, 0, -120), (126, 0, 0)]
        for (code, x, y) in route {
            try await key(code, .maskShift)
            let _: CGRect = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                               failure: "Canvas pan key \(code) did not reach offset (\(x), \(y))") {
                guard let moved = try frame(right), abs(moved.midX - start.midX - x) < 2,
                      abs(moved.midY - start.midY - y) < 2 else { return nil }
                return moved
            }
            let moved = try await settled(right)
            guard abs(moved.midX - start.midX - x) < 2, abs(moved.midY - start.midY - y) < 2 else {
                throw ProbeError("Canvas pan key \(code) settled at (\(moved.midX - start.midX), \(moved.midY - start.midY)) rather than (\(x), \(y))")
            }
        }
        trace("each Canvas pan key moved by 120 screen points at 90%")

        try await zoomCanvasToFit(app: app, pid: pid, in: window, until: deadline)
        try await key(124) // Command-Right selects the right fixture panel.
        guard min(scene.width / 360, scene.height / 280) > 1.5 else {
            throw ProbeError("the fixture Canvas is too small to exercise the single-panel 150% cap")
        }
        let _: CGRect = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                           failure: "Command-Right did not center the right fixture panel") {
            guard let selected = try frame(right), abs(selected.midX - scene.midX) < 3 else { return nil }
            return selected
        }
        try await key(try layoutKeyCode(for: "2"))
        try await waitForCanvasZoom(150, app: app, pid: pid, until: deadline)
        try await key(53, []) // Escape clears Canvas selection.
        try await key(try layoutKeyCode(for: "2"))
        try await waitForCanvasZoom(fitPercent, app: app, pid: pid, until: deadline)
        _ = try await settled(left)
        _ = try await settled(right)
        trace("Zoom to Selection capped one panel at 150% and fit both panels after clearing selection")

        try await stepCanvasZoom(-5, app: app, pid: pid, until: deadline)
        try await key(try layoutKeyCode(for: "l"), [.maskCommand, .maskShift])
        let _: String = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                           failure: "Auto Layout did not change Canvas zoom from 50%") {
            guard let reset = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Reset Zoom"),
                  let zoom = attribute(reset, kAXValueAttribute) as? String, zoom != "50%" else { return nil }
            return zoom
        }
        let arranged = try await [settled(left), settled(right)]
        let arrangedZoom = try await canvasZoom(app: app, pid: pid, until: deadline)
        try await zoomCanvasToFit(app: app, pid: pid, in: window, until: deadline)
        let fitted = try await [settled(left), settled(right)]
        let fittedZoom = try await canvasZoom(app: app, pid: pid, until: deadline)
        guard arrangedZoom != "50%", arrangedZoom == fittedZoom,
              zip(arranged, fitted).allSatisfy({ abs($0.midX - $1.midX) < 2 && abs($0.midY - $1.midY) < 2 }) else {
            throw ProbeError("Auto Layout ended at \(arrangedZoom), then explicit Fit produced \(fittedZoom) or moved a panel")
        }
        trace("Auto Layout ended with the same zoom and panel positions as explicit Fit")

        try await stepCanvasZoom(-5, app: app, pid: pid, until: deadline)
        try await key(123, .maskShift)
        let away = try await settled(left)
        try await pressDesktopControl("Reveal \(left)", app: app, pid: pid, until: deadline)
        let revealed = try await settled(left)
        try await waitForCanvasZoom(50, app: app, pid: pid, until: deadline)
        guard abs(revealed.midX - scene.midX) < 3, abs(revealed.midX - away.midX) > 3 else {
            throw ProbeError("Reveal did not center the panned panel at the existing zoom")
        }
        try MacOSWindowProbe.printJSON(["minimumZoom": 30, "maximumZoom": 300, "panPoints": 120,
                                       "fitPercent": fitPercent, "onePanelFitLimit": 150, "revealZoom": 50])
    }

    private static func verifyCanvasCapture(pid: Int32, workspace: URL, probe: String) async throws {
        struct CaptureReport: Encodable {
            let desktopFeatures: [String]
            let canvasZoomVerified: Bool
            let canvasCaptureControls: [String]
            let recentShelf: [String]
            let annotationControls: [String]
            let ordinaryPngReady: Bool
            let pngUnchanged: Bool
        }
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(45))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        guard workspace.lastPathComponent == "Canvas Fixture",
              let bitmap = NSBitmapImageRep(
                  bitmapDataPlanes: nil, pixelsWide: 16, pixelsHigh: 12, bitsPerSample: 8,
                  samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                  bytesPerRow: 0, bitsPerPixel: 0
              ) else {
            throw ProbeError("Canvas screenshot checks require the private workspace fixture")
        }
        let cyan = NSColor(deviceRed: 0, green: 1, blue: 1, alpha: 1)
        let orange = NSColor(deviceRed: 1, green: 0.5, blue: 0, alpha: 1)
        for y in 0..<12 {
            for x in 0..<16 {
                bitmap.setColor(y < 6 ? cyan : orange, atX: x, y: y)
            }
        }
        let name = "synthetic-canvas-upload.png"
        let file = workspace.appendingPathComponent(name)
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
            throw ProbeError("could not encode the fixture's synthetic PNG")
        }
        try png.write(to: file, options: .withoutOverwriting)

        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(12))
        try await pressMenu("View", "Reset Zoom", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
        try await pressMenu("View", "Zoom In", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(110, app: app, pid: pid, until: deadline)
        let canvas = try await desktopControl("Reset Zoom", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline)
        if try unique(in: canvas.window, pid: pid, role: kAXGroupRole, label: "Canvas Toolbar") == nil {
            try await pressDesktopControl("Toolbar", app: app, pid: pid, until: deadline)
        }
        _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid, until: deadline)

        func labels(in window: AXUIElement) throws -> Set<String> {
            var pending = [window]
            var seen = Set<AXUIElement>()
            var names = Set<String>()
            while let element = pending.popLast() {
                guard owns(element, pid: pid), seen.insert(element).inserted else { continue }
                guard seen.count <= 4096 else {
                    throw ProbeError("the private Canvas exceeded its Accessibility observation budget")
                }
                for key in [kAXTitleAttribute, kAXDescriptionAttribute] {
                    if let label = attribute(element, key) as? String { names.insert(label.lowercased()) }
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return names
        }
        let canvasLabels = try labels(in: canvas.window).union(
            menuBar(app).flatMap { $0.items.map { $0.title.lowercased() } }
        )
        let captureControls = canvasLabels.filter {
            $0 == "screenshot" || $0 == "screen capture" || $0.contains("capture screen")
                || ($0.contains("screenshot") && ($0.contains("take") || $0.contains("capture")))
        }.sorted()
        let recent = canvasLabels.filter {
            $0.contains("recent screenshot") || $0.contains("screenshot preview")
        }.sorted()

        let features = try desktopFeatures(workspace: workspace, probe: probe)

        try await addFilesPanel(app: app, pid: pid, until: deadline)
        try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
        // Like legacy FilePreview, the image fits its panel with no toolbar.
        let viewer = try await desktopControl(name, role: kAXImageRole, app: app, pid: pid, until: deadline)
        let viewerLabels = try labels(in: viewer.window)
        let annotate = canvasLabels.union(viewerLabels).filter {
            $0.contains("annotate screenshot") || $0 == "screenshot drawing tools"
                || $0 == "add comment" || $0 == "draw with pen"
        }.sorted()
        try MacOSWindowProbe.printJSON(CaptureReport(
            desktopFeatures: features, canvasZoomVerified: true, canvasCaptureControls: captureControls,
            recentShelf: recent, annotationControls: annotate, ordinaryPngReady: true,
            pngUnchanged: try Data(contentsOf: file) == png
        ))
    }

    private static func desktopFeatures(workspace: URL, probe: String) throws -> [String] {
        let presence = Process()
        presence.executableURL = URL(fileURLWithPath: probe)
        presence.arguments = ["--ignored", "--exact", "--nocapture", "read_private_canvas_capture_presence"]
        presence.environment = ["CATE_CAPTURE_PRESENCE_WORKSPACE": workspace.path]
        let pipe = Pipe()
        presence.standardOutput = pipe
        try presence.run()
        let receipt = pipe.fileHandleForReading.readDataToEndOfFile()
        presence.waitUntilExit()
        guard presence.terminationStatus == 0,
              let json = String(decoding: receipt, as: UTF8.self).split(separator: "\n")
                  .first(where: { $0.hasPrefix("canvas-capture-features:") })?
                  .dropFirst("canvas-capture-features:".count) else {
            throw ProbeError("the private runtime did not report the mounted desktop's capabilities")
        }
        return try JSONDecoder().decode([String].self, from: Data(json.utf8))
    }

    private static func verifyMarkdownClipboard(pid: Int32, workspace: URL, probe: String,
                                                 verifyCopy: Bool) async throws {
        struct MarkdownControls: Encodable {
            let desktopFeatures: [String]
            let codeBlockVisible: Bool
            let copyCodePresent: Bool
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(35))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        guard workspace.lastPathComponent == "Canvas Fixture" else {
            throw ProbeError("Markdown clipboard capability checks require the private workspace fixture")
        }
        let name = "fixture-clipboard-capability.md"
        let file = workspace.appendingPathComponent(name)
        let payload = verifyCopy
            ? "cate panel list\n  echo \"Grüße <>&\"\n"
            : "cate panel list " + String(repeating: "long-command-argument ", count: 30) + "\n"
        let markdown = "# Clipboard fixture\n\n~~~sh\n" + payload + "~~~\n"
        try Data(markdown.utf8).write(to: file, options: .withoutOverwriting)

        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(12))
        try await addFilesPanel(app: app, pid: pid, until: deadline)
        try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
        let preview = try await desktopControl("Source", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline)
        let code = try await desktopControl("Markdown code block", role: kAXGroupRole, app: app, pid: pid,
                                            until: deadline)
        guard CFEqual(preview.window, code.window), let block = screenBounds(code.element),
              !block.isEmpty, screenBounds(code.window)?.contains(block) == true else {
            throw ProbeError("the fenced Markdown block did not mount in the owned preview")
        }
        let copy = try unique(in: code.window, pid: pid, role: kAXButtonRole, label: "Copy code")
        if verifyCopy {
            guard let copy else {
                throw ProbeError("the mounted fence has no Copy code action")
            }
            let pasteboard = NSPasteboard.general
            let previous = try ProbeClipboardSnapshot(pasteboard)
            try press(copy, until: deadline, name: "Copy code")
            let (copied, count): (String, Int) = try await waitFor(
                until: min(deadline, ContinuousClock().now.advanced(by: .seconds(4))),
                failure: "the mounted Copy code action did not write the native clipboard"
            ) {
                let count = pasteboard.changeCount
                guard count != previous.changeCount, let text = pasteboard.string(forType: .string),
                      pasteboard.changeCount == count else { return nil }
                return (text, count)
            }
            try previous.restore(pasteboard, after: count)
            guard copied.utf8.elementsEqual(payload.utf8) else {
                throw ProbeError("the mounted Copy code action changed the original fenced bytes")
            }
            let feedback = try await desktopControl("Copied", role: kAXButtonRole, app: app, pid: pid,
                                                    until: deadline, maximumWait: .seconds(4))
            guard CFEqual(feedback.window, code.window) else {
                throw ProbeError("copy completion feedback appeared outside the owned Markdown preview")
            }
            try MacOSWindowProbe.printJSON(["exactClipboardBytes": true, "copyCompletionFeedback": true])
            return
        }
        let features = try desktopFeatures(workspace: workspace, probe: probe)
        try MacOSWindowProbe.printJSON(MarkdownControls(
            desktopFeatures: features, codeBlockVisible: true, copyCodePresent: copy != nil
        ))
    }

    private static func verifyBrowserMenu(pid: Int32, menuCase: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await pressMenu("File", "New Browser", app: app, pid: pid, until: deadline)
        let placement = "Create new browser at position 1"
        if let target = try? await desktopControl(placement, role: kAXButtonRole, app: app, pid: pid,
                                                  until: deadline, maximumWait: .seconds(3)) {
            try press(target.element, until: deadline, name: placement)
        }
        let trigger = try await desktopControl("Browser menu", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, maximumWait: .seconds(10))
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first else {
            throw ProbeError("the Browser menu fixture requires exactly one owned window")
        }

        func clickTrigger() async throws {
            let current = try await desktopControl("Browser menu", role: kAXButtonRole, app: app,
                                                   pid: pid, until: deadline)
            guard CFEqual(trigger.window, current.window), let bounds = screenBounds(current.element),
                  !bounds.isEmpty else {
                throw ProbeError("the Browser menu trigger was outside its original owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: current.window,
                                                  windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: current.window,
                                             windowID: windowID, page: bounds, click: true, wheel: false,
                                             physicalInput: true, deadline: deadline)
        }
        func menuItem(_ label: String) throws -> AXUIElement? {
            guard let window = focusedWindow(app, pid: pid), CFEqual(trigger.window, window),
                  ownedWindowIDs(pid: pid) == windows else {
                throw ProbeError("the original Browser window lost focus during the menu check")
            }
            return try unique(in: window, pid: pid, role: kAXMenuItemRole, label: label)
        }
        func openMenu() async throws {
            try await clickTrigger()
            let _: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the mounted Browser menu did not show New Tab"
            ) { try menuItem("New Tab") }
        }
        try await openMenu()
        trace("the mounted Browser menu opened and showed New Tab")

        switch menuCase {
        case "preferences":
            guard try menuItem("Browser settings…") != nil else {
                throw ProbeError("the mounted Browser menu did not link to Browser settings")
            }
            for role in [kAXMenuItemRole, kAXCheckBoxRole, kAXButtonRole, kAXStaticTextRole] {
                guard try unique(in: trigger.window, pid: pid, role: role, label: "Show bookmarks") == nil else {
                    throw ProbeError("the mounted Browser menu contains the Show bookmarks preference")
                }
            }
            try MacOSWindowProbe.printJSON(["preferencesOutsideBrowserMenu": true])
        case "close":
            try await clickTrigger()
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "a second physical click did not close the mounted Browser menu"
            ) { try menuItem("New Tab") == nil ? true : nil }
            try await clock.sleep(for: .milliseconds(300))
            guard try menuItem("New Tab") == nil else {
                throw ProbeError("the mounted Browser menu reopened after its trigger closed it")
            }
            try await openMenu()
            try MacOSWindowProbe.printJSON(["secondClickClosesWithoutReopening": true])
        case "zoom":
            func zoomControl(_ label: String) throws -> AXUIElement? {
                for role in [kAXButtonRole, kAXMenuItemRole] {
                    if let control = try unique(in: trigger.window, pid: pid, role: role, label: label) {
                        return control
                    }
                }
                return nil
            }
            func pressZoom(_ label: String) throws {
                guard let control = try zoomControl(label) else {
                    throw ProbeError("the mounted Browser menu has no page zoom control: \(label)")
                }
                try press(control, until: deadline, name: label)
            }
            func zoomPercent() throws -> Int? {
                guard let reset = try zoomControl("Reset zoom") else { return nil }
                for key in [kAXValueAttribute, kAXTitleAttribute] {
                    if let text = attribute(reset, key) as? String, text.hasSuffix("%"),
                       let value = Int(text.dropLast()) { return value }
                }
                return nil
            }
            func waitForZoom(_ label: String, matching: (Int) -> Bool) async throws -> Int {
                if try menuItem("New Tab") == nil {
                    try await openMenu()
                }
                return try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    failure: "the mounted Browser menu did not display the page zoom after \(label)"
                ) {
                    guard let percent = try zoomPercent(), matching(percent) else { return nil }
                    return percent
                }
            }
            guard try zoomControl("Reset zoom") != nil else {
                throw ProbeError("the mounted Browser menu lacks page zoom controls and a current percentage")
            }
            let baseline = try await waitForZoom("opening the menu") { $0 == 100 }
            try pressZoom("Zoom out")
            let reduced = try await waitForZoom("Zoom out") { $0 < baseline }
            try pressZoom("Reset zoom")
            let reset = try await waitForZoom("Reset zoom") { $0 == baseline }
            try pressZoom("Zoom in")
            let increased = try await waitForZoom("Zoom in") { $0 > baseline }
            try MacOSWindowProbe.printJSON(["initialZoom": baseline, "reducedZoom": reduced,
                                            "resetZoom": reset, "increasedZoom": increased])
        default:
            throw ProbeError("unknown Browser menu fixture case")
        }
    }

    private static func verifyPasswordImportSettings(pid: Int32, workspace: URL, report: URL,
                                                     source: URL) async throws {
        let csv = try source.appendingPathComponent("chrome-passwords.csv").resourceValues(
            forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey])
        let fixtureProfile = try source.appendingPathComponent("Default", isDirectory: true).resourceValues(
            forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
        guard csv.isRegularFile == true, csv.isSymbolicLink != true, (csv.fileSize ?? 0) > 0,
              fixtureProfile.isDirectory == true, fixtureProfile.isSymbolicLink != true else {
            throw ProbeError("the password-import witness needs its private synthetic CSV and profile folder")
        }

        let deadline = ContinuousClock().now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        // Like Electron, saved passwords open in a Browser tab from the Browser menu.
        try await pressMenu("File", "New Browser", app: app, pid: pid, until: deadline)
        let placement = "Create new browser at position 1"
        if let target = try? await desktopControl(placement, role: kAXButtonRole, app: app, pid: pid,
                                                  until: deadline, maximumWait: .seconds(3)) {
            try press(target.element, until: deadline, name: placement)
        }
        let trigger = try await desktopControl("Browser menu", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, maximumWait: .seconds(10))
        guard let windowID = ownedWindowIDs(pid: pid).first, ownedWindowIDs(pid: pid) == [windowID],
              let triggerBounds = screenBounds(trigger.element), !triggerBounds.isEmpty else {
            throw ProbeError("the password-import witness requires one owned window with a Browser menu")
        }
        do {
            let restore = try placeBrowserPointer(app: app, pid: pid, window: trigger.window,
                                                  windowID: windowID, page: triggerBounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: trigger.window,
                                             windowID: windowID, page: triggerBounds, click: true, wheel: false,
                                             physicalInput: true, deadline: deadline)
        }
        let item = try await desktopControl("Passwords and autofill", role: kAXMenuItemRole, app: app,
                                            pid: pid, until: deadline)
        try press(item.element, until: deadline, name: "Passwords and autofill")
        let page = try await desktopControl("Passwords", role: kAXGroupRole, app: app, pid: pid, until: deadline,
                                            maximumWait: .seconds(10))
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid, until: deadline,
                                     expectedValue: "chrome://password-manager/passwords")
        let vault = try passwordFixtureCommand("inspect", workspace: workspace, authority: "http://127.0.0.1:39101")
        guard vault.count == 0, vault.exactOrigin, vault.otherOriginEmpty else {
            throw ProbeError("the private runtime did not serve an empty synthetic password fixture")
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("chrome-import-passwords.png"),
                                           emitSummary: false, until: deadline, desktop: true, expectedLabels: [])

        var pending = [page.element]
        var visited = Set<AXUIElement>()
        var imports = Set<String>()
        while let element = pending.popLast() {
            guard owns(element, pid: pid), visited.insert(element).inserted else { continue }
            guard visited.count < 4096 else {
                throw ProbeError("the private Passwords page tree exceeded its read budget")
            }
            let role = attribute(element, kAXRoleAttribute) as? String
            if (role == kAXButtonRole || role == kAXMenuItemRole),
               attribute(element, kAXEnabledAttribute) as? Bool == true {
                for key in [kAXTitleAttribute, kAXDescriptionAttribute] {
                    if let label = attribute(element, key) as? String, label.lowercased().contains("import") {
                        imports.insert(label)
                    }
                }
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        struct PasswordImportReport: Encodable {
            let savedPasswordsMounted: Bool
            let fixtureVaultEmpty: Bool
            let syntheticCSVPresent: Bool
            let privateProfilePresent: Bool
            let enabledImportActions: [String]
        }
        try MacOSWindowProbe.printJSON(PasswordImportReport(
            savedPasswordsMounted: true, fixtureVaultEmpty: true, syntheticCSVPresent: true, privateProfilePresent: true,
            enabledImportActions: imports.sorted()
        ))
    }

    private struct MenuEntry {
        var title: String
        var key: String
        var modifiers: Int
    }

    private static func menuBar(_ app: AXUIElement) -> [(name: String, items: [MenuEntry])] {
        guard let raw = attribute(app, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
            return []
        }
        let bar = raw as! AXUIElement
        func children(_ element: AXUIElement) -> [AXUIElement] {
            attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
        }
        return children(bar).map { top in
            let items = children(top).flatMap(children).compactMap { item -> MenuEntry? in
                guard let title = attribute(item, kAXTitleAttribute) as? String, !title.isEmpty else { return nil }
                return MenuEntry(title: title,
                                 key: attribute(item, kAXMenuItemCmdCharAttribute) as? String ?? "",
                                 modifiers: (attribute(item, kAXMenuItemCmdModifiersAttribute) as? Int) ?? 0)
            }
            return (attribute(top, kAXTitleAttribute) as? String ?? "", items)
        }
    }

    /// Presses a menu bar item while Cate is frontmost, as a click would.
    private static func pressMenu(_ menu: String, _ item: String, app: AXUIElement, pid: Int32,
                                  until deadline: ContinuousClock.Instant) async throws {
        let element: AXUIElement = try await waitFor(until: deadline, failure: "\(menu) > \(item) is not enabled") {
            guard focusedWindow(app, pid: pid) != nil,
                  let raw = attribute(app, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
                if let process = NSRunningApplication(processIdentifier: pid) { _ = process.activate() }
                return nil
            }
            let bar = raw as! AXUIElement
            for top in attribute(bar, kAXChildrenAttribute) as? [AXUIElement] ?? []
            where attribute(top, kAXTitleAttribute) as? String == menu {
                for list in attribute(top, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
                    for entry in attribute(list, kAXChildrenAttribute) as? [AXUIElement] ?? []
                    where attribute(entry, kAXTitleAttribute) as? String == item
                        && attribute(entry, kAXEnabledAttribute) as? Bool == true {
                        return entry
                    }
                }
            }
            return nil
        }
        try press(element, until: deadline, name: "\(menu) > \(item)")
    }

    /// Elements of `role` labelled `label` in the focused Cate window, in tree order.
    private static func matching(role: String, label: String, app: AXUIElement, pid: Int32) throws -> [AXUIElement] {
        try matching(role: role, app: app, pid: pid) { $0 == label }
    }

    private static func matching(role: String, app: AXUIElement, pid: Int32,
                                 label: (String) -> Bool) throws -> [AXUIElement] {
        guard let window = focusedWindow(app, pid: pid) else { return [] }
        var pending = [window]
        var visited = 0
        var matches: [AXUIElement] = []
        while !pending.isEmpty {
            let element = pending.removeFirst()
            visited += 1
            guard visited < 8192 else { throw ProbeError("the shell Accessibility tree exceeded its node budget") }
            if attribute(element, kAXRoleAttribute) as? String == role,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   (attribute(element, $0) as? String).map(label) == true
               }) {
                matches.append(element)
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return matches
    }

    private static func count(role: String, label: String, app: AXUIElement, pid: Int32) throws -> Int {
        guard focusedWindow(app, pid: pid) != nil else { return -1 }
        return try matching(role: role, label: label, app: app, pid: pid).count
    }

    private static func waitCount(_ expected: Int, _ what: String, _ current: () throws -> Int,
                                  until deadline: ContinuousClock.Instant) async throws {
        var last = -1
        do {
            let clock = ContinuousClock()
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(12))),
                                            failure: "\(what) did not reach \(expected) rows") {
                last = try current()
                return last == expected ? true : nil
            }
        } catch {
            throw ProbeError("\(what) left \(last) rows, expected \(expected)")
        }
    }

    /// The one element (any role) labelled `label` in the focused window.
    private static func labelledNow(_ label: String, app: AXUIElement, pid: Int32) throws -> AXUIElement? {
        guard let window = focusedWindow(app, pid: pid) else { return nil }
        var pending = [window]
        var visited = 0
        var found: AXUIElement?
        while let element = pending.popLast(), visited < 8192 {
            visited += 1
            if hasLabel(element, label), attribute(element, kAXRoleAttribute) as? String != kAXStaticTextRole {
                guard found == nil else { throw ProbeError("several controls are labelled \(label)") }
                found = element
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return found
    }

    private static func labelled(_ label: String, app: AXUIElement, pid: Int32,
                                 until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(until: deadline, failure: "no control is labelled \(label)") {
            try labelledNow(label, app: app, pid: pid)
        }
    }

    private static func verifyEmptyAgentLauncher(pid: Int32, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let names = ["Claude Code", "Codex", "OpenCode", "Pi"]
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_PROVIDER_CONTROLS"] == "1" {
            _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Agents settings", app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Agents", app: app, pid: pid, until: deadline)
            try await waitLabel("Hide Agents", present: true, app: app, pid: pid, until: deadline)
            try await verifyCompactProviderControls(names, app: app, pid: pid, report: report, until: deadline)
            return
        }
        let previous = try await hoverAgentLauncher(app: app, pid: pid, until: deadline)
        defer { _ = CGWarpMouseCursorPosition(previous) }
        let menu = try await desktopControl("Start an agent", role: kAXMenuRole, app: app, pid: pid,
                                            until: deadline)
        let setup: AXUIElement = try await waitFor(
            until: deadline, failure: "the empty launcher did not hand the keyboard to Set up agents"
        ) {
            guard let item = try unique(in: menu.element, pid: pid, role: kAXMenuItemRole, label: "Set up agents"),
                  attribute(item, kAXEnabledAttribute) as? Bool == true,
                  let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                  CFEqual(item, focused) else { return nil }
            return item
        }
        for name in names {
            guard try unique(in: menu.element, pid: pid, role: kAXMenuItemRole, label: "New \(name)") == nil else {
                throw ProbeError("the private fixture unexpectedly offered \(name)")
            }
        }
        guard try unique(in: menu.element, pid: pid, role: kAXMenuItemRole, label: "API provider") == nil,
              let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid), CFEqual(focused, setup) else {
            throw ProbeError("the launcher offered an unconfigured provider or lost keyboard focus")
        }
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Agents", present: true, app: app, pid: pid, until: deadline)
        try await waitLabel("Start an agent", present: false, app: app, pid: pid, until: deadline)
        try MacOSWindowProbe.printJSON([
            "launcherOpenedOnHover": true, "setupEnabledForEmptyLauncher": true,
            "offeredUnconfiguredProvider": false, "openedProviders": true, "dismissedLauncher": true
        ])
    }

    /// The Providers card gives each of the agent rows an
    /// adjacent Auto/On/Off control with no repeated identity inside it.
    private static func verifyCompactProviderControls(_ providers: [String], app: AXUIElement, pid: Int32,
                                                      report: URL, until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let modes = ["Auto", "On", "Off"]
        let capture = report.appendingPathComponent("compact-provider-controls.png")
        var observedModes: [String: Int] = [:]
        let columns: [[CGRect]]
        do {
            columns = try await waitFor(
                until: deadline, failure: "Providers did not expose the groups of hook mode controls"
            ) {
                guard let window = focusedWindow(app, pid: pid) else { return nil }
                var pending = [window]
                var seen = Set<AXUIElement>()
                var buttons: [String: [CGRect]] = [:]
                while let element = pending.popLast() {
                    guard owns(element, pid: pid), seen.insert(element).inserted else { continue }
                    guard seen.count < 4096 else {
                        throw ProbeError("Providers Accessibility tree exceeded its read budget")
                    }
                    let role = attribute(element, kAXRoleAttribute) as? String
                    let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
                    if [kAXButtonRole, kAXRadioButtonRole, kAXCheckBoxRole].contains(role ?? ""),
                       let mode = modes.first(where: { hasLabel(element, $0) }),
                       let rect = screenBounds(element), !rect.isEmpty {
                        guard children.allSatisfy({ child in
                            attribute(child, kAXRoleAttribute) as? String != kAXImageRole
                                && !providers.contains(where: { hasLabel(child, $0) })
                        }) else {
                            throw ProbeError("a hook mode control repeats its provider's identity")
                        }
                        buttons[mode, default: []].append(rect)
                    }
                    pending.append(contentsOf: children)
                }
                observedModes = buttons.mapValues(\.count)
                guard modes.allSatisfy({ buttons[$0]?.count == providers.count }) else { return nil }
                return modes.map { mode in buttons[mode, default: []].sorted { $0.midY < $1.midY } }
            }
        } catch {
            trace("mounted Provider modes: \(observedModes)")
            try? await MacOSWindowProbe.capture(pid: pid, to: capture, emitSummary: false,
                                               until: clock.now.advanced(by: .seconds(4)),
                                               desktop: true, expectedLabels: [])
            throw error
        }
        for index in providers.indices {
            let (auto, on, off) = (columns[0][index], columns[1][index], columns[2][index])
            guard abs(auto.midY - on.midY) <= 1, abs(on.midY - off.midY) <= 1,
                  auto.maxX <= on.minX, on.maxX <= off.minX else {
                throw ProbeError("a hook mode group did not occupy one compact row")
            }
        }
        trace("mounted Provider modes: \(observedModes)")
        func verifyCaptions(_ expected: [String], in capture: URL) async throws -> Int {
            try await MacOSWindowProbe.capture(pid: pid, to: capture, emitSummary: false,
                                               until: clock.now.advanced(by: .seconds(12)),
                                               desktop: true, expectedLabels: expected)
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = false
            try VNImageRequestHandler(url: capture, options: [:]).perform([request])
            let lines = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
            let names = Dictionary(uniqueKeysWithValues: expected.map { name in
                (name, lines.count { line in
                    line == name || line.hasPrefix(name + " ") || line.hasSuffix(" " + name)
                })
            })
            guard names.values.allSatisfy({ $0 == 1 }) else {
                throw ProbeError("Providers repeated a visible provider caption: \(names)")
            }
            return names.values.reduce(0, +)
        }
        let first = try await verifyCaptions(Array(providers.prefix(3)), in: capture)
        let point = CGPoint(x: columns[0][1].midX, y: columns[0][1].midY)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        try DisplayState().requireInputSession()
        var hit: AXUIElement?
        guard CGPreflightPostEventAccess(), focusedWindow(app, pid: pid) != nil,
              ownedWindowIDs(pid: pid).count == 1,
              AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true,
              let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: -950, wheel2: 0, wheel3: 0) else {
            throw ProbeError("the visible Providers content did not own the wheel target")
        }
        wheel.location = point
        wheel.post(tap: .cghidEventTap)
        let last = try await verifyCaptions(Array(providers.dropFirst(3)),
                                           in: report.appendingPathComponent("compact-provider-controls-end.png"))
        try MacOSWindowProbe.printJSON(["providerNames": first + last, "compactHookGroups": columns[0].count])
    }

    private static func hoverAgentLauncher(app: AXUIElement, pid: Int32,
                                           until deadline: ContinuousClock.Instant) async throws -> CGPoint {
        let trigger = try await desktopControl("Add Terminal", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, activate: true, maximumWait: .seconds(18))
        guard let bounds = screenBounds(trigger.element),
              let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the signed launcher button exposed no screen position")
        }
        let point = CGPoint(x: bounds.midX, y: bounds.midY)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        try DisplayState().requireInputSession()
        var hit: AXUIElement?
        guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true,
              let hover = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                  mouseCursorPosition: point, mouseButton: .left) else {
            throw ProbeError("the pointer target did not belong to the fixture launcher")
        }
        hover.post(tap: .cghidEventTap)
        return previous
    }

    private static func verifySetupNavigation(pid: Int32, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(45))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let picker = try await desktopControl("Open a surface", role: kAXGroupRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        guard let canvas = try unique(in: picker.element, pid: pid, role: kAXButtonRole, label: "Canvas") else {
            throw ProbeError("the fresh private workspace did not offer Canvas")
        }
        try press(canvas, until: deadline, name: "Canvas")
        if try unique(in: picker.window, pid: pid, role: kAXGroupRole, label: "Canvas Toolbar") == nil,
           let toolbar = try unique(in: picker.window, pid: pid, role: kAXButtonRole, label: "Toolbar") {
            try press(toolbar, until: deadline, name: "Toolbar")
        }
        let cursor = try await hoverAgentLauncher(app: app, pid: pid, until: deadline)
        defer { _ = CGWarpMouseCursorPosition(cursor) }
        _ = try await desktopControl("Start an agent", role: kAXMenuRole, app: app, pid: pid, until: deadline)
        let setup = try await desktopControl("Set up agents", role: kAXMenuItemRole, app: app, pid: pid,
                                             until: deadline)
        try press(setup.element, until: deadline, name: "Set up agents")
        try await waitLabel("Hide Agents", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Sign in", app: app, pid: pid, until: deadline)
        let ready = workspace.appendingPathComponent("setup-navigation-ready")
        let accepted = workspace.appendingPathComponent("setup-navigation-input")
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(15))),
            failure: "the runtime did not start its synthetic sign-in terminal"
        ) {
            FileManager.default.fileExists(atPath: ready.path) ? true : nil
        }
        try await waitLabel("Hide Agents", present: true, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Open setup terminal", app: app, pid: pid, until: deadline)
        try await waitLabel("Hide Agents", present: false, app: app, pid: pid, until: deadline)
        try await waitLabel("Sign in to Claude Code", present: true, app: app, pid: pid, until: deadline)
        try await waitForPanelToStandStill("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                            until: deadline)
        trace("the exact synthetic sign-in panel appeared and Providers dismissed")
        func sendInput() async throws {
            try await pressShortcut(try layoutKeyCode(for: "z"), flags: [], app: app, pid: pid, until: deadline)
            try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        }
        func inputReachedTerminal() async throws -> Bool {
            let until = min(deadline, clock.now.advanced(by: .seconds(3)))
            while clock.now < until {
                if FileManager.default.fileExists(atPath: accepted.path) { return true }
                try await Task.sleep(for: .milliseconds(50))
            }
            return false
        }
        try await sendInput()
        let focusedByReveal = try await inputReachedTerminal()
        var acceptedInput = focusedByReveal
        if !focusedByReveal {
            try await clickFilesRow("Focus terminal", flags: [], app: app, pid: pid, until: deadline)
            try await sendInput()
            acceptedInput = try await inputReachedTerminal()
        }
        guard acceptedInput else {
            throw ProbeError("the isolated sign-in terminal did not accept its input after explicit focus")
        }
        try MacOSWindowProbe.printJSON(["providersVisibleBeforeReveal": true,
                                       "focusedExactSetupTerminal": focusedByReveal, "acceptedTerminalInput": true])
    }

    private static func verifyOverlayTabCycle(_ label: String, app: AXUIElement, pid: Int32,
                                              until deadline: ContinuousClock.Instant) async throws {
        for flags: CGEventFlags in [[], [], .maskShift, .maskShift] {
            try await pressShortcut(48, flags: flags, app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(
                until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))),
                failure: "Tab moved keyboard focus out of \(label)"
            ) {
                guard let window = focusedWindow(app, pid: pid),
                      let dialog = try unique(in: window, pid: pid, role: kAXWindowRole, label: label)
                else { return nil }
                var focus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                for _ in 0..<20 {
                    guard let node = focus else { return nil }
                    if CFEqual(node, dialog) { return true }
                    focus = ownedElement(node, kAXParentAttribute, pid: pid)
                }
                return nil
            }
        }
    }

    /// Waits until a control with `label` (any role) shows or leaves.
    private static func waitLabel(_ label: String, present: Bool, app: AXUIElement, pid: Int32,
                                  until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "\(label) did not \(present ? "show" : "close")") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            var pending = [window]
            var visited = 0
            var found = false
            while let element = pending.popLast(), visited < 8192, !found {
                visited += 1
                found = hasLabel(element, label)
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return found == present ? true : nil
        }
    }
}
