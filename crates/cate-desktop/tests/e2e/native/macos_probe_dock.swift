import AppKit
import ApplicationServices
import Foundation
import ScreenCaptureKit

private struct DockLayoutWitness: Decodable {
    struct Engine: Decodable { let socket: String }
    struct Stack: Decodable, Equatable {
        let id: String
        let panels: [String]?
        let children: [Stack]?
        let axis: String?
        let ratios: [Double]?
        var leaves: [[String]] {
            if let panels { return [panels] }
            return children?.flatMap(\.leaves) ?? []
        }
    }
    struct Window: Decodable, Equatable { let dock: Stack? }
    struct WorldRect: Decodable, Equatable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double
    }
    struct Node: Decodable, Equatable { let rect: WorldRect; let dock: Stack }
    struct Canvas: Decodable, Equatable { let nodes: [String: Node] }
    struct Document: Decodable, Equatable {
        let windows: [String: Window]
        let canvases: [String: Canvas]
    }
    let sequence: UInt64
    let document: Document
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// A fresh workspace's empty main window offers legacy EmptyDockChooser;
    /// a tab bar's "+" and Split Right open the "Open a surface" picker,
    /// which becomes the picked type by press or by its one-letter key.
    static func verifyDock(pid: Int32, report: URL) async throws {
        if let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_DOCK_LAYOUT_CASE"] {
            if ["active-canvas-shortcut", "active-canvas-camera", "canvas-close-move",
                "canvas-close-running", "canvas-close-running-undo", "canvas-close-running-shell-undo"].contains(mode) {
                try await verifyActiveCanvasShortcut(pid: pid, report: report, mode: mode)
                return
            }
            if mode.hasPrefix("detached-panels-") {
                try await verifyDetachedPanel(pid: pid, report: report, kind: String(mode.dropFirst("detached-panels-".count)))
                return
            }
            if mode.hasPrefix("nested-") {
                try await verifyNestedDock(pid: pid, report: report, mode: mode)
                return
            }
            if mode.hasPrefix("canvas-move-") {
                try await verifyCanvasNodeMove(pid: pid, report: report, mode: mode)
                return
            }
            try await verifyDockLayout(pid: pid, report: report, mode: mode)
            return
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(70))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let picker = "Open a surface"

        /// The one picker on screen and its `choice` row.
        func pickerRow(_ choice: String) async throws -> AXUIElement {
            let group = try await desktopControl(picker, role: kAXGroupRole, app: app, pid: pid,
                                                 until: deadline, activate: true)
            return try await waitFor(until: deadline, failure: "the picker offered no enabled \(choice) row") {
                try DisplayState().requireInputSession()
                guard let row = try unique(in: group.element, pid: pid, role: kAXButtonRole, label: choice),
                      attribute(row, kAXEnabledAttribute) as? Bool == true else { return nil }
                return row
            }
        }

        /// Waits until no picker is left and `tab` is a tab of the window (or,
        /// once it shows, the `button` its content exposes).
        func waitForTab(_ tab: String, orButton button: String? = nil, failure: String) async throws {
            var pickerShown = false
            do {
                let _: Bool = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                                                failure: failure) {
                    try DisplayState().requireInputSession()
                    guard let window = focusedWindow(app, pid: pid) else { return nil }
                    pickerShown = try unique(in: window, pid: pid, role: kAXGroupRole, label: picker) != nil
                    guard !pickerShown else { return nil }
                    if try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: tab) != nil { return true }
                    guard let button else { return nil }
                    return try unique(in: window, pid: pid, role: kAXButtonRole, label: button) != nil ? true : nil
                }
            } catch {
                try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-tab.png"),
                                                    until: deadline, desktop: true)
                throw ProbeError("\(failure) (picker still shown: \(pickerShown))")
            }
        }

        /// How many `role` elements labelled `label` the window shows.
        func count(_ label: String, role: String) throws -> Int {
            guard let window = focusedWindow(app, pid: pid) else { return -1 }
            var pending = [window]
            var visited = 0
            var matches = 0
            while let element = pending.popLast() {
                visited += 1
                guard visited < 8192 else { throw ProbeError("the dock Accessibility tree exceeded its node budget") }
                if attribute(element, kAXRoleAttribute) as? String == role, hasLabel(element, label) { matches += 1 }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return matches
        }

        func waitCount(_ expected: Int, _ what: String, _ current: () throws -> Int) async throws {
            var last = -1
            do {
                let _: Bool = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(10))),
                                                failure: what) {
                    last = try current()
                    return last == expected ? true : nil
                }
            } catch {
                throw ProbeError("\(what): \(last), expected \(expected)")
            }
        }

        /// The nearest `label` control around `element`: the first ancestor
        /// holding exactly one, like the "+" of the tab bar holding a tab.
        func nearest(_ label: String, role: String, around element: AXUIElement) throws -> AXUIElement {
            var current = element
            for _ in 0..<12 {
                guard let parent = ownedElement(current, kAXParentAttribute, pid: pid) else { break }
                if let found = try unique(in: parent, pid: pid, role: role, label: label) { return found }
                current = parent
            }
            throw ProbeError("no \(label) control sits beside the expected tab")
        }

        // The empty main window lists every type a window can open.
        do {
            // The runtime attaches first; give the window time to show it.
            _ = try await desktopControl(picker, role: kAXGroupRole, app: app, pid: pid, until: deadline,
                                         activate: true, maximumWait: .seconds(20))
            for choice in ["Files", "Terminal", "Browser", "Canvas"] {
                _ = try await pickerRow(choice)
            }
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-start.png"),
                                                until: deadline, desktop: true)
            throw error
        }
        try press(try await pickerRow("Files"), until: deadline, name: "Files")
        try await waitForTab("Untitled", failure: "the empty-window chooser did not open a Files tab")

        // Split Right puts a picker beside the stack; its "C" key picks Canvas.
        try await pressDesktopControl("Split Right", app: app, pid: pid, until: deadline, activate: true)
        _ = try await pickerRow("Canvas")
        let c = try layoutKeyCode(for: "c")
        try await pressShortcut(c, flags: [], app: app, pid: pid, until: deadline)
        try await waitForTab("Canvas", failure: "the split's picker key did not open a canvas")
        // The split canvas is narrow: its tools fold behind one Toolbar button.
        do {
            _ = try await desktopControl("Reset Zoom", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            try await pressDesktopControl("Toolbar", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                         until: deadline, activate: true)
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-canvas.png"),
                                                until: deadline, desktop: true)
            throw error
        }

        // The placement picker (legacy PanelTargetLayer): an empty canvas
        // places a new panel at once; with nodes the spots wait as numbered
        // ghosts. Escape cancels, a number key picks.
        let terminals = { try count("Reveal Terminal", role: kAXButtonRole) }
        let bestSpot = "Create new terminal at position 1"
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        try await waitCount(1, "the first canvas terminal", terminals)
        guard try count(bestSpot, role: kAXButtonRole) == 0 else {
            throw ProbeError("an empty canvas offered placement spots")
        }
        // Lock is this client's: the node's Lock turns into Unlock and back.
        do {
            try await pressDesktopControl("Lock", app: app, pid: pid, until: deadline, activate: true)
            try await pressDesktopControl("Unlock", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Lock", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-lock.png"),
                                                until: deadline, desktop: true)
            throw error
        }
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(bestSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline) // Escape
        try await waitCount(0, "the cancelled picker's spots", { try count(bestSpot, role: kAXButtonRole) })
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(bestSpot, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressShortcut(try layoutKeyCode(for: "1"), flags: [], app: app, pid: pid, until: deadline)
        try await waitCount(2, "the picked canvas terminal", terminals)
        try await waitCount(0, "the finished picker's spots", { try count(bestSpot, role: kAXButtonRole) })

        // The Files stack's "+" adds a surface tab; its picker opens a terminal in place.
        let files = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app, pid: pid,
                                             until: deadline, activate: true)
        try press(try nearest("New Tab", role: kAXButtonRole, around: files.element),
                  until: deadline, name: "New Tab")
        try press(try await pickerRow("Terminal"), until: deadline, name: "Terminal")
        // The canvas nodes hold Terminal tabs too: look beside the Files tab.
        // A running program may retitle the tab; its pane is then the proof.
        do {
            let _: Bool = try await waitFor(until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                                            failure: "the new tab's picker did not become a terminal") {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXGroupRole, label: picker) == nil else { return nil }
                if (try? nearest("Terminal", role: kAXRadioButtonRole, around: files.element)) != nil { return true }
                return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal") != nil ? true : nil
            }
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("dock-tab.png"),
                                                until: deadline, desktop: true)
            throw error
        }

        // A second new tab is still a surface picker until a valid choice
        // replaces it. Unassigned keys must leave that exact picker mounted.
        let filesBeforeReview = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app,
                                                         pid: pid, until: deadline)
        try press(try nearest("New Tab", role: kAXButtonRole, around: filesBeforeReview.element),
                  until: deadline, name: "New Tab for Review")
        let group = try await desktopControl(picker, role: kAXGroupRole, app: app, pid: pid,
                                             until: deadline)
        guard try unique(in: group.element, pid: pid, role: kAXButtonRole, label: picker) == nil else {
            throw ProbeError("the picker offered the placeholder as a replacement")
        }
        let reviews = { try count("Review", role: kAXRadioButtonRole) }
        try await waitCount(0, "Review already existed before picking", reviews)
        let invalidKeys: [Character] = ["o", "x"]
        for key in invalidKeys {
            try await pressShortcut(try layoutKeyCode(for: key), flags: [], app: app, pid: pid,
                                    until: deadline)
            _ = try await pickerRow("Review")
        }
        try press(try await pickerRow("Review"), until: deadline, name: "Review")
        try await waitForTab("Review", failure: "the surface picker did not become Review")
        try await waitCount(1, "the picker did not replace exactly one tab", reviews)
        let filesAfterReview = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app,
                                                        pid: pid, until: deadline)
        _ = try nearest("Review", role: kAXRadioButtonRole, around: filesAfterReview.element)

        try MacOSWindowProbe.printJSON([
            "emptyWindowChooser": true, "newTabPicker": true, "splitRightPickerKey": true,
            "placementPickerCancelAndKey": true, "nodeLockToggle": true,
            "reviewReplacesSurfaceInPlace": true, "invalidSurfaceChoicesLeavePickerMounted": true,
        ])
    }

    private static func verifyActiveCanvasShortcut(pid: Int32, report: URL, mode: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(mode.hasPrefix("canvas-close-running") ? 72 : 55))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let ready = try JSONDecoder().decode(DockLayoutWitness.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let durable = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")

        func snapshot() throws -> DockLayoutWitness.Document? {
            do {
                return try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).document
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return nil
            }
        }

        func chooseCanvas() async throws {
            let picker = try await desktopControl("Open a surface", role: kAXGroupRole, app: app, pid: pid,
                                                  until: deadline, activate: true)
            guard let canvas = try unique(in: picker.element, pid: pid, role: kAXButtonRole, label: "Canvas") else {
                throw ProbeError("the dock picker did not offer Canvas")
            }
            try press(canvas, until: deadline, name: "Canvas")
        }

        try await chooseCanvas()
        let original: String = try await waitFor(until: deadline, failure: "the first Canvas was not saved") {
            guard let document = try snapshot(), document.canvases.count == 1,
                  let id = document.canvases.keys.first, document.canvases[id]?.nodes.isEmpty == true else { return nil }
            return id
        }
        try await pressDesktopControl("New Tab", app: app, pid: pid, until: deadline)
        try await chooseCanvas()
        let secondary: String = try await waitFor(until: deadline, failure: "the second Canvas was not saved") {
            guard let document = try snapshot(), document.canvases.count == 2,
                  document.canvases.values.allSatisfy({ $0.nodes.isEmpty }),
                  document.windows["main"]?.dock?.leaves.map(\.count) == [2] else { return nil }
            return document.canvases.keys.first { $0 != original }
        }

        let window = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true).window
        func canvasTabs() async throws -> [AXUIElement] {
            try await waitFor(until: deadline, failure: "two visible Canvas tabs did not settle") {
                var pending = [window]
                var visited = 0
                var visible: [(AXUIElement, CGFloat)] = []
                while let element = pending.popLast() {
                    guard owns(element, pid: pid) else { continue }
                    visited += 1
                    guard visited < 4096 else { throw ProbeError("the Canvas tab tree exceeded its probe budget") }
                    if attribute(element, kAXRoleAttribute) as? String == kAXRadioButtonRole,
                       hasLabel(element, "Canvas"), let bounds = screenBounds(element), !bounds.isEmpty {
                        visible.append((element, bounds.minX))
                    }
                    pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
                }
                return visible.count == 2 ? visible.sorted { $0.1 < $1.1 }.map(\.0) : nil
            }
        }
        let tabs = try await canvasTabs()
        func selectTab(_ tab: AXUIElement) async throws {
            // The native tab selects on physical mouse-down.
            guard let tabBounds = screenBounds(tab), let windowBounds = screenBounds(window),
                  let previousPointer = CGEvent(source: nil)?.location,
                  let windowID = ownedWindowIDs(pid: pid).first else {
                throw ProbeError("the requested Canvas tab had no owned pointer target")
            }
            let point = CGPoint(x: tabBounds.midX, y: tabBounds.midY)
            try DisplayState().requireInputSession()
            guard windowBounds.contains(point), windowAt(point) == windowID,
                  NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  CGPreflightPostEventAccess(), CGWarpMouseCursorPosition(point) == .success else {
                throw ProbeError("the requested Canvas tab was obscured before the click")
            }
            defer { _ = CGWarpMouseCursorPosition(previousPointer) }
            for kind in [CGEventType.leftMouseDown, .leftMouseUp] {
                guard let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                          mouseCursorPosition: point, mouseButton: .left) else {
                    throw ProbeError("the requested Canvas tab did not receive a native click")
                }
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.post(tap: .cghidEventTap)
            }
            let _: Bool = try await waitFor(until: deadline, failure: "the requested Canvas tab was not active") {
                let selected = attribute(tab, kAXSelectedAttribute) as? Bool == true
                    || (attribute(tab, kAXValueAttribute) as? NSNumber)?.boolValue == true
                return selected ? true : nil
            }
        }
        try await selectTab(tabs[1])
        try await pressShortcut(try layoutKeyCode(for: "t"), app: app, pid: pid, until: deadline)

        let placed: DockLayoutWitness.Document = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(12))),
            failure: "Command-T did not save a Canvas terminal with the second tab active"
        ) {
            guard let document = try snapshot(), document.canvases.values.contains(where: { !$0.nodes.isEmpty }) else { return nil }
            return document
        }
        guard placed.canvases[original]?.nodes.isEmpty == true,
              placed.canvases[secondary]?.nodes.count == 1 else {
            throw ProbeError("Command-T placed the terminal outside the active Canvas")
        }
        func terminalFrame() throws -> CGRect? {
            guard let terminal = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "Terminal") else {
                return nil
            }
            return screenBounds(terminal)
        }
        let initialTerminal: CGRect = try await waitFor(
            until: deadline, failure: "the active Canvas did not mount the new Terminal node"
        ) { try terminalFrame() }
        var outcomes = ["commandTCreatesTerminalOnActiveCanvas": true, "primaryCanvasUnchanged": true]
        if mode == "active-canvas-camera" {
            func readZoom() async throws -> String {
                try await canvasZoom(app: app, pid: pid, until: deadline)
            }
            let old = try await readZoom()
            let requested = try await stepCanvasZoom(old == "64%" ? -1 : -2, app: app, pid: pid,
                                                     until: deadline)
            guard try await readZoom() == requested, let remembered = try terminalFrame(),
                  initialTerminal != remembered else { throw ProbeError("the secondary Canvas did not paint the requested camera") }
            try await selectTab(tabs[0])
            let _: Bool = try await waitFor(until: deadline, failure: "the primary Canvas still mounted the secondary terminal") {
                try terminalFrame() == nil ? true : nil
            }
            let primary = try await readZoom()
            outcomes["unfittedPrimaryCameraStartsAtNormalZoom"] = primary == "100%"
            trace("the previously unfitted primary Canvas reported \(primary) when the secondary camera was \(requested)")
            let different = try await stepCanvasZoom(primary == "125%" ? -1 : 1, app: app, pid: pid,
                                                     until: deadline)
            guard try await readZoom() == different else {
                throw ProbeError("the primary Canvas did not accept its own different camera")
            }
            try await selectTab(tabs[1])
            let _: Bool = try await waitFor(until: deadline, failure: "the returning Canvas did not restore its terminal position and scale") {
                guard let current = try terminalFrame() else { return nil }
                let differences = [current.minX - remembered.minX, current.minY - remembered.minY,
                                   current.width - remembered.width, current.height - remembered.height]
                return differences.allSatisfy({ abs($0) <= 1 }) ? true : nil
            }
            guard try await readZoom() == requested, try snapshot() == placed else {
                throw ProbeError("restoring the secondary camera changed its zoom or durable layout")
            }
            outcomes["restoredSecondaryCanvasCamera"] = true
        }
        if mode == "canvas-close-move" {
            guard let source = placed.canvases[secondary]?.nodes.values.first,
                  let initialTabs = placed.windows["main"]?.dock?.leaves,
                  let terminal = source.dock.leaves.first?.first else {
                throw ProbeError("the second Canvas did not contain the Terminal")
            }
            func openClosePrompt() async throws -> AXUIElement {
                let tab = tabs[1]
                guard let close = try unique(in: tab, pid: pid, role: kAXButtonRole, label: "Close panel") else {
                    throw ProbeError("the selected Canvas tab offered no Close panel button")
                }
                try press(close, until: deadline, name: "Close the second Canvas")
                let move = try await desktopControl("Move to Another Canvas", role: kAXButtonRole,
                                                    app: app, pid: pid, until: deadline)
                guard CFEqual(move.window, window) else {
                    throw ProbeError("the Canvas close prompt did not stay in the asking window")
                }
                return move.element
            }
            _ = try await openClosePrompt()
            try await pressDesktopControl("Cancel", app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "Cancel did not dismiss the Canvas close prompt") {
                try unique(in: window, pid: pid, role: kAXButtonRole, label: "Move to Another Canvas") == nil ? true : nil
            }
            let before = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
            guard before.document == placed else {
                throw ProbeError("Cancel changed the durable layout")
            }
            let move = try await openClosePrompt()
            try press(move, until: deadline, name: "Move to Another Canvas")
            let _: Bool = try await waitFor(until: deadline, failure: "closing the second Canvas did not move its Terminal in one edit") {
                let after = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
                guard after.sequence == before.sequence + 1, after.document.canvases.count == 1,
                      after.document.canvases[secondary] == nil,
                      let received = after.document.canvases[original], received.nodes.count == 1,
                      let node = received.nodes.values.first, node.dock.leaves == [[terminal]],
                      node.rect == source.rect,
                      let tabs = after.document.windows["main"]?.dock?.leaves,
                      tabs.flatMap({ $0 }).count + 1 == initialTabs.flatMap({ $0 }).count else { return nil }
                return true
            }
            outcomes["cancelPreservedBothCanvases"] = true
            outcomes["closedCanvasMovedSameTerminalInOneEdit"] = true
        }
        if mode.hasPrefix("canvas-close-running") {
            let workspace = try dockFixtureWorkspace()
            func focusTerminal() async throws {
                let focus = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                                     until: deadline, activate: true)
                guard CFEqual(focus.window, window) else { throw ProbeError("the Canvas Terminal was in another window") }
                try press(focus.element, until: deadline, name: "Focus terminal")
                try await Task.sleep(for: .seconds(1))
            }
            func runCommand(_ command: String) throws {
                try typeDockText(command, app: app, window: window, pid: pid)
                try postDockKey(36, app: app, window: window, pid: pid)
            }
            func requestRunningCanvasClose() async throws {
                guard let close = try unique(in: tabs[1], pid: pid, role: kAXButtonRole, label: "Close panel") else {
                    throw ProbeError("the selected Canvas tab offered no Close panel button")
                }
                try press(close, until: deadline, name: "Close Canvas containing the running terminal")
                try await answerDockDialog("Delete All Panels", in: window, pid: pid, titled: "Close this canvas?",
                                           offering: ["Move to Another Canvas", "Delete All Panels", "Cancel"], until: deadline)
            }
            if mode == "canvas-close-running-shell-undo" {
                let directory = workspace.appendingPathComponent("dockcwd", isDirectory: true)
                try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
                guard let resolved = directory.path.withCString({ realpath($0, nil) }) else {
                    throw ProbeError("cannot resolve the fixture shell directory")
                }
                defer { free(resolved) }
                let expected = String(cString: resolved)
                let receipt = workspace.appendingPathComponent("dock-shell-pwd")
                let quotedReceipt = "'" + receipt.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
                // The child reports its inherited directory and the interactive shell's PID.
                let script = Data("{ printf '%s\\n' \"$PPID\"; pwd -P; } > \(quotedReceipt)\npwd -P\n".utf8)
                for folder in [workspace, directory] {
                    try script.write(to: folder.appendingPathComponent("dockreport"), options: .withoutOverwriting)
                }
                func shellDirectory() async throws -> (Int32, String) {
                    try runCommand("sh dockreport")
                    return try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(12))),
                                             failure: "the Canvas shell did not print its directory") {
                        guard let text = try? String(contentsOf: receipt, encoding: .utf8), text.hasSuffix("\n") else {
                            return nil
                        }
                        let lines = text.split(separator: "\n")
                        guard lines.count == 2, let shell = Int32(lines[0]), shell > 1, kill(shell, 0) == 0 else {
                            return nil
                        }
                        return (shell, String(lines[1]))
                    }
                }
                try await focusTerminal()
                try runCommand("cd dockcwd")
                let (oldShell, before) = try await shellDirectory()
                guard before == expected else { throw ProbeError("cd reported \(before), expected \(expected)") }
                trace("the Canvas shell printed \(before) before close")
                try await Task.sleep(for: .seconds(6))
                try FileManager.default.removeItem(at: receipt)
                try await requestRunningCanvasClose()
                let _: Bool = try await waitFor(until: deadline, failure: "Close did not remove the Canvas and stop its shell") {
                    guard let document = try snapshot(), document.canvases.count == 1, document.canvases[secondary] == nil,
                          kill(oldShell, 0) == -1, errno == ESRCH else { return nil }
                    return true
                }
                try postDockKey(try layoutKeyCode(for: "z"), flags: .maskCommand, app: app, window: window, pid: pid)
                let _: Bool = try await waitFor(until: deadline, failure: "one Undo did not restore both Canvas and Terminal") {
                    try snapshot() == placed ? true : nil
                }
                try await selectTab(canvasTabs()[1])
                try await focusTerminal()
                let (newShell, after) = try await shellDirectory()
                guard newShell != oldShell, after == expected else {
                    throw ProbeError("Undo's shell pid \(newShell) printed \(after), expected a new shell in \(expected)")
                }
                trace("Undo restored the same Canvas and Terminal, and a new shell printed \(after)")
                outcomes["oneUndoRestoredNewShellInItsLastDirectory"] = true
                try MacOSWindowProbe.printJSON(outcomes)
                return
            }
            let script = workspace.appendingPathComponent("dockhold")
            let receipt = workspace.appendingPathComponent("dock-hold.pid")
            try Data("printf '%s\\n' \"$$\" > dock-hold.pid\nexec /bin/sleep 600\n".utf8)
                .write(to: script, options: .withoutOverwriting)
            try await focusTerminal()
            try runCommand("sh dockhold")
            let program: Int32 = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(12))),
                                                   failure: "the Canvas Terminal did not start its receipt-backed sleep") {
                guard let text = try? String(contentsOf: receipt, encoding: .utf8),
                      let running = Int32(text.trimmingCharacters(in: .whitespacesAndNewlines)),
                      running > 1, kill(running, 0) == 0,
                      try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "sleep") != nil else { return nil }
                return running
            }
            trace("the mounted Canvas Terminal started foreground sleep pid \(program)")
            let question = "\u{201c}sleep\u{201d} is still running. Close this terminal?"
            try await requestRunningCanvasClose()
            try await answerDockDialog("Cancel", in: window, pid: pid, titled: question,
                                       offering: ["Close", "Cancel"], until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "Cancel lost the Canvas, Terminal, or foreground process") {
                guard messageDialog(in: window, pid: pid, offering: ["Close", "Cancel"]) == nil,
                      try snapshot() == placed, kill(program, 0) == 0,
                      try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "sleep") != nil else { return nil }
                return true
            }
            trace("Cancel preserved the Canvas layout and foreground sleep pid \(program)")
            try await requestRunningCanvasClose()
            try await answerDockDialog("Close", in: window, pid: pid, titled: question,
                                       offering: ["Close", "Cancel"], until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "Close did not remove the Canvas and stop its program") {
                guard let document = try snapshot(), document.canvases.count == 1, document.canvases[secondary] == nil,
                      document.windows["main"]?.dock?.leaves.map(\.count) == [1],
                      kill(program, 0) == -1, errno == ESRCH else { return nil }
                return true
            }
            outcomes["cancelKeptCanvasAndSameForegroundProcess"] = true
            outcomes["closeRemovedCanvasAndStoppedForegroundProcess"] = true
            trace("Close removed the Canvas and stopped foreground sleep pid \(program)")
            if mode.hasSuffix("-undo") {
                try postDockKey(try layoutKeyCode(for: "z"), flags: .maskCommand, app: app, window: window, pid: pid)
                let _: Bool = try await waitFor(until: deadline, failure: "one Undo did not restore both Canvas and Terminal") {
                    guard try snapshot() == placed, kill(program, 0) == -1, errno == ESRCH else { return nil }
                    return true
                }
                outcomes["oneUndoRestoredCanvasAndTerminalAndOldProcessStayedStopped"] = true
            }
        }
        try MacOSWindowProbe.printJSON(outcomes)
    }

    private static func verifyDockLayout(pid: Int32, report: URL, mode: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(55))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let entry = try await desktopControl("Open a surface", role: kAXGroupRole, app: app,
                                              pid: pid, until: deadline, activate: true, maximumWait: .seconds(18))
        let window = entry.window
        guard let files = try unique(in: entry.element, pid: pid, role: kAXButtonRole, label: "Files") else {
            throw ProbeError("the empty dock did not offer Files")
        }
        try press(files, until: deadline, name: "Files")
        _ = try await desktopControl("Untitled", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        if let sidebar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") {
            try press(sidebar, until: deadline, name: "Hide Sidebar")
        }

        var requested = CGSize(width: 1040, height: 700)
        if mode != "maximize" {
            try DisplayState().requireInputSession()
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  ownedWindowIDs(pid: pid).count == 1, let size = AXValueCreate(.cgSize, &requested),
                  AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, size) == .success else {
                throw ProbeError("the owned Dock window rejected the requested native size")
            }
        }
        let frame: CGRect = try await waitFor(until: deadline, failure: "the Dock window did not settle at the expected size") {
            guard let bounds = screenBounds(window), mode == "maximize"
                || (abs(bounds.width - requested.width) <= 1 && abs(bounds.height - requested.height) <= 1)
            else { return nil }
            return bounds
        }
        func bars() throws -> [(AXUIElement, CGRect)] {
            var pending = [window]
            var found: [(AXUIElement, CGRect)] = []
            var visited = 0
            while let element = pending.popLast() {
                guard owns(element, pid: pid) else { continue }
                visited += 1
                guard visited < 4096 else { throw ProbeError("the dock layout tree exceeded its probe budget") }
                if attribute(element, kAXRoleAttribute) as? String == kAXTabGroupRole,
                   let bounds = screenBounds(element), !bounds.isEmpty,
                   try unique(in: element, pid: pid, role: kAXButtonRole, label: "New Tab") != nil {
                    found.append((element, bounds))
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return found.sorted { $0.1.minX < $1.1.minX }
        }
        func waitBars(_ expected: Int, failure: String) async throws -> [(AXUIElement, CGRect)] {
            var observed: [CGRect] = []
            do {
                return try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))), failure: failure) {
                    let current = try bars()
                    observed = current.map { $0.1 }
                    return current.count == expected ? current : nil
                }
            } catch {
                throw ProbeError("\(failure): expected \(expected), found \(observed)")
            }
        }
        func button(_ label: String, in bar: AXUIElement) throws -> AXUIElement {
            guard let control = try unique(in: bar, pid: pid, role: kAXButtonRole, label: label) else {
                throw ProbeError("the mounted dock tab bar did not expose \(label)")
            }
            return control
        }
        let ready = try JSONDecoder().decode(DockLayoutWitness.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let durable = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")
        func recordedDock() throws -> DockLayoutWitness.Stack? {
            do {
                return try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).document.windows["main"]?.dock
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return nil
            }
        }

        let one: [(AXUIElement, CGRect)] = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the first dock stack did not settle inside the owned window"
        ) {
            let current = try bars()
            guard current.count == 1, let first = current.first,
                  let liveWindow = screenBounds(window),
                  first.1.minX >= liveWindow.minX - 1, first.1.maxX <= liveWindow.maxX + 1
            else { return nil }
            return current
        }
        trace("the owned window at \(frame.size) mounted its first tab bar at \(one[0].1)")
        if mode == "legacy-dock-tab-gestures" {
            func snapshot() throws -> DockLayoutWitness {
                try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
            }
            func tabPoint(_ label: String, in bar: AXUIElement) throws -> CGPoint {
                guard let tab = try unique(in: bar, pid: pid, role: kAXRadioButtonRole, label: label),
                      let bounds = screenBounds(tab) else { throw ProbeError("the dock did not expose tab \(label)") }
                return CGPoint(x: bounds.midX, y: bounds.midY)
            }
            let first: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the lone source tab was not saved") {
                guard let dock = try recordedDock(), dock.leaves.count == 1, dock.leaves[0].count == 1 else { return nil }
                return dock
            }
            let initial = try snapshot()
            let sameStack = CGPoint(x: one[0].1.midX, y: one[0].1.midY)
            let preview = report.appendingPathComponent("same-stack-preview.png")
            defer { try? FileManager.default.removeItem(at: preview) }
            try await dragDockLayout(app: app, window: window, pid: pid,
                                     from: try tabPoint("Untitled", in: one[0].0), to: sameStack, beforeRelease: {
                try await MacOSWindowProbe.capture(pid: pid, to: preview, emitSummary: false,
                                                   until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                                   desktop: true, expectedLabels: ["new tab"])
                let held = try snapshot()
                guard held.sequence == initial.sequence, held.document == initial.document else {
                    throw ProbeError("previewing the lone tab wrote the workspace before release")
                }
            })
            try await Task.sleep(for: .milliseconds(300))
            let settled = try snapshot()
            guard settled.sequence == initial.sequence, settled.document == initial.document else {
                throw ProbeError("dropping the sole tab on its own bar did not preserve the exact durable sequence and document")
            }

            let surface = "Open a surface"
            try press(try button("New Tab", in: one[0].0), until: deadline, name: "edge split source tab")
            let twoTabs: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the source stack did not save two tabs") {
                guard let dock = try recordedDock(), dock.leaves.count == 1, dock.leaves[0].count == 2 else { return nil }
                return dock
            }
            let source = try await desktopControl(surface, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
            guard let sourceBounds = screenBounds(source.element) else { throw ProbeError("no native source tab geometry") }
            try await dragDockLayout(app: app, window: window, pid: pid,
                                     from: CGPoint(x: sourceBounds.midX, y: sourceBounds.midY),
                                     to: CGPoint(x: frame.maxX - 10, y: frame.midY))
            let split: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the tab did not split to the right of its own stack") {
                guard let dock = try recordedDock(), dock.axis == "horizontal",
                      dock.leaves == [[first.leaves[0][0]], [twoTabs.leaves[0][1]]],
                      dock.children?.first?.id == first.id else { return nil }
                return dock
            }
            let splitBars = try await waitBars(2, failure: "the actual edge drop did not mount a right stack")
            try press(try button("New Tab", in: splitBars[0].0), until: deadline, name: "remaining source stack tab")
            let leftAndRight: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the source did not retain a second tab before joining") {
                guard let dock = try recordedDock(), dock.leaves.count == 2, dock.leaves[0].count == 2,
                      dock.leaves[1] == split.leaves[1] else { return nil }
                return dock
            }
            let bars = try await waitBars(2, failure: "the two distinct stack targets did not stay visible")
            try await dragDockLayout(app: app, window: window, pid: pid,
                                     from: try tabPoint("Untitled", in: bars[0].0),
                                     to: CGPoint(x: bars[1].1.midX, y: bars[1].1.midY))
            let _: Bool = try await waitFor(until: deadline, failure: "the Files tab did not join the existing right stack") {
                guard let dock = try recordedDock(), dock.children?.last?.id == split.children?.last?.id,
                      dock.leaves == [[leftAndRight.leaves[0][1]], [split.leaves[1][0], first.leaves[0][0]]] else { return nil }
                return true
            }
            let joined = try await waitBars(2, failure: "the two stacks were not mounted after the join")
            let active: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(3))),
                                                 failure: "the moved tab did not become selected in the right stack") {
                guard let tab = try unique(in: joined[1].0, pid: pid, role: kAXRadioButtonRole, label: "Untitled") else { return nil }
                let selected = attribute(tab, kAXSelectedAttribute) as? Bool == true
                    || (attribute(tab, kAXValueAttribute) as? NSNumber)?.boolValue == true
                return selected ? true : nil
            }
            try MacOSWindowProbe.printJSON(["sameStackPreview": true, "sameStackNoMutation": true,
                                           "splitRightOfSourceStack": true, "joinedExistingRightStack": true,
                                           "joinedTabActive": active])
            return
        }
        try press(try button("Split Right", in: one[0].0), until: deadline, name: "initial Split Right")
        let before: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the initial two stacks were not saved") {
            guard let dock = try recordedDock(), dock.leaves.count == 2, dock.leaves.allSatisfy({ $0.count == 1 }) else { return nil }
            return dock
        }
        let halves = try await waitBars(2, failure: "initial Split Right saved two stacks but did not expose two mounted halves")

        switch mode {
        case "maximize":
            try press(try button("Maximize", in: halves[0].0), until: deadline, name: "Maximize")
            let maximized = try await waitBars(1, failure: "Maximize did not paint exactly one main dock stack")
            let restore = try button("Restore", in: maximized[0].0)
            guard try recordedDock() == before else { throw ProbeError("client-local Maximize changed the durable dock") }
            try press(restore, until: deadline, name: "Restore")
            _ = try await waitBars(2, failure: "Restore did not paint both original dock stacks")
            guard try recordedDock() == before else { throw ProbeError("client-local Restore changed the durable dock") }
            try MacOSWindowProbe.printJSON(["maximizedClientStackCount": 1, "restoredClientStackCount": 2, "durableStackCount": 2])
            return
        case "third-button":
            guard halves[1].1.width < 645 else { throw ProbeError("the second native half was not constrained") }
            try press(try button("Split Right", in: halves[1].0), until: deadline, name: "right half Split Right")
        case "third-drag":
            try press(try button("New Tab", in: halves[0].0), until: deadline, name: "New Tab")
            let tab: CGRect = try await waitFor(until: deadline, failure: "the first stack did not mount the draggable third tab") {
                let groups = try bars()
                guard let first = groups.first,
                      let source = try unique(in: first.0, pid: pid, role: kAXRadioButtonRole, label: "Open a surface")
                else { return nil }
                return screenBounds(source)
            }
            let target = halves[1].1
            try await dragDockLayout(app: app, window: window, pid: pid,
                                     from: CGPoint(x: tab.midX, y: tab.midY),
                                     to: CGPoint(x: target.minX + 12, y: (target.maxY + frame.maxY) / 2))
        default:
            throw ProbeError("unknown dock layout fixture case \(mode)")
        }
        let thirds = try await waitBars(3, failure: "the main dock did not expose three mounted stacks")
        let shape: DockLayoutWitness.Stack = try await waitFor(until: deadline, failure: "the three panes were not durably saved") {
            guard let dock = try recordedDock(), dock.axis == "horizontal", dock.leaves.count == 3,
                  dock.leaves.allSatisfy({ $0.count == 1 }) else { return nil }
            return dock
        }
        let widths = thirds.map { $0.1.width }
        let epsilon: CGFloat = 1.1
        guard let actual = screenBounds(window), abs(frame.width - actual.width) <= 1,
              widths.allSatisfy({ $0 >= 319 && abs($0 - widths[0]) <= epsilon }),
              thirds.allSatisfy({ $0.1.minX >= frame.minX - epsilon && $0.1.maxX <= frame.maxX + epsilon }),
              zip(thirds, thirds.dropFirst()).allSatisfy({ $0.1.maxX <= $1.1.minX + epsilon }) else {
            throw ProbeError("the three mounted dock stacks did not fit as equal thirds in the original window: \(widths)")
        }
        let order = shape.leaves.flatMap { $0 }
        let original = before.leaves.flatMap { $0 }
        let newPanels = order.filter { !original.contains($0) }
        guard newPanels.count == 1,
              order == (mode == "third-drag"
                ? [original[0], newPanels[0], original[1]]
                : original + newPanels) else {
            throw ProbeError("the three mounted dock stacks did not preserve the requested panel order")
        }
        struct Evidence: Encodable {
            let windowWidth: CGFloat
            let paneWidths: [CGFloat]
            let order: [String]
        }
        try MacOSWindowProbe.printJSON(Evidence(windowWidth: frame.width, paneWidths: widths, order: order))
    }

    private static func verifyDetachedPanel(pid: Int32, report: URL, kind: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(65))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let ready = try JSONDecoder().decode(DockLayoutWitness.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let durable = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")
        let originalText = "CATE detached original\n"
        let fixtureFile: URL?
        if ["dirty-editor", "dirty-editor-undo"].contains(kind) {
            let file = try dockFixtureWorkspace().appendingPathComponent("dock-close-draft.txt")
            try Data(originalText.utf8).write(to: file, options: .withoutOverwriting)
            fixtureFile = file
        } else {
            fixtureFile = nil
        }
        let picker = try await desktopControl("Open a surface", role: kAXGroupRole, app: app,
                                              pid: pid, until: deadline, activate: true, maximumWait: .seconds(18))
        let setupWindow = picker.window
        guard let canvas = try unique(in: picker.element, pid: pid, role: kAXButtonRole, label: "Canvas") else {
            throw ProbeError("the empty main dock did not provide its Canvas")
        }
        try press(canvas, until: deadline, name: "main Canvas")
        _ = try await desktopControl("Canvas", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        if let sidebar = try unique(in: setupWindow, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") {
            try press(sidebar, until: deadline, name: "Hide Sidebar")
            _ = try await desktopControl("Show Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        }
        try await pressDesktopControl("New Tab", app: app, pid: pid, until: deadline)
        let surface = try await desktopControl("Open a surface", role: kAXGroupRole, app: app, pid: pid, until: deadline)
        let label: String? = switch kind {
        case "terminal", "palette": "Terminal"
        case "browser": "Browser"
        case "editor", "settings", "confirm-editor", "dirty-editor", "dirty-editor-undo": "Files"
        case "canvas": "Canvas"
        case "review": "Review"
        case "surface", "rename-remove": nil
        default: throw ProbeError("unknown detached panel case \(kind)")
        }
        if let label {
            guard let option = try unique(in: surface.element, pid: pid, role: kAXButtonRole, label: label) else {
                throw ProbeError("the surface picker did not offer \(label)")
            }
            try press(option, until: deadline, name: label)
        }
        struct PanelKinds: Decodable {
            struct Document: Decodable {
                struct Panel: Decodable { let kind: String }
                let panels: [String: Panel]
            }
            let document: Document
        }
        func recorded() throws -> DockLayoutWitness.Document? {
            do {
                return try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).document
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return nil
            }
        }
        func dockTabs(in window: AXUIElement) throws -> [AXUIElement] {
            // AXTabs exposes the tab list's ordered tabs. Read the entire
            // child attribute while locating that list, as the label probes do.
            var level = [window]
            var visited = 0
            while !level.isEmpty {
                var next: [AXUIElement] = []
                var matches: [[AXUIElement]] = []
                for element in level where owns(element, pid: pid) {
                    visited += 1
                    guard visited < 4096 else { throw ProbeError("detached dock traversal exceeded its budget") }
                    let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
                    if attribute(element, kAXRoleAttribute) as? String == kAXTabGroupRole {
                        let listed = attribute(element, kAXTabsAttribute) as? [AXUIElement] ?? []
                        let tabs = (listed.isEmpty ? children : listed).filter { tab in
                            owns(tab, pid: pid)
                                && (attribute(tab, kAXRoleAttribute) as? String == kAXRadioButtonRole
                                    || attribute(tab, kAXSubroleAttribute) as? String == "AXTabButton")
                        }
                        if !tabs.isEmpty { matches.append(tabs) }
                    }
                    next.append(contentsOf: children)
                }
                guard matches.count <= 1 else { throw ProbeError("the detached fixture found multiple outer tab lists") }
                if let tabs = matches.first { return tabs }
                level = next
            }
            return []
        }
        let expectedKind = switch kind {
        case "settings", "confirm-editor", "dirty-editor", "dirty-editor-undo": "editor"
        case "palette": "terminal"
        case "rename-remove": "surface"
        default: kind
        }
        let original: DockLayoutWitness.Document
        let items: [String]
        let source: AXUIElement
        let main: AXUIElement
        var observed = "the durable document had not been created"
        do {
            (original, items, source, main) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(12))),
                failure: "the main dock did not mount and save both panel tabs"
            ) {
                guard let window = focusedWindow(app, pid: pid), ownedWindowIDs(pid: pid).count == 1 else { return nil }
                let tabs = try dockTabs(in: window)
                guard let document = try recorded() else { return nil }
                let leaves = document.windows["main"]?.dock?.leaves ?? []
                let ids = leaves.first ?? []
                let panels = try JSONDecoder().decode(PanelKinds.self, from: Data(contentsOf: durable)).document.panels
                let kinds = ids.compactMap { panels[$0]?.kind }
                let titles = tabs.map { attribute($0, kAXTitleAttribute) as? String ?? "" }
                observed = "AX outer dock tabs: \(titles), durable window leaves: \(leaves), panel kinds: \(kinds)"
                guard tabs.count == 2, hasLabel(tabs[0], "Canvas"),
                      leaves.count == 1, ids.count == 2, kinds == ["canvas", expectedKind] else { return nil }
                return (document, ids, tabs[1], window)
            }
        } catch {
            trace(observed)
            throw error
        }
        let oldWindows = Set(ownedWindowIDs(pid: pid))
        guard oldWindows.count == 1, focusedWindow(app, pid: pid).map({ CFEqual($0, main) }) == true else {
            throw ProbeError("the detached panel test did not start with one focused owned window")
        }
        trace("the focused main window exposed both ordered dock tabs")
        let environment = ProcessInfo.processInfo.environment
        let pinnedPeer = environment["CATE_NATIVE_FIXTURE_ENGINE"].map { engine in
            URL(fileURLWithPath: engine).deletingLastPathComponent().appendingPathComponent("detached-panel-peer").path
        }
        let peer = (environment["CATE_NATIVE_FIXTURE_DETACHED_PEER"] ?? pinnedPeer).flatMap { path in
            FileManager.default.isExecutableFile(atPath: path) ? path : nil
        }
        if let peer {
            // Legacy proposes the window placement directly from its main-window fixture.
            try editDetachedPanelFromPeer(peer, operation: "detach", panel: items[1], socket: ready.socket, report: report)
        } else if fixtureFile != nil {
            try await chooseFromContextMenu("Move Panel into New Window", on: (window: main, element: source),
                                            app: app, pid: pid, until: deadline)
        } else {
            guard let windowFrame = screenBounds(main), let tab = screenBounds(source),
                  let windowID = oldWindows.first else {
                throw ProbeError("the owned dock reported both real tabs, but the source tab had no native drag frame")
            }
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            let grab = [tab.midX, tab.minX + tab.width / 4].map { CGPoint(x: $0, y: tab.midY) }.first { point in
                guard windowFrame.contains(point), windowAt(point) == windowID else { return false }
                var hit: AXUIElement?
                guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success else {
                    return false
                }
                for _ in 0..<8 {
                    guard let element = hit, owns(element, pid: pid) else { return false }
                    if CFEqual(element, source) { return true }
                    // The tab's Close button is not a valid drag handle.
                    if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole { return false }
                    hit = ownedElement(element, kAXParentAttribute, pid: pid)
                }
                return false
            }
            guard let grab else { throw ProbeError("the native pointer did not hit the source tab in its owned window") }
            let display = CGDisplayBounds(CGMainDisplayID())
            guard let outside = [windowFrame.maxX + 80, windowFrame.minX - 80]
                .map({ CGPoint(x: $0, y: grab.y + 44) }).first(where: { display.contains($0) }) else {
                throw ProbeError("the fixture screen has no safe margin for a detached drop")
            }
            try await dragOutsideDock(app: app, window: main, pid: pid,
                                      from: grab, to: outside, windowBounds: windowFrame) {
                try await Task.sleep(for: .milliseconds(150))
            }
        }
        let detached: AXUIElement
        var mounted = "no detached window observed"
        do {
            detached = try await waitFor(until: deadline, failure: "the chosen panel did not mount alone in its detached OS window") {
                let windows = Set(ownedWindowIDs(pid: pid))
                let document = try recorded()
                let mainLeaves = document?.windows["main"]?.dock?.leaves
                let detachedLeaves = document?.windows.first(where: { $0.key != "main" })?.value.dock?.leaves
                mounted = "\(windows.count) owned native windows, main dock \(mainLeaves ?? []), detached dock \(detachedLeaves ?? [])"
                guard windows.count == 2, oldWindows.isSubset(of: windows), document?.windows.count == 2,
                      mainLeaves == [[items[0]]], detachedLeaves == [[items[1]]] else { return nil }
                if fixtureFile == nil, try dockTabs(in: main).count != 1 { return nil }
                return try elements(app, kAXWindowsAttribute).first { window in
                    guard owns(window, pid: pid), !CFEqual(window, main) else { return false }
                    if let file = fixtureFile {
                        // A single-surface window need not expose an AX tab bar.
                        return try unique(in: window, pid: pid, role: kAXButtonRole, label: file.lastPathComponent) != nil
                    }
                    return try dockTabs(in: window).count == 1
                }
            }
        } catch {
            trace(mounted)
            throw error
        }
        trace("the same \(kind) panel left the main dock and mounted alone in a second owned window")
        if let file = fixtureFile {
            let dirty = "catedetacheddraft"
            _ = AXUIElementPerformAction(detached, kAXRaiseAction as CFString)
            let row: AXUIElement = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(9))),
                                                   failure: "the detached Files panel did not show its private fixture file") {
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, detached) }) == true else { return nil }
                return try unique(in: detached, pid: pid, role: kAXButtonRole, label: file.lastPathComponent)
            }
            try press(row, until: deadline, name: "Open the detached Editor fixture")
            let editor: AXUIElement = try await waitFor(until: deadline, failure: "the detached Editor did not mount the original text") {
                try unique(in: detached, pid: pid, role: kAXTextAreaRole, label: "File contents", expectedValue: originalText)
            }
            guard AXUIElementSetAttributeValue(editor, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success
            else { throw ProbeError("the detached Editor did not accept keyboard focus") }
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the application's AXFocusedUIElement did not identify the detached Editor"
            ) {
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, detached) }) == true,
                      let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                      let live = try unique(in: detached, pid: pid, role: kAXTextAreaRole, label: "File contents")
                else { return nil }
                return CFEqual(focused, live) ? true : nil
            }
            try postDockKey(try layoutKeyCode(for: "a"), flags: .maskCommand, app: app, window: detached, pid: pid)
            try typeDockText(dirty, app: app, window: detached, pid: pid)
            let _: AXUIElement = try await waitFor(until: deadline, failure: "the detached Editor did not receive the exact draft") {
                try unique(in: detached, pid: pid, role: kAXTextAreaRole, label: "File contents", expectedValue: dirty)
            }
            try await waitEditorShortcut("Save", app: app, pid: pid, until: deadline)
            let opened = Set(ownedWindowIDs(pid: pid))
            guard let before = try recorded(), let detachedID = before.windows.keys.first(where: { $0 != "main" }) else {
                throw ProbeError("the dirty Editor had no durable detached window")
            }
            func requestDirtyWindowClose(answer: String) async throws {
                guard let close = ownedElement(detached, kAXCloseButtonAttribute, pid: pid) else {
                    throw ProbeError("the detached Editor had no native Close window button")
                }
                try press(close, until: deadline, name: "Close detached dirty Editor window")
                do {
                    try await answerDockDialog("OK", in: detached, pid: pid, titled: "Close this window and its 1 panel?",
                                               offering: ["OK", "Cancel"], until: deadline)
                    try await answerDockDialog(answer, in: detached, pid: pid,
                                               offering: ["Save", "Don't Save", "Cancel"], until: deadline)
                } catch {
                    let current = try? recorded()
                    let editors = try? JSONDecoder().decode(PanelKinds.self, from: Data(contentsOf: durable))
                        .document.panels
                    trace("after requesting close: \(ownedWindowIDs(pid: pid).count) native windows, "
                          + "detached record \(current?.windows[detachedID] != nil), "
                          + "panel record \(editors?[items[1]] != nil), "
                          + "original bytes \((try? Data(contentsOf: file)) == Data(originalText.utf8))")
                    for window in (attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []) where owns(window, pid: pid) {
                        var pending = [window]
                        var dialogs: [String] = []
                        for _ in 0..<8192 {
                            guard let element = pending.popLast() else { break }
                            guard owns(element, pid: pid) else { continue }
                            if attribute(element, kAXSubroleAttribute) as? String == kAXDialogSubrole {
                                dialogs.append(attribute(element, kAXTitleAttribute) as? String ?? "<untitled>")
                            }
                            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
                        }
                        trace("owned window \(attribute(window, kAXTitleAttribute) as? String ?? "<untitled>") dialogs \(dialogs)")
                    }
                    throw error
                }
            }
            try await requestDirtyWindowClose(answer: "Cancel")
            let _: Bool = try await waitFor(until: deadline, failure: "Cancel lost the detached window, Editor, or draft") {
                guard Set(ownedWindowIDs(pid: pid)) == opened, try recorded() == before,
                      messageDialog(in: detached, pid: pid, offering: ["Save", "Don't Save", "Cancel"]) == nil,
                      try unique(in: detached, pid: pid, role: kAXTextAreaRole, label: "File contents", expectedValue: dirty) != nil,
                      try Data(contentsOf: file) == Data(originalText.utf8) else { return nil }
                return true
            }
            trace("Cancel preserved the detached Editor's exact draft and original disk bytes")
            try await requestDirtyWindowClose(answer: "Don't Save")
            let _: Bool = try await waitFor(until: deadline, failure: "Don't Save did not remove the detached native window and Editor record") {
                guard Set(ownedWindowIDs(pid: pid)) == oldWindows, try recorded()?.windows[detachedID] == nil else { return nil }
                let panels = try JSONDecoder().decode(PanelKinds.self, from: Data(contentsOf: durable)).document.panels
                guard panels[items[1]] == nil, try Data(contentsOf: file) == Data(originalText.utf8) else { return nil }
                return true
            }
            trace("Don't Save removed the detached window and Editor record with the file unchanged")
            var outcomes = ["cancelKeptDetachedWindowAndDraft": true, "dontSaveRemovedDetachedWindowAndKeptOriginalBytes": true]
            if kind.hasSuffix("-undo") {
                _ = AXUIElementPerformAction(main, kAXRaiseAction as CFString)
                let _: Bool = try await waitFor(until: deadline, failure: "the main window did not take focus for layout Undo") {
                    focusedWindow(app, pid: pid).map({ CFEqual($0, main) }) == true ? true : nil
                }
                try postDockKey(try layoutKeyCode(for: "z"), flags: .maskCommand, app: app, window: main, pid: pid)
                let _: Bool = try await waitFor(until: deadline, failure: "one Undo did not reopen the detached Editor with its original file") {
                    let windows = Set(ownedWindowIDs(pid: pid))
                    guard try recorded() == before, windows.count == 2, oldWindows.isSubset(of: windows),
                          try Data(contentsOf: file) == Data(originalText.utf8) else { return nil }
                    for window in elements(app, kAXWindowsAttribute) where !CFEqual(window, main) {
                        if try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents", expectedValue: originalText) != nil {
                            return true
                        }
                    }
                    return nil
                }
                outcomes["oneUndoRestoredDetachedEditorWithOriginalFile"] = true
            }
            try MacOSWindowProbe.printJSON(outcomes)
            return
        }
        if kind == "rename-remove" {
            guard let peer else { throw ProbeError("the detached rename fixture requires its isolated document peer") }
            _ = AXUIElementPerformAction(main, kAXRaiseAction as CFString)
            let _: Bool = try await waitFor(until: deadline, failure: "the main window did not regain focus before the peer edit") {
                focusedWindow(app, pid: pid).map { CFEqual($0, main) } == true ? true : nil
            }
            try editDetachedPanelFromPeer(peer, operation: "rename", panel: items[1], socket: ready.socket, report: report)
            let _: Bool = try await waitFor(until: deadline, failure: "the existing detached window did not redraw the shared panel rename") {
                guard Set(ownedWindowIDs(pid: pid)).count == 2, try dockTabs(in: main).count == 1,
                      try unique(in: detached, pid: pid, role: kAXRadioButtonRole, label: "Renamed from main") != nil else { return nil }
                return true
            }
            try editDetachedPanelFromPeer(peer, operation: "remove", panel: items[1], socket: ready.socket, report: report)
            let _: Bool = try await waitFor(until: deadline, failure: "removing the renamed panel did not close its native detached window") {
                guard try recorded()?.windows.count == 1, try dockTabs(in: main).count == 1 else { return nil }
                return Set(ownedWindowIDs(pid: pid)) == oldWindows ? true : nil
            }
            try MacOSWindowProbe.printJSON(["detachedWindowSurvivedRename": true, "detachedWindowClosedAfterRemove": true])
            return
        }
        if kind == "settings" || kind == "palette" {
            _ = AXUIElementPerformAction(detached, kAXRaiseAction as CFString)
            let _: Bool = try await waitFor(until: deadline, failure: "the detached window could not receive the shortcut") {
                focusedWindow(app, pid: pid).map { CFEqual($0, detached) } == true ? true : nil
            }
            let settings = kind == "settings"
            let overlay = settings ? "Search settings" : "Command palette"
            let role = settings ? kAXTextFieldRole : kAXWindowRole
            func postDetachedKey(_ code: CGKeyCode, flags: CGEventFlags) throws {
                try DisplayState().requireInputSession()
                let windows = Set(ownedWindowIDs(pid: pid))
                guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      focusedWindow(app, pid: pid).map({ CFEqual($0, detached) }) == true,
                      windows.count == 2, oldWindows.isSubset(of: windows),
                      let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
                      let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
                    throw ProbeError("the detached Cate window did not own the guarded shortcut")
                }
                down.flags = flags
                up.flags = flags
                down.postToPid(pid)
                up.postToPid(pid)
                trace("posted key code \(code) while the detached Cate window held focus")
            }
            guard try unique(in: main, pid: pid, role: role, label: overlay) == nil,
                  try unique(in: detached, pid: pid, role: role, label: overlay) == nil else {
                throw ProbeError("the overlay was already mounted before the detached shortcut")
            }
            try postDetachedKey(try layoutKeyCode(for: settings ? "," : "k"), flags: .maskCommand)
            do {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                                failure: "the requested overlay did not appear in the focused detached window") {
                    try unique(in: detached, pid: pid, role: role, label: overlay) != nil ? true : nil
                }
            } catch {
                let mainOpened = try unique(in: main, pid: pid, role: role, label: overlay) != nil
                throw ProbeError("detached \(kind) localization: \(overlay) was absent in the detached window after its shortcut (main showed it: \(mainOpened))")
            }
            guard try unique(in: main, pid: pid, role: role, label: overlay) == nil else {
                throw ProbeError("detached \(kind) localization: the shortcut changed the main window too")
            }
            try postDetachedKey(53, flags: [])
            let _: Bool = try await waitFor(until: deadline, failure: "Escape did not dismiss the overlay in the detached window") {
                try unique(in: detached, pid: pid, role: role, label: overlay) == nil ? true : nil
            }
        } else {
            let openWindows = Set(ownedWindowIDs(pid: pid))
            let beforeClose = try recorded()
            guard let close = ownedElement(detached, kAXCloseButtonAttribute, pid: pid) else {
                throw ProbeError("the detached window had no owned native Close button")
            }
            try press(close, until: deadline, name: "detached Close window button")
            let confirm = kind == "confirm-editor"
            let button = confirm ? "OK" : "Cancel"
            let answer: AXUIElement = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                                      failure: "closing the populated detached window did not ask for confirmation") {
                let candidates = [detached] + elements(detached, "AXSheets") + elements(app, kAXWindowsAttribute)
                for candidate in candidates where owns(candidate, pid: pid) && !CFEqual(candidate, main) {
                    guard try unique(in: candidate, pid: pid, role: kAXStaticTextRole,
                                     label: "Close this window and its 1 panel?") != nil else { continue }
                    if let answer = try unique(in: candidate, pid: pid, role: kAXButtonRole, label: button) {
                        return answer
                    }
                }
                return nil
            }
            try press(answer, until: deadline, name: "\(button) detached close")
            if confirm {
                let _: Bool = try await waitFor(until: deadline, failure: "accepting detached Close did not remove the native window") {
                    Set(ownedWindowIDs(pid: pid)) == oldWindows ? true : nil
                }
                guard let detachedID = beforeClose?.windows.keys.first(where: { $0 != "main" }) else {
                    throw ProbeError("the close prompt had no durable detached window")
                }
                let documentClock = min(deadline, clock.now.advanced(by: .seconds(3)))
                var durableClosed = false
                repeat {
                    if let doc = try recorded(), doc.windows[detachedID] == nil {
                        let kinds = try JSONDecoder().decode(PanelKinds.self, from: Data(contentsOf: durable))
                        if kinds.document.panels[items[1]] == nil {
                            durableClosed = true
                            break
                        }
                    }
                    try await clock.sleep(for: .milliseconds(100))
                } while clock.now < documentClock
                try MacOSWindowProbe.printJSON([
                    "nativeWindowClosed": true,
                    "detachedEditorRemovedFromDocument": durableClosed,
                ])
                return
            }
            let _: Bool = try await waitFor(until: deadline, failure: "Cancel did not preserve the detached native window and panel") {
                guard Set(ownedWindowIDs(pid: pid)) == openWindows, try recorded() == beforeClose,
                      try dockTabs(in: detached).count == 1,
                      try unique(in: detached, pid: pid, role: kAXButtonRole, label: "Cancel") == nil else { return nil }
                return true
            }
            trace("closing the detached \(kind) asked about one panel; Cancel preserved its native window and document placement")
        }
        // Legacy returns a detached panel by dragging its tab back: release it
        // after the main window's last tab so the stack order is restored.
        _ = AXUIElementPerformAction(detached, kAXRaiseAction as CFString)
        let _: Bool = try await waitFor(until: deadline, failure: "the detached window did not take focus for the return drag") {
            focusedWindow(app, pid: pid).map { CFEqual($0, detached) } == true ? true : nil
        }
        guard let returning = try dockTabs(in: detached).first, let grabbed = screenBounds(returning),
              let last = try dockTabs(in: main).last, let lastBounds = screenBounds(last),
              let mainFrame = screenBounds(main), mainFrame.contains(CGPoint(x: lastBounds.maxX + 24, y: lastBounds.midY)) else {
            throw ProbeError("the return drag needs the detached tab and room after the main window's last tab")
        }
        try await dragDockLayout(app: app, window: detached, pid: pid,
                                 from: CGPoint(x: grabbed.midX, y: grabbed.midY),
                                 to: CGPoint(x: lastBounds.maxX + 24, y: lastBounds.midY), releaseWindow: main)
        let _: Bool = try await waitFor(until: deadline, failure: "returning the last panel did not restore the main dock and close its native detached window") {
            guard try recorded() == original, try dockTabs(in: main).count == 2 else { return nil }
            return Set(ownedWindowIDs(pid: pid)) == oldWindows ? true : nil
        }
        try MacOSWindowProbe.printJSON(["panelKind": kind, "additionalWindows": "1", "remainingWindowsAfterReturn": "1"])
    }

    private static func dockFixtureWorkspace() throws -> URL {
        guard let path = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_DOCK_WORKSPACE"],
              path.hasPrefix("/"), FileManager.default.fileExists(atPath: path) else {
            throw ProbeError("the Dock probe did not receive its private workspace path")
        }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    private static func answerDockDialog(_ label: String, in window: AXUIElement, pid: Int32,
                                         titled title: String? = nil, offering buttons: [String],
                                         until deadline: ContinuousClock.Instant) async throws {
        let answer: AXUIElement = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(9))),
            failure: "the asking Dock window did not show \(title ?? buttons.joined(separator: ", "))"
        ) {
            guard let dialog = messageDialog(in: window, pid: pid, titled: title, offering: buttons) else { return nil }
            return try unique(in: dialog, pid: pid, role: kAXButtonRole, label: label)
        }
        try press(answer, until: deadline, name: label)
    }

    private static func typeDockText(_ text: String, app: AXUIElement, window: AXUIElement, pid: Int32) throws {
        for character in text {
            let code: CGKeyCode = character == " " ? 49 : try layoutKeyCode(for: character)
            try postDockKey(code, character: character.utf16.first, app: app, window: window, pid: pid)
        }
    }

    private static func postDockKey(_ code: CGKeyCode, character: UInt16? = nil, flags: CGEventFlags = [],
                                    app: AXUIElement, window: AXUIElement, pid: Int32) throws {
        try DisplayState().requireInputSession()
        guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
              let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
              let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
            throw ProbeError("the Dock probe keyboard target lost focus")
        }
        down.flags = flags
        up.flags = flags
        if var character {
            down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
        }
        down.postToPid(pid)
        up.postToPid(pid)
    }

    private static func editDetachedPanelFromPeer(_ executable: String, operation: String, panel: String,
                                                   socket: String, report: URL) throws {
        let path = report.appendingPathComponent("detached-peer-\(operation).log")
        try Data().write(to: path)
        let log = try FileHandle(forWritingTo: path)
        defer { try? log.close() }
        let peer = Process()
        peer.executableURL = URL(fileURLWithPath: executable)
        peer.arguments = ["--ignored", "--exact", "edit_the_signed_detached_panel_from_the_fixture_peer"]
        peer.environment = ProcessInfo.processInfo.environment.merging([
            "CATE_TEST_DETACHED_FIXTURE_OPERATION": operation,
            "CATE_TEST_DETACHED_FIXTURE_PANEL": panel,
            "CATE_TEST_DETACHED_FIXTURE_SOCKET": socket,
        ]) { _, fixture in fixture }
        peer.standardInput = FileHandle.nullDevice
        peer.standardOutput = log
        peer.standardError = log
        try peer.run()
        peer.waitUntilExit()
        guard peer.terminationStatus == 0 else { throw ProbeError("the document peer failed \(operation); see \(path.lastPathComponent)") }
    }

    private static func verifyNestedDock(pid: Int32, report: URL, mode: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(65))
        let clipping = mode == "nested-split-indicator"
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let picker = try await desktopControl("Open a surface", role: kAXGroupRole, app: app,
                                              pid: pid, until: deadline, activate: true, maximumWait: .seconds(18))
        let window = picker.window
        guard let canvas = try unique(in: picker.element, pid: pid, role: kAXButtonRole, label: "Canvas") else {
            throw ProbeError("the empty dock did not offer Canvas")
        }
        try press(canvas, until: deadline, name: "Canvas")
        _ = try await desktopControl("Canvas", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        if let sidebar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") {
            try press(sidebar, until: deadline, name: "Hide Sidebar")
        }
        if try unique(in: window, pid: pid, role: kAXGroupRole, label: "Canvas Toolbar") == nil,
           let toolbar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Toolbar") {
            try press(toolbar, until: deadline, name: "Toolbar")
        }

        let ready = try JSONDecoder().decode(DockLayoutWitness.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let durable = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")
        func recorded() throws -> DockLayoutWitness.Document {
            try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).document
        }
        func nodes(_ document: DockLayoutWitness.Document) -> [String: DockLayoutWitness.Node] {
            document.canvases.values.reduce(into: [:]) { all, canvas in
                all.merge(canvas.nodes) { first, _ in first }
            }
        }
        func waitDocument(_ failure: String, matching: (DockLayoutWitness.Document) -> Bool)
            async throws -> DockLayoutWitness.Document {
            do {
                return try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))), failure: failure) {
                    do {
                        let document = try recorded()
                        return matching(document) ? document : nil
                    } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                        return nil
                    }
                }
            } catch {
                if let document = try? recorded() {
                    trace("saved main leaves \(document.windows["main"]?.dock?.leaves ?? []), Canvas node leaves \(nodes(document).values.map(\.dock.leaves))")
                }
                throw error
            }
        }
        struct Bar {
            let element: AXUIElement
            let frame: CGRect
            let add: AXUIElement
            let outer: Bool
        }
        func bars() throws -> [Bar] {
            var pending = [window]
            var visited = 0
            var found: [Bar] = []
            while let element = pending.popLast() {
                guard owns(element, pid: pid) else { continue }
                visited += 1
                guard visited < 4096 else { throw ProbeError("the dock tree exceeded its probe budget") }
                if attribute(element, kAXRoleAttribute) as? String == kAXTabGroupRole,
                   let frame = screenBounds(element), !frame.isEmpty,
                   let add = try unique(in: element, pid: pid, role: kAXButtonRole, label: "New Tab") {
                    let outer = elements(element, kAXChildrenAttribute).contains { hasLabel($0, "Canvas") }
                    found.append(Bar(element: element, frame: frame, add: add, outer: outer))
                }
                pending.append(contentsOf: elements(element, kAXChildrenAttribute))
            }
            return found.sorted { $0.frame.midX < $1.frame.midX }
        }
        func waitBars(_ outer: Bool, count: Int) async throws -> [Bar] {
            var observed: [CGRect] = []
            do {
                return try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                         failure: "expected \(count) mounted \(outer ? "outer" : "nested") dock stacks") {
                    let visible = try bars().filter { $0.outer == outer }
                    observed = visible.map(\.frame)
                    return visible.count == count ? visible : nil
                }
            } catch {
                trace("mounted dock frames counted before timeout: \(observed)")
                throw error
            }
        }
        func tab(_ label: String, in bar: Bar) throws -> AXUIElement {
            guard let tab = try unique(in: bar.element, pid: pid, role: kAXRadioButtonRole, label: label) else {
                throw ProbeError("no mounted dock tab for \(label)")
            }
            return tab
        }
        func midpoint(_ element: AXUIElement) throws -> CGPoint {
            guard let frame = screenBounds(element) else { throw ProbeError("a dock control had no screen geometry") }
            return CGPoint(x: frame.midX, y: frame.midY)
        }
        func blankCanvasPoint(beside bar: Bar, node: DockLayoutWitness.Node, in bounds: CGRect) throws -> CGPoint {
            let zoom = bar.frame.width / node.rect.width
            let occupied = CGRect(x: bar.frame.minX, y: bar.frame.minY, width: bar.frame.width,
                                  height: node.rect.height * zoom).insetBy(dx: -20, dy: -20)
            let candidates: [(CGFloat, CGFloat)] = [(0.82, 0.72), (0.18, 0.72), (0.82, 0.48), (0.18, 0.48), (0.50, 0.84)]
            guard let blank = candidates.map({ x, y in
                CGPoint(x: bounds.minX + bounds.width * x, y: bounds.minY + bounds.height * y)
            }).first(where: { !occupied.contains($0) }) else {
                throw ProbeError("the projected terminal geometry left no blank drop slot")
            }
            trace("the blank drop point \(blank) is outside the projected Terminal card \(occupied)")
            return blank
        }
        func selectTab(_ tab: AXUIElement) async throws {
            let point = try midpoint(tab)
            try await dragDockLayout(app: app, window: window, pid: pid, from: point, to: point)
        }
        func dragAcrossCanvas(from start: CGPoint, using canvasTab: AXUIElement, to landing: CGPoint) async throws {
            // Mouse-down selects the source tab. Hover the existing Canvas tab during the
            // same gesture so the app restores the intended scene for the remainder of the drag.
            let waypoint = try midpoint(canvasTab)
            try await dragDockLayout(app: app, window: window, pid: pid, from: start, to: landing,
                                     waypoint: (waypoint, {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    failure: "the held pointer did not spring back to the original Canvas tab"
                ) {
                    if mode == "nested-reject-canvas" {
                        return try bars().filter { !$0.outer }.count == 1 ? true : nil
                    }
                    return try unique(in: window, pid: pid, role: kAXButtonRole, label: "Reset Zoom") != nil
                        ? true : nil
                }
                trace("the original Canvas mounted while the source tab drag was still held")
            }))
        }
        func grabStrip(_ bar: Bar) throws -> CGPoint {
            guard let add = screenBounds(bar.add) else { throw ProbeError("a nested dock did not expose its Add Tab button") }
            let grab = CGPoint(x: add.maxX + 16, y: bar.frame.midY)
            guard bar.frame.contains(grab) else { throw ProbeError("a nested dock had no empty drag strip: \(bar.frame)") }
            return grab
        }
        func addOuterTab() async throws -> AXUIElement {
            let outer = try await waitBars(true, count: 1)[0]
            try press(outer.add, until: deadline, name: "outer New Tab")
            let choice = try await desktopControl("Open a surface", role: kAXGroupRole, app: app, pid: pid, until: deadline)
            return choice.element
        }
        if mode == "nested-round-trip" {
            let surface = "Open a surface"
            _ = try await addOuterTab()
            _ = try await desktopControl(surface, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
            let initial = try await waitDocument("the window did not save both source tabs") {
                $0.windows["main"]?.dock?.leaves.first?.count == 2
            }
            guard let tabs = initial.windows["main"]?.dock?.leaves.first else { throw ProbeError("missing initial tabs") }
            let outer = try await waitBars(true, count: 1)[0]
            let activeCanvas = try tab("Canvas", in: outer)
            try await selectTab(activeCanvas)
            guard let bounds = screenBounds(window) else { throw ProbeError("missing outer window geometry") }
            let start = try midpoint(tab(surface, in: outer))
            let openCanvas = CGPoint(x: bounds.minX + bounds.width * 0.72, y: bounds.minY + bounds.height * 0.7)
            try await dragAcrossCanvas(from: start, using: activeCanvas, to: openCanvas)
            _ = try await waitDocument("the surface tab did not enter a new Canvas host") {
                nodes($0).values.map(\.dock.leaves) == [[[tabs[1]]]] && $0.windows["main"]?.dock?.leaves == [[tabs[0]]]
            }
            let nested = try await waitBars(false, count: 1)[0]
            _ = try tab(surface, in: nested)
            let canvasTab = try midpoint(tab("Canvas", in: outer))
            try await dragDockLayout(app: app, window: window, pid: pid, from: try grabStrip(nested), to: canvasTab)
            _ = try await waitDocument("the same surface panel did not return to the original dock") { $0 == initial }
            _ = try await waitBars(false, count: 0)
            _ = try tab(surface, in: try await waitBars(true, count: 1)[0])
            try MacOSWindowProbe.printJSON(["movedIntoCanvas": true, "returnedToOriginalWindowDock": true])
            return
        }

        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline)
        let first = try await waitDocument("the first Terminal node was not saved") { nodes($0).count == 1 }
        if mode == "nested-legacy-canvas-drop" {
            guard let terminal = nodes(first).first,
                  let initialTabs = first.windows["main"]?.dock?.leaves.first else {
                throw ProbeError("the private Canvas did not start with the live terminal and original dock")
            }
            let surface = "Open a surface"
            func addedTab(_ current: DockLayoutWitness.Document) async throws -> String {
                _ = try await addOuterTab()
                let updated = try await waitDocument("the outer dock did not save its additional source tab") {
                    guard let leaves = $0.windows["main"]?.dock?.leaves, leaves.count == 1,
                          leaves[0].count == initialTabs.count + 1 else { return false }
                    return Array(leaves[0].dropLast()) == initialTabs && nodes($0) == nodes(current)
                }
                guard let id = updated.windows["main"]?.dock?.leaves.first?.last else {
                    throw ProbeError("the outer tab had no exact persisted identifier")
                }
                _ = try await desktopControl(surface, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
                return id
            }
            guard let bounds = screenBounds(window) else { throw ProbeError("the owned window had no usable geometry") }
            let beforeDrop = try await waitBars(false, count: 1)[0]
            let blank = try blankCanvasPoint(beside: beforeDrop, node: terminal.value, in: bounds)
            let tabIntoBlank = try await addedTab(first)
            let firstOuter = try await waitBars(true, count: 1)[0]
            let firstCanvas = try tab("Canvas", in: firstOuter)
            try await dragAcrossCanvas(from: try midpoint(tab(surface, in: firstOuter)), using: firstCanvas, to: blank)
            let added = try await waitDocument("the dock tab did not become a fresh node while preserving its neighbor") {
                nodes($0)[terminal.key] == terminal.value && nodes($0).count == 2
                    && nodes($0).values.contains { $0.dock.leaves == [[tabIntoBlank]] }
                    && $0.windows["main"]?.dock?.leaves == [initialTabs]
            }
            let target: Bar = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                failure: "the original Terminal mini-dock was no longer visible") {
                try bars().filter { !$0.outer }.first { bar in
                    try unique(in: bar.element, pid: pid, role: kAXRadioButtonRole, label: "Terminal") != nil
                }
            }
            let tabIntoMiniDock = try await addedTab(added)
            let secondOuter = try await waitBars(true, count: 1)[0]
            let secondCanvas = try tab("Canvas", in: secondOuter)
            try await dragAcrossCanvas(from: try midpoint(tab(surface, in: secondOuter)), using: secondCanvas,
                                       to: CGPoint(x: target.frame.midX, y: target.frame.midY))
            _ = try await waitDocument("the dock tab did not join the existing Canvas mini-dock") {
                nodes($0)[terminal.key]?.dock.leaves == [terminal.value.dock.leaves[0] + [tabIntoMiniDock]]
                    && nodes($0)[terminal.key]?.rect == terminal.value.rect
                    && nodes($0).count == 2
                    && nodes($0).values.contains { $0.dock.leaves == [[tabIntoBlank]] }
                    && $0.windows["main"]?.dock?.leaves == [initialTabs]
            }
            try MacOSWindowProbe.printJSON(["dockTabAddedCanvasNode": true, "dockTabJoinedCanvasMiniDock": true])
            return
        }
        if mode == "nested-reject-canvas" {
            let nested = try await waitBars(false, count: 1)[0]
            guard let bounds = screenBounds(window), let original = nodes(first).values.first else {
                throw ProbeError("no real terminal geometry for the Canvas rejection check")
            }
            let target = CGPoint(x: nested.frame.midX, y: nested.frame.midY)
            let blank = try blankCanvasPoint(beside: nested, node: original, in: bounds)
            let choice = try await addOuterTab()
            guard let another = try unique(in: choice, pid: pid, role: kAXButtonRole, label: "Canvas") else {
                throw ProbeError("the outer New Tab picker did not offer a second Canvas")
            }
            try press(another, until: deadline, name: "second Canvas")
            let initial = try await waitDocument("both Canvas tabs were not saved") {
                $0.canvases.count == 2 && $0.windows["main"]?.dock?.leaves.first?.count == 2
            }
            let outer = try await waitBars(true, count: 1)[0]
            let canvases = elements(outer.element, kAXChildrenAttribute).filter {
                attribute($0, kAXRoleAttribute) as? String == kAXRadioButtonRole && hasLabel($0, "Canvas")
            }
            guard canvases.count == 2 else { throw ProbeError("expected the original and the new Canvas tab") }
            try await dragAcrossCanvas(from: try midpoint(canvases[1]), using: canvases[0], to: target)
            try await Task.sleep(for: .milliseconds(500))
            guard try recorded() == initial else { throw ProbeError("dragging Canvas into a mini-dock changed its placement") }
            _ = try await waitBars(false, count: 1)
            try await dragAcrossCanvas(from: try midpoint(canvases[1]), using: canvases[0], to: blank)
            try await Task.sleep(for: .milliseconds(500))
            guard try recorded() == initial else { throw ProbeError("dragging Canvas into the blank Canvas changed its placement") }
            try MacOSWindowProbe.printJSON(["canvasRemainedInWindowDock": true, "targetTerminalRemainedOnCanvas": true,
                                           "canvasRejectedBothMiniDockAndBlankArea": true])
            return
        }
        let selectionFocus = mode == "nested-canvas-multi-selection-focus"
        let outsideFocus = mode == "nested-canvas-external-focus"
        guard clipping || mode == "nested-accept-terminal"
                || mode == "nested-legacy-group" || selectionFocus || outsideFocus else {
            throw ProbeError("unknown nested dock mode \(mode)")
        }
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Create new terminal at position 1", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline)
        let positions = try (1...9).compactMap { number -> (AXUIElement, CGRect, Int)? in
            guard let button = try unique(in: window, pid: pid, role: kAXButtonRole,
                                          label: "Create new terminal at position \(number)"),
                  let frame = screenBounds(button) else { return nil }
            return (button, frame, number)
        }
        guard let rightmost = positions.max(by: { $0.1.midX < $1.1.midX }) else {
            throw ProbeError("the Terminal placement picker had no mounted position")
        }
        try press(rightmost.0, until: deadline, name: "rightmost terminal position \(rightmost.2)")
        let initial = try await waitDocument("the second Terminal node was not saved") { nodes($0).count == 2 }
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        try await Task.sleep(for: .seconds(1))
        if clipping {
            _ = try await waitBars(false, count: 2)
            try await pressDesktopControl("Show Sidebar", app: app, pid: pid, until: deadline)
            _ = try await desktopControl("Hide Sidebar", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try await stepCanvasZoom(-3, app: app, pid: pid, until: deadline)
        }
        let mounted = try await waitBars(false, count: 2)
        let ordered = nodes(initial).sorted { $0.value.rect.x < $1.value.rect.x }
        let source = ordered[clipping ? 1 : 0]
        let target = ordered[clipping ? 0 : 1]
        guard ordered[0].value.rect.x < ordered[1].value.rect.x,
              let sourcePanel = source.value.dock.leaves.first?.first,
              let targetPanel = target.value.dock.leaves.first?.first,
              Set(nodes(first).keys).isSubset(of: nodes(initial).keys) else {
            throw ProbeError("the Terminal fixture did not place separate left and right nodes (x: \(source.value.rect.x), \(target.value.rect.x))")
        }
        if selectionFocus || outsideFocus {
            let terminalBar = mounted[outsideFocus ? 1 : 0]
            let terminal: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the chosen Canvas node did not mount a writable Terminal"
            ) {
                var pending = [window]
                var visited = 0
                while let element = pending.popLast() {
                    guard owns(element, pid: pid) else { continue }
                    visited += 1
                    guard visited < 4096 else { throw ProbeError("the Terminal focus tree exceeded its probe budget") }
                    if hasLabel(element, "Focus terminal"),
                       attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                       let frame = screenBounds(element), !frame.isEmpty,
                       frame.midX >= terminalBar.frame.minX, frame.midX <= terminalBar.frame.maxX {
                        return element
                    }
                    pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
                }
                return nil
            }
            try press(terminal, until: deadline, name: "Focus terminal")
            if selectionFocus {
                try await dragDockLayout(app: app, window: window, pid: pid,
                                         from: try grabStrip(mounted[1]), flags: .maskShift)
                // Return activates a sole selection. Backspace reaches Canvas only
                // while no Terminal owns its keyboard and should close both nodes.
                try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
                try await pressShortcut(51, flags: [], app: app, pid: pid, until: deadline)
                _ = try await waitDocument("Canvas Backspace did not close the two selected nodes") {
                    nodes($0).isEmpty && $0.windows == initial.windows
                }
                try MacOSWindowProbe.printJSON(["canvasKeyboardWithBothNodesSelected": true])
                return
            }

            // Another keyboard owner: the rename field of the retained node's tab.
            var pendingTabs = [mounted[0].element]
            var retainedTab: AXUIElement?
            while retainedTab == nil, let element = pendingTabs.popLast() {
                if attribute(element, kAXRoleAttribute) as? String == kAXRadioButtonRole {
                    retainedTab = element
                }
                pendingTabs.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            guard let retainedTab else { throw ProbeError("the retained Terminal node had no tab") }
            try await chooseFromContextMenu("Rename Panel", on: (window, retainedTab), app: app, pid: pid,
                                            until: deadline)
            let rename = try await desktopControl("Panel title", role: kAXTextFieldRole,
                                                  app: app, pid: pid, until: deadline)
            func fieldOwnsKeyboard(_ element: AXUIElement) -> Bool {
                if attribute(element, kAXFocusedAttribute) as? Bool == true { return true }
                return ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                    .map { CFEqual($0, element) } == true
            }
            let _: Bool = try await waitFor(until: deadline, failure: "the tab rename field did not acquire its own focus") {
                fieldOwnsKeyboard(rename.element) ? true : nil
            }
            guard let close = try unique(in: terminalBar.element, pid: pid, role: kAXButtonRole, label: "Close panel") else {
                throw ProbeError("the focused Terminal node had no close control")
            }
            // The mini-dock close button leaves mouse-down focus alone. The workspace
            // update then retires the Terminal while the rename field holds focus.
            try await dragDockLayout(app: app, window: window, pid: pid, from: try midpoint(close))
            let closed = ordered[1].key
            let retained = ordered[0].key
            _ = try await waitDocument("the focused Terminal node did not close") {
                nodes($0)[closed] == nil && nodes($0)[retained] == ordered[0].value && nodes($0).count == 1
            }
            _ = try await waitBars(false, count: 1)
            try await pressShortcut(try layoutKeyCode(for: "a"), app: app, pid: pid, until: deadline)
            try await pressShortcut(try layoutKeyCode(for: "7"), flags: [], app: app, pid: pid, until: deadline)
            let current = try await desktopControl("Panel title", role: kAXTextFieldRole,
                                                  app: app, pid: pid, until: deadline, expectedValue: "7")
            guard fieldOwnsKeyboard(current.element) else {
                throw ProbeError("retiring the Terminal took keyboard focus from the tab rename field")
            }
            try MacOSWindowProbe.printJSON(["terminalRetiredWithoutStealingTextFieldFocus": true])
            return
        }
        if mode == "nested-legacy-group" {
            try await pressDesktopControl("Select Tool", app: app, pid: pid, until: deadline)
            guard let bounds = screenBounds(window) else { throw ProbeError("the group Canvas had no frame") }
            let top = mounted.map(\.frame.minY).min()!
            let blank = CGPoint(x: mounted[0].frame.midX, y: top - 24)
            guard blank.y > bounds.minY + 68, bounds.contains(blank) else {
                throw ProbeError("the Canvas had no blank point to acquire native keyboard focus")
            }
            try await dragDockLayout(app: app, window: window, pid: pid, from: blank, to: blank)
            try await pressShortcut(try layoutKeyCode(for: "a"), flags: .maskCommand,
                                    app: app, pid: pid, until: deadline)
            let before = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
            let anchor = try grabStrip(mounted[1])
            try await dragDockLayout(app: app, window: window, pid: pid, from: anchor,
                                     to: CGPoint(x: anchor.x - 55, y: anchor.y + 35))
            let moved = try await waitDocument("grabbing a selected node did not move both Canvas nodes by one shared offset") {
                guard let left = nodes($0)[ordered[0].key], let right = nodes($0)[ordered[1].key],
                      nodes($0).count == 2, left.dock == ordered[0].value.dock, right.dock == ordered[1].value.dock
                else { return false }
                let dx = left.rect.x - ordered[0].value.rect.x
                let dy = left.rect.y - ordered[0].value.rect.y
                return dx != 0 && dy != 0 && abs(right.rect.x - ordered[1].value.rect.x - dx) <= 0.001
                    && abs(right.rect.y - ordered[1].value.rect.y - dy) <= 0.001
            }
            let settled = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
            guard settled.sequence == before.sequence + 1 else {
                throw ProbeError("the physical group movement was not committed as one durable revision")
            }
            let movedBars = try await waitBars(false, count: 2)
            let inside = try grabStrip(movedBars[1])
            let display = CGDisplayBounds(CGMainDisplayID())
            let outside = [bounds.maxX + 80, bounds.minX - 80]
                .map { CGPoint(x: $0, y: inside.y) }.first { display.contains($0) }
            guard let outside else { throw ProbeError("the group fixture had no drop slot outside its owned window") }
            let originalWindows = ownedWindowIDs(pid: pid)
            let originalSurfaces = ownedDragWindowIDs(pid: pid)
            var noFloatingSurface = false
            try await dragOutsideDock(app: app, window: window, pid: pid, from: inside, to: outside,
                                      windowBounds: bounds, beforeRelease: {
                noFloatingSurface = ownedDragWindowIDs(pid: pid).subtracting(originalSurfaces).isEmpty
            }) {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(3))),
                                                failure: "both selected nodes did not preview the held outside drag") {
                    let preview = try bars().filter { !$0.outer }
                    guard preview.count == 2 else { return nil }
                    return zip(preview, movedBars).allSatisfy { abs($0.frame.minX - $1.frame.minX) >= 25 } ? true : nil
                }
            }
            try await clock.sleep(for: .milliseconds(350))
            let returned = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
            guard returned.document == moved, returned.sequence == settled.sequence,
                  ownedWindowIDs(pid: pid) == originalWindows else {
                throw ProbeError("releasing the selected group outside changed its durable placement or opened a window")
            }
            try MacOSWindowProbe.printJSON(["physicalGroupMovedTogether": true, "physicalGroupStayedInOriginalWindow": true,
                                           "noFloatingGroupDragSurface": noFloatingSurface])
            return
        }
        if clipping {
            let outer = try await waitBars(true, count: 1)[0].frame
            guard let windowFrame = screenBounds(window), outer.minX - windowFrame.minX > 150,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") != nil else {
                throw ProbeError("the dock clipping fixture did not retain the mounted Sidebar")
            }
            let oldGrab = try grabStrip(mounted[0])
            // Stay beyond the main window's own 20-point whole-dock split strip.
            let newGrab = CGPoint(x: outer.minX + 26, y: oldGrab.y)
            let hiddenEdge = mounted[0].frame.minX + newGrab.x - oldGrab.x
            guard hiddenEdge < outer.minX - 35 else {
                throw ProbeError("the planned terminal move did not place its edge beneath the Sidebar")
            }
            trace("positioning the left Terminal under Sidebar x=\(outer.minX); original tab strip \(mounted[0].frame)")
            try await dragDockLayout(app: app, window: window, pid: pid, from: oldGrab, to: newGrab)
            let shifted = try await waitDocument("the target Terminal did not move partly beneath the Sidebar") {
                guard let moved = nodes($0)[target.key] else { return false }
                return moved.rect.x < target.value.rect.x && moved.rect.y == target.value.rect.y && nodes($0).count == 2
            }
            guard let moved = nodes(shifted)[target.key] else { throw ProbeError("the positioned Terminal node retired") }
            let initialFrame = mounted[0].frame
            let actualLeft = initialFrame.minX + (moved.rect.x - target.value.rect.x) * initialFrame.width / target.value.rect.width
            let visibleWidth = min(outer.maxX, actualLeft + initialFrame.width) - outer.minX
            guard actualLeft < outer.minX - 35, visibleWidth > 100 else {
                throw ProbeError("the positioned Terminal did not straddle the Sidebar (x: \(actualLeft), visible width: \(visibleWidth))")
            }
            // The obscured tab strip can lose its Add Tab AX control. Its saved
            // rectangle and unchanged y still identify the mounted drop region.
            let release = CGPoint(x: outer.minX + 26, y: initialFrame.maxY + 68)
            try await verifySidebarSplitPaint(app: app, window: window, pid: pid, report: report,
                                              sidebarRight: outer.minX, targetWidth: visibleWidth,
                                              from: try grabStrip(mounted[1]), to: release, until: deadline)
            _ = try await waitDocument("the clipped indicator did not commit its exact left split") {
                nodes($0).count == 1 && nodes($0)[target.key]?.dock.leaves == [[sourcePanel], [targetPanel]]
            }
            try MacOSWindowProbe.printJSON(["splitPaintVisibleInCanvas": true, "sidebarPixelsUnchanged": true])
            return
        }
        let landing = CGPoint(x: mounted[1].frame.midX, y: mounted[1].frame.midY)
        try await dragDockLayout(app: app, window: window, pid: pid, from: try grabStrip(mounted[0]), to: landing)
        _ = try await waitDocument("the Terminal did not dock into the intended Canvas node") {
            nodes($0).count == 1 && nodes($0)[target.key]?.dock.leaves == [[targetPanel, sourcePanel]]
        }
        _ = try await waitBars(false, count: 1)
        try MacOSWindowProbe.printJSON(["sourceHostRetired": true, "intendedTerminalDockMounted": true])
    }

    private static func verifySidebarSplitPaint(app: AXUIElement, window: AXUIElement, pid: Int32, report: URL,
                                                sidebarRight: CGFloat, targetWidth: CGFloat,
                                                from source: CGPoint, to release: CGPoint,
                                                until deadline: ContinuousClock.Instant) async throws {
        let baseline = report.appendingPathComponent("split-indicator-before.png")
        let dragging = report.appendingPathComponent("split-indicator-held.png")
        defer {
            try? FileManager.default.removeItem(at: baseline)
            try? FileManager.default.removeItem(at: dragging)
        }
        let clock = ContinuousClock()
        let points = [
            CGPoint(x: sidebarRight - 26, y: release.y),
            CGPoint(x: sidebarRight + 22, y: release.y),
            CGPoint(x: sidebarRight + targetWidth * 0.62, y: release.y),
        ]
        func pixels(_ image: CGImage, _ windowFrame: CGRect) -> [SIMD3<Double>]? {
            let bitmap = NSBitmapImageRep(cgImage: image)
            let scale = CGFloat(image.width) / windowFrame.width
            var colors: [SIMD3<Double>] = []
            for point in points {
                var sum = SIMD3<Double>.zero
                for dy in [-3.0, 0, 3.0] {
                    for dx in [-3.0, 0, 3.0] {
                        let x = Int((point.x + dx - windowFrame.minX) * scale)
                        let y = Int((point.y + dy - windowFrame.minY) * scale)
                        guard x >= 0, x < image.width, y >= 0, y < image.height,
                              let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return nil }
                        sum += SIMD3(Double(color.redComponent), Double(color.greenComponent), Double(color.blueComponent))
                    }
                }
                colors.append(sum / 9)
            }
            return colors
        }
        var first: [SIMD3<Double>] = []
        try await MacOSWindowProbe.capture(pid: pid, to: baseline, emitSummary: false,
                                           until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                           desktop: true, expectedLabels: [], pixelWitness: { image, frame in
            guard let colors = pixels(image, frame) else { return false }
            first = colors
            return true
        })
        var changes: [Double] = []
        try await dragDockLayout(app: app, window: window, pid: pid, from: source, to: release, beforeRelease: {
            do {
                try await MacOSWindowProbe.capture(pid: pid, to: dragging, emitSummary: false,
                                                   until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                                   desktop: true, expectedLabels: [], pixelWitness: { image, frame in
                    guard let second = pixels(image, frame) else { return false }
                    changes = zip(first, second).map { before, after in
                        let difference = after - before
                        return (abs(difference.x) + abs(difference.y) + abs(difference.z)) / 3
                    }
                    return changes[0] < 0.02 && changes[1] > 0.05 && changes[2] < 0.035
                })
            } catch {
                throw ProbeError("the mounted left split did not paint only inside the Canvas (sampled RGB changes: \(changes)): \(error.localizedDescription)")
            }
        })
        trace("mounted left split RGB changes: Sidebar \(changes[0]), Canvas indicator \(changes[1]), opposite side \(changes[2]); Sidebar ends at x=\(sidebarRight)")
    }

    private static func verifyCanvasNodeMove(pid: Int32, report: URL, mode: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(65))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let picker = try await desktopControl("Open a surface", role: kAXGroupRole, app: app,
                                              pid: pid, until: deadline, activate: true, maximumWait: .seconds(18))
        let window = picker.window
        guard let canvasChoice = try unique(in: picker.element, pid: pid, role: kAXButtonRole, label: "Canvas") else {
            throw ProbeError("the empty dock did not offer Canvas")
        }
        try press(canvasChoice, until: deadline, name: "Canvas")
        _ = try await desktopControl("Canvas", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        if let sidebar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Hide Sidebar") {
            try press(sidebar, until: deadline, name: "Hide Sidebar")
        }
        if try unique(in: window, pid: pid, role: kAXGroupRole, label: "Canvas Toolbar") == nil,
           let toolbar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Toolbar") {
            try press(toolbar, until: deadline, name: "Toolbar")
        }
        try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)

        let ready = try JSONDecoder().decode(DockLayoutWitness.Engine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let durable = URL(fileURLWithPath: ready.socket).deletingLastPathComponent().appendingPathComponent("document.json")
        func recordedDocument() throws -> DockLayoutWitness.Document {
            try JSONDecoder().decode(
                DockLayoutWitness.self, from: Data(contentsOf: durable)
            ).document
        }
        func recordedNode() throws -> DockLayoutWitness.Node? {
            do {
                let nodes = try recordedDocument().canvases.values.flatMap { $0.nodes.values }
                return nodes.count == 1 ? nodes.first : nil
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return nil
            }
        }
        let sealed: DockLayoutWitness.Node = try await waitFor(until: deadline, failure: "the first Canvas terminal was not saved") {
            try recordedNode()
        }
        guard let panel = sealed.dock.leaves.first?.first else { throw ProbeError("the fixture Canvas node had no terminal") }
        func terminalBar() throws -> AXUIElement? {
            var pending = [window]
            var visited = 0
            var match: AXUIElement?
            while let element = pending.popLast() {
                guard owns(element, pid: pid) else { continue }
                visited += 1
                guard visited < 4096 else { throw ProbeError("the terminal drag tree exceeded its probe budget") }
                if attribute(element, kAXRoleAttribute) as? String == kAXTabGroupRole,
                   try unique(in: element, pid: pid, role: kAXButtonRole, label: "New Tab") != nil,
                   try unique(in: element, pid: pid, role: kAXRadioButtonRole, label: "Canvas") == nil {
                    if match != nil { throw ProbeError("the fixture mounted two terminal tab bars") }
                    match = element
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return match
        }
        func mountedDragStrip(movingBy delta: CGSize) async throws -> (AXUIElement, CGRect, CGPoint) {
            var observation = "the Terminal tab group was absent"
            do {
                return try await waitFor(
                    until: deadline, failure: "the zoomed Canvas terminal did not expose a safe drag strip"
                ) {
                    guard let bar = try terminalBar(), let bounds = screenBounds(bar),
                          let add = try unique(in: bar, pid: pid, role: kAXButtonRole, label: "New Tab"),
                          let addBounds = screenBounds(add), let windowBounds = screenBounds(window) else { return nil }
                    let pointer = CGPoint(x: addBounds.maxX + 16, y: bounds.midY)
                    let release = CGPoint(x: pointer.x + delta.width, y: pointer.y + delta.height)
                    observation = "tab strip \(bounds), pointer path \(pointer) to \(release), window \(windowBounds)"
                    guard bounds.contains(pointer), windowBounds.contains(pointer), windowBounds.contains(release) else { return nil }
                    return (bar, bounds, pointer)
                }
            } catch {
                trace(observation)
                throw error
            }
        }

        if mode == "canvas-move-new-tab" {
            let (bar, _, _) = try await mountedDragStrip(movingBy: .zero)
            guard let add = try unique(in: bar, pid: pid, role: kAXButtonRole, label: "New Tab") else {
                throw ProbeError("the mounted Canvas node did not expose its New Tab button")
            }
            try press(add, until: deadline, name: "Canvas node New Tab")
            func positions() throws -> (CGRect, CGRect)? {
                guard let mountedBar = try terminalBar(),
                      let add = try unique(in: mountedBar, pid: pid, role: kAXButtonRole, label: "New Tab"),
                      let addBounds = screenBounds(add),
                      let picker = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Open a surface"),
                      let terminal = try unique(in: picker, pid: pid, role: kAXButtonRole, label: "Terminal"),
                      let rowBounds = screenBounds(terminal) else { return nil }
                return (addBounds, rowBounds)
            }
            var before: (CGRect, CGRect) = try await waitFor(
                until: deadline, failure: "New Tab did not mount a terminal choice inside the Canvas node"
            ) {
                try positions()
            }
            guard let windowBounds = screenBounds(window), let original = CGEvent(source: nil)?.location else {
                throw ProbeError("the Canvas window or physical pointer was unavailable")
            }
            let point = CGPoint(x: windowBounds.minX + 30, y: before.0.midY + 45)
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            var hit: AXUIElement?
            try DisplayState().requireInputSession()
            guard windowBounds.contains(point), point.x < before.0.minX - 40,
                  CGPreflightPostEventAccess(),
                  NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  CGWarpMouseCursorPosition(point) == .success else {
                throw ProbeError("the wheel target was not the owned blank Canvas")
            }
            defer {
                if CGEvent(source: nil).map({ hypot($0.location.x - point.x, $0.location.y - point.y) < 3 }) == true {
                    _ = CGWarpMouseCursorPosition(original)
                }
            }
            for wheel in 1...2 {
                guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      CGEvent(source: nil).map({ hypot($0.location.x - point.x, $0.location.y - point.y) < 3 }) == true,
                      let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                          wheel1: -44, wheel2: 0, wheel3: 0) else {
                    throw ProbeError("the owned Canvas lost wheel focus")
                }
                event.location = point
                event.post(tap: .cghidEventTap)
                let after: (CGRect, CGRect) = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(5))),
                    failure: "the mounted New Tab picker did not move with its control after wheel \(wheel)"
                ) {
                    guard let moved = try positions(), abs(moved.0.minY - before.0.minY) >= 10,
                          abs((moved.1.minY - moved.0.minY) - (before.1.minY - before.0.minY)) <= 2,
                          abs((moved.1.minX - moved.0.minX) - (before.1.minX - before.0.minX)) <= 2 else { return nil }
                    return moved
                }
                trace("wheel \(wheel) moved the New Tab control and mounted picker by \(after.0.minY - before.0.minY) points")
                try await Task.sleep(for: .seconds(1))
                guard let settled = try positions(), abs(settled.0.minY - after.0.minY) <= 2,
                      abs(settled.1.minY - after.1.minY) <= 2 else {
                    throw ProbeError("the New Tab control and picker did not settle during idle")
                }
                before = settled
            }
            guard try recordedNode()?.rect == sealed.rect else {
                throw ProbeError("panning a mounted picker changed the saved node rectangle")
            }
            try MacOSWindowProbe.printJSON(["relativePositionStayedFixed": true,
                                           "idlePositionStayedFixed": true, "savedNodeGeometryStayedFixed": true])
            return
        }

        if mode == "canvas-move-fullscreen-cross-display" {
            var displayCount: UInt32 = 0
            guard CGGetActiveDisplayList(0, nil, &displayCount) == .success, displayCount >= 2 else {
                throw ProbeError("the fullscreen drag fixture requires a second active display")
            }
            var displays = [CGDirectDisplayID](repeating: 0, count: Int(displayCount))
            guard CGGetActiveDisplayList(displayCount, &displays, &displayCount) == .success else {
                throw ProbeError("the fullscreen drag fixture could not read its active displays")
            }
            let displayFrames = displays.prefix(Int(displayCount)).map(CGDisplayBounds)
            guard let fullScreen = ownedElement(window, kAXFullScreenButtonAttribute, pid: pid) else {
                throw ProbeError("the private Canvas did not expose its native fullscreen control")
            }
            try press(fullScreen, until: deadline, name: "Canvas fullscreen")
            func isFullScreen() -> Bool {
                (attribute(window, "AXFullScreen") as? NSNumber)?.boolValue == true
            }
            defer {
                if isFullScreen() {
                    _ = AXUIElementPerformAction(fullScreen, kAXPressAction as CFString)
                }
            }
            let frame: CGRect = try await waitFor(
                until: deadline, failure: "the original Canvas did not enter native fullscreen"
            ) {
                try DisplayState().requireInputSession()
                guard isFullScreen(), focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      let bounds = screenBounds(window), displayFrames.contains(where: { display in
                          let coverage = display.intersection(bounds)
                          return coverage.width >= display.width - 3 && coverage.height >= display.height - 48
                      })
                else { return nil }
                return bounds
            }
            guard let outside = displayFrames.map({ CGPoint(x: $0.midX, y: $0.midY) })
                .first(where: { !frame.contains($0) }) else {
                throw ProbeError("the active displays offered no point outside the fullscreen Canvas")
            }
            let (_, initial, grab) = try await mountedDragStrip(movingBy: .zero)
            let before = try Data(contentsOf: durable)
            let owned = Set(ownedWindowIDs(pid: pid))
            let restingDragSurfaces = ownedDragWindowIDs(pid: pid)
            try await dragOutsideDock(app: app, window: window, pid: pid, from: grab, to: outside,
                                      windowBounds: frame, beforeRelease: {
                guard isFullScreen(),
                      CGEvent(source: nil).map({ hypot($0.location.x - outside.x, $0.location.y - outside.y) < 3 }) == true else {
                    throw ProbeError("the held pointer did not leave the owned fullscreen window")
                }
                guard ownedDragWindowIDs(pid: pid).subtracting(restingDragSurfaces).isEmpty else {
                    throw ProbeError("the fullscreen drag opened a floating preview outside its window")
                }
            }) {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    failure: "the local Canvas drag did not engage before reaching the fullscreen boundary"
                ) {
                    guard let moved = try terminalBar(), let after = screenBounds(moved) else { return nil }
                    return abs(after.minX - initial.minX) >= 30 ? true : nil
                }
            }
            try await clock.sleep(for: .milliseconds(500))
            guard isFullScreen(), try Data(contentsOf: durable) == before,
                  Set(ownedWindowIDs(pid: pid)) == owned else {
                throw ProbeError("releasing outside the fullscreen Canvas changed its saved layout or windows")
            }
            try MacOSWindowProbe.printJSON(["fullscreenCrossDisplayKeptSource": true])
            return
        }

        // Zoom In and Zoom Out steps from 100% (x1.25 each).
        let zoomSteps: Int
        let delta: CGSize
        switch mode {
        case "canvas-move-unit", "canvas-move-detach", "canvas-move-return-from-outside",
             "canvas-move-recover", "canvas-move-lock", "canvas-move-legacy-lifecycle",
             "canvas-move-cross-window-dock", "canvas-move-cross-window-canvas",
             "canvas-move-cross-window-unrelated-release", "canvas-move-cross-window-ghost-caption":
            zoomSteps = 0
            delta = CGSize(width: 200, height: 150)
        case "canvas-move-half":
            zoomSteps = -3
            delta = CGSize(width: 100, height: 60)
        case "canvas-move-double":
            zoomSteps = 3
            delta = CGSize(width: -200, height: -100)
        default: throw ProbeError("unknown Canvas node movement case \(mode)")
        }
        let zoom = pow(1.25, Double(zoomSteps))
        let expected = CGSize(width: delta.width / zoom, height: delta.height / zoom)
        if mode == "canvas-move-double" {
            // Zoom centers on the scene midpoint, so prepare a lower and more central grip.
            let preparation = CGSize(width: 120, height: 155)
            let (_, _, pointer) = try await mountedDragStrip(movingBy: preparation)
            try await dragDockLayout(app: app, window: window, pid: pid, from: pointer,
                                     to: CGPoint(x: pointer.x + preparation.width, y: pointer.y + preparation.height))
            let _: Bool = try await waitFor(until: deadline, failure: "the fixture could not position the Terminal for the zoomed-in move") {
                guard let node = try recordedNode(), node.rect != sealed.rect else { return nil }
                return true
            }
        }
        if zoomSteps != 0 {
            try await stepCanvasZoom(zoomSteps, app: app, pid: pid, until: deadline)
        }
        let (bar, initial, grab) = try await mountedDragStrip(movingBy: delta)
        guard owns(bar, pid: pid), let before = try recordedNode() else {
            throw ProbeError("the Canvas terminal retired before pointer movement")
        }
        trace("sampling the mounted Canvas tab strip at \(initial), pointer start \(grab)")
        let oldWindows = Set(ownedWindowIDs(pid: pid))
        let returnsFromOutside = mode == "canvas-move-return-from-outside"
        if returnsFromOutside || mode == "canvas-move-detach" || mode.hasPrefix("canvas-move-cross-window-") {
            guard let windowBounds = screenBounds(window), oldWindows.count == 1 else {
                throw ProbeError("detachment requires exactly one original owned window")
            }
            let display = CGDisplayBounds(CGMainDisplayID())
            let outside = [
                CGPoint(x: windowBounds.maxX + 80, y: grab.y),
                CGPoint(x: windowBounds.minX - 80, y: grab.y),
            ].first { display.contains($0) }
            guard let outside else { throw ProbeError("the fixture display has no usable margin outside the Canvas window") }
            let restingDragSurfaces = ownedDragWindowIDs(pid: pid)
            var windowsWhileInside = Set<UInt32>()
            var windowsWhileOutside = Set<UInt32>()
            let originalBytes = returnsFromOutside ? try Data(contentsOf: durable) : nil
            try await dragOutsideDock(app: app, window: window, pid: pid,
                                      from: grab, to: outside, windowBounds: windowBounds,
                                      returnTo: returnsFromOutside ? grab : nil, beforeRelease: {
                windowsWhileOutside = ownedDragWindowIDs(pid: pid)
            }, afterReturn: {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    failure: "returning to the original Canvas grab did not clear the outside ghost and restore the preview"
                ) {
                    guard let moved = try terminalBar(), let after = screenBounds(moved),
                          abs(after.minX - initial.minX) <= 1, abs(after.minY - initial.minY) <= 1,
                          ownedDragWindowIDs(pid: pid).subtracting(restingDragSurfaces).isEmpty
                    else { return nil }
                    return true
                }
            }) {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    failure: "the Canvas drag did not engage before crossing the window edge"
                ) {
                    guard let moved = try terminalBar(), let after = screenBounds(moved) else { return nil }
                    return abs(after.minX - initial.minX) >= 30 ? true : nil
                }
                windowsWhileInside = ownedDragWindowIDs(pid: pid)
            }
            if returnsFromOutside {
                guard try Data(contentsOf: durable) == originalBytes,
                      ownedWindowIDs(pid: pid) == oldWindows else {
                    throw ProbeError("a drag released after re-entering the source changed the saved layout or opened a window")
                }
                try MacOSWindowProbe.printJSON([
                    "outsideNodeFloatingGhost": !windowsWhileOutside.subtracting(restingDragSurfaces).isEmpty,
                    "outsideGhostClearedOnReturn": true,
                    "returnReleaseKeptSource": true,
                ])
                return
            }
            let detached: AXUIElement = try await waitFor(
                until: deadline, failure: "a live Canvas node drag released outside did not open a window for its terminal"
            ) {
                let currentWindows = Set(ownedWindowIDs(pid: pid))
                let document = try recordedDocument()
                let detached = document.windows.filter { $0.key != "main" }
                guard oldWindows.isSubset(of: currentWindows), currentWindows.count == oldWindows.count + 1,
                      detached.count == 1, detached.values.first?.dock?.leaves == [[panel]],
                      document.canvases.values.allSatisfy({ $0.nodes.isEmpty })
                else { return nil }
                return try elements(app, kAXWindowsAttribute).first { candidate in
                    guard !CFEqual(candidate, window) else { return false }
                    return try unique(in: candidate, pid: pid, role: kAXRadioButtonRole, label: "Terminal") != nil
                        || unique(in: candidate, pid: pid, role: kAXButtonRole, label: "Focus terminal") != nil
                }
            }
            if mode != "canvas-move-detach" {
                if mode == "canvas-move-cross-window-ghost-caption" {
                    try await verifyFloatingDragGhost(app: app, main: window, detached: detached,
                                                      pid: pid, durable: durable, until: deadline)
                    return
                }
                try await verifyCrossWindowDrop(app: app, main: window, detached: detached, pid: pid,
                                                panel: panel, durable: durable, mode: mode,
                                                initialWindows: oldWindows,
                                                floatingGhost: !windowsWhileOutside.subtracting(restingDragSurfaces).isEmpty,
                                                ghostHiddenInside: windowsWhileInside.subtracting(restingDragSurfaces).isEmpty,
                                                until: deadline)
                return
            }
            guard let frame = screenBounds(detached),
                  let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: durable)) as? [String: Any],
                  let storedDocument = stored["document"] as? [String: Any],
                  let windows = storedDocument["windows"] as? [String: [String: Any]],
                  let detachedRecord = windows.first(where: { $0.key != "main" })?.value else {
                throw ProbeError("the mounted detached window had no frame or durable dock")
            }
            struct DetachEvidence: Encodable {
                let originalWindows = 1
                let windowsAfterDetach = 2
                let originalNodeCount = 1
                let nodesAfterDetach = 0
                let outsideNodeFloatingGhost: Bool
                let requestedOrigin: [CGFloat]
                let observedOrigin: [CGFloat]
                let durableWindowKeys: [String]
            }
            try MacOSWindowProbe.printJSON(DetachEvidence(
                outsideNodeFloatingGhost: !windowsWhileOutside.subtracting(restingDragSurfaces).isEmpty,
                requestedOrigin: [outside.x - 24, outside.y - 12],
                observedOrigin: [frame.minX, frame.minY],
                durableWindowKeys: detachedRecord.keys.sorted()
            ))
            return
        }
        func recordedSequence() throws -> UInt64 {
            try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).sequence
        }
        let sequenceBefore = try recordedSequence()
        let lifecycle = mode == "canvas-move-legacy-lifecycle"
        let atUnit = mode == "canvas-move-unit" || lifecycle
        if atUnit {
            try await dragDockLayout(app: app, window: window, pid: pid, from: grab,
                                     to: CGPoint(x: grab.x + 3, y: grab.y))
            try await clock.sleep(for: .milliseconds(260))
            guard try recordedNode()?.rect == before.rect, try recordedSequence() == sequenceBefore,
                  Set(ownedWindowIDs(pid: pid)) == oldWindows else {
                throw ProbeError("a three-point Canvas movement escaped the drag dead zone")
            }
        }
        let release = CGPoint(x: grab.x + delta.width, y: grab.y + delta.height)
        func verifyLockedDrag(_ node: DockLayoutWitness.Node, at bounds: CGRect,
                              from start: CGPoint, to end: CGPoint) async throws {
            try await pressDesktopControl("Lock", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Unlock", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try await dragDockLayout(app: app, window: window, pid: pid, from: start, to: end, beforeRelease: {
                guard let mounted = try terminalBar(), let current = screenBounds(mounted),
                      abs(current.minX - bounds.minX) <= 2, abs(current.minY - bounds.minY) <= 2 else {
                    throw ProbeError("a physical drag moved the locked native preview")
                }
            })
            try await Task.sleep(for: .milliseconds(500))
            guard try recordedNode()?.rect == node.rect,
                  Set(ownedWindowIDs(pid: pid)) == oldWindows else {
                throw ProbeError("a physical drag saved new geometry or opened a window while locked")
            }
        }
        if mode == "canvas-move-lock" {
            try await verifyLockedDrag(before, at: initial, from: grab, to: release)
            trace("the first physical title drag left both the locked preview and saved rectangle in place")
            try await pressDesktopControl("Unlock", app: app, pid: pid, until: deadline, activate: true)
            _ = try await desktopControl("Lock", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        }
        if lifecycle {
            try await pressShortcut(try layoutKeyCode(for: "n"), flags: [.maskCommand, .maskShift],
                                    app: app, pid: pid, until: deadline)
            let other: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the fixture could not open a second owned window to blur the Canvas"
            ) {
                guard ownedWindowIDs(pid: pid).count == oldWindows.count + 1 else { return nil }
                return elements(app, kAXWindowsAttribute).first { !CFEqual($0, window) }
            }
            func focus(_ target: AXUIElement) {
                _ = AXUIElementPerformAction(target, kAXRaiseAction as CFString)
                _ = AXUIElementSetAttributeValue(target, kAXMainAttribute as CFString, kCFBooleanTrue)
            }
            focus(window)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the original Canvas did not regain focus before the held drag") {
                focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true ? true : nil
            }
            try await dragDockLayout(app: app, window: window, pid: pid, from: grab, to: release,
                                     releaseWindow: other, beforeRelease: {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                                failure: "the node did not move visibly before losing focus") {
                    guard let moved = try terminalBar(), let frame = screenBounds(moved),
                          try recordedSequence() == sequenceBefore else { return nil }
                    return abs(frame.minX - initial.minX - delta.width) <= 3 ? true : nil
                }
                focus(other)
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                                failure: "the node did not restore its original placement when its window blurred") {
                    guard focusedWindow(app, pid: pid).map({ CFEqual($0, other) }) == true,
                          let restored = try terminalBar(), let bounds = screenBounds(restored),
                          try recordedNode()?.rect == before.rect, try recordedSequence() == sequenceBefore else { return nil }
                    return abs(bounds.minX - initial.minX) <= 3 && abs(bounds.minY - initial.minY) <= 3 ? true : nil
                }
            })
            guard let close = ownedElement(other, kAXCloseButtonAttribute, pid: pid) else {
                throw ProbeError("the fixture blur window had no close control")
            }
            try press(close, until: deadline, name: "close the fixture blur window")
            focus(window)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the original Canvas did not remain after the blur fixture closed") {
                ownedWindowIDs(pid: pid) == oldWindows && focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true ? true : nil
            }
        }
        if mode == "canvas-move-recover" || lifecycle {
            try await dragDockLayout(app: app, window: window, pid: pid, from: grab, to: release,
                                     afterButtonlessMotion: {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(5))),
                    failure: "the Canvas preview remained after a buttonless pointer move"
                ) {
                    guard let restored = try terminalBar(), let bounds = screenBounds(restored),
                          try recordedNode()?.rect == before.rect, try recordedSequence() == sequenceBefore else { return nil }
                    return abs(bounds.minX - initial.minX) <= 3
                        && abs(bounds.minY - initial.minY) <= 3 ? true : nil
                }
                trace("buttonless pointer motion canceled the mounted preview before any release")
            }) {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(5))),
                    failure: "the first physical pointer drag did not display a live preview"
                ) {
                    guard let preview = try terminalBar(), let bounds = screenBounds(preview),
                          try recordedNode()?.rect == before.rect, try recordedSequence() == sequenceBefore else { return nil }
                    return abs(bounds.minX - initial.minX - delta.width) <= 3
                        && abs(bounds.minY - initial.minY - delta.height) <= 3 ? true : nil
                }
            }
        }
        try await dragDockLayout(app: app, window: window, pid: pid, from: grab, to: release, beforeRelease: {
            if atUnit {
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    failure: "the mounted Canvas preview did not preserve the grab offset"
                ) {
                    guard let moved = try terminalBar(), let bounds = screenBounds(moved),
                          try recordedNode()?.rect == before.rect, try recordedSequence() == sequenceBefore else { return nil }
                    return abs(bounds.minX - initial.minX - delta.width) <= 3
                        && abs(bounds.minY - initial.minY - delta.height) <= 3 ? true : nil
                }
            }
        })
        let moved: DockLayoutWitness.Node = try await waitFor(until: deadline, failure: "the Canvas terminal did not save its pointer move") {
            guard let node = try recordedNode(), node.rect != before.rect else { return nil }
            return node
        }
        let world = CGSize(width: moved.rect.x - before.rect.x, height: moved.rect.y - before.rect.y)
        guard abs(world.width - expected.width) <= 2, abs(world.height - expected.height) <= 2,
              moved.dock.leaves == [[panel]], Set(ownedWindowIDs(pid: pid)) == oldWindows else {
            throw ProbeError("the Canvas move changed by \(world) instead of \(expected), or changed its owned window and panel")
        }
        trace("native Canvas at \(Int((zoom * 100).rounded()))% moved \(panel) by \(world) and stayed in its original window")
        if mode == "canvas-move-lock" {
            let reverse = CGSize(width: -delta.width, height: -delta.height)
            let (_, movedBounds, start) = try await mountedDragStrip(movingBy: reverse)
            let end = CGPoint(x: start.x + reverse.width, y: start.y + reverse.height)
            try await verifyLockedDrag(moved, at: movedBounds, from: start, to: end)
            trace("the unlocked drag committed the move and the relocked drag left it in place")
        }
        if atUnit {
            guard try recordedSequence() == sequenceBefore + 1 else {
                throw ProbeError("the unit-zoom drag did not commit exactly one durable revision")
            }
            try await pressShortcut(try layoutKeyCode(for: "z"), flags: .maskCommand, app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "Command-Z did not restore the pointer move") {
                try recordedNode()?.rect == before.rect ? true : nil
            }
            trace("the Canvas preview retained the grab offset, the tiny drag was ignored, and Command-Z restored the original position")
        }
        struct Evidence: Encodable {
            let zoom: Double
            let worldX: CGFloat
            let worldY: CGFloat
            let exactThreePointNudge: Bool
            let unitZoomSingleCommit: Bool
            let nativeBlurRestoredNode: Bool
            let nativeButtonlessDragRecovered: Bool
        }
        try MacOSWindowProbe.printJSON(Evidence(zoom: zoom, worldX: world.width, worldY: world.height,
                                                exactThreePointNudge: atUnit, unitZoomSingleCommit: atUnit,
                                                nativeBlurRestoredNode: lifecycle,
                                                nativeButtonlessDragRecovered: lifecycle || mode == "canvas-move-recover"))
    }

    private static func ownedDragWindowIDs(pid: Int32) -> Set<UInt32> {
        let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
            as? [[String: Any]] ?? []
        return Set(windows.compactMap { window in
            guard window[kCGWindowOwnerPID as String] as? Int32 == pid else { return nil }
            return window[kCGWindowNumber as String] as? UInt32
        })
    }

    private static func verifyFloatingDragGhost(app: AXUIElement, main: AXUIElement, detached: AXUIElement,
                                                pid: Int32, durable: URL,
                                                until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        _ = AXUIElementPerformAction(detached, kAXRaiseAction as CFString)
        let initialTab = try await desktopControl("Terminal", role: kAXRadioButtonRole, app: app,
                                                  pid: pid, until: deadline)
        guard CFEqual(initialTab.window, detached), let sourceFrame = screenBounds(detached),
              let mainFrame = screenBounds(main) else {
            throw ProbeError("the floating preview fixture requires the raised, detached Terminal")
        }
        let caption = "Fixture <b>literal</b>"
        try await chooseFromContextMenu("Rename Panel", target: "Terminal", role: kAXRadioButtonRole,
                                        app: app, pid: pid, until: deadline)
        try await replaceDesktopText("Panel title", role: kAXTextFieldRole, from: "Terminal", to: caption,
                                     app: app, pid: pid, until: deadline)
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        let tab = try await desktopControl(caption, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        guard CFEqual(tab.window, detached), let tabBounds = screenBounds(tab.element) else {
            throw ProbeError("the detached Terminal did not expose its literal renamed caption")
        }
        let display = CGDisplayBounds(CGMainDisplayID())
        let outside = [
            CGPoint(x: display.minX + 24, y: display.midY),
            CGPoint(x: display.maxX - 24, y: display.midY),
            CGPoint(x: display.midX, y: display.maxY - 40),
        ].first { !mainFrame.contains($0) && !sourceFrame.contains($0) }
        guard let outside else { throw ProbeError("there is no pointer target outside both owned windows") }
        let restingSurfaces = ownedDragWindowIDs(pid: pid)
        let restingDocument = try Data(contentsOf: durable)
        try await dragOutsideDock(app: app, window: detached, pid: pid,
                                  from: CGPoint(x: tabBounds.midX, y: tabBounds.midY), to: outside,
                                  windowBounds: sourceFrame, beforeRelease: {
            let ghostID: UInt32 = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the held outside drag did not present a floating preview at the pointer"
            ) {
                let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                        kCGNullWindowID) as? [[String: Any]] ?? []
                return windows.lazy.compactMap { record -> UInt32? in
                    guard record[kCGWindowOwnerPID as String] as? Int32 == pid,
                          let id = record[kCGWindowNumber as String] as? UInt32, !restingSurfaces.contains(id),
                          let bounds = record[kCGWindowBounds as String] as? [String: Any],
                          CGRect(dictionaryRepresentation: bounds as CFDictionary)?.contains(outside) == true
                    else { return nil }
                    return id
                }.first
            }
            let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            guard let ghost = content.windows.first(where: { $0.windowID == ghostID && $0.isOnScreen }) else {
                throw ProbeError("the new floating preview retired before its native capture")
            }
            guard (200...800).contains(ghost.frame.width), (80...600).contains(ghost.frame.height) else {
                throw ProbeError("floating preview escaped its size bounds: \(ghost.frame.size)")
            }
            let filter = SCContentFilter(desktopIndependentWindow: ghost)
            let config = SCStreamConfiguration()
            config.width = Int((ghost.frame.width * CGFloat(filter.pointPixelScale)).rounded())
            config.height = Int((ghost.frame.height * CGFloat(filter.pointPixelScale)).rounded())
            config.ignoreShadowsSingleWindow = true
            config.showsCursor = false
            let pixels = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
            guard try MacOSWindowProbe.desktopLabels(in: pixels, expected: [caption],
                                                       matchWords: false, textRegion: nil) == [caption] else {
                throw ProbeError("the floating preview did not paint the literal markup-like Terminal caption")
            }
        }) {
            guard try Data(contentsOf: durable) == restingDocument else {
                throw ProbeError("the held drag changed the detached Terminal placement")
            }
        }
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "the floating preview or its change to placement survived release outside the owned windows"
        ) {
            guard try Data(contentsOf: durable) == restingDocument,
                  ownedDragWindowIDs(pid: pid) == restingSurfaces else { return nil }
            return true
        }
        try MacOSWindowProbe.printJSON(["floatingGhostBoundedWithLiteralCaption": true])
    }

    private static func verifyCrossWindowDrop(app: AXUIElement, main: AXUIElement, detached: AXUIElement,
                                              pid: Int32, panel: String, durable: URL, mode: String,
                                              initialWindows: Set<UInt32>, floatingGhost: Bool,
                                              ghostHiddenInside: Bool,
                                              until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let twoWindows = ownedWindowIDs(pid: pid)
        let sourceWitness = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
        let sourceDocument = sourceWitness.document
        guard twoWindows.count == 2, initialWindows.isSubset(of: twoWindows),
              let sourceFrame = screenBounds(detached), let mainFrame = screenBounds(main),
              let originalDock = sourceDocument.windows["main"]?.dock,
              let originalDockPanels = originalDock.leaves.first else {
            throw ProbeError("the cross-window drag did not start with the actual detached terminal and original dock")
        }
        _ = AXUIElementPerformAction(detached, kAXRaiseAction as CFString)
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                        failure: "the detached Terminal window could not receive the physical mouse down") {
            focusedWindow(app, pid: pid).map { CFEqual($0, detached) } == true ? true : nil
        }
        let source: CGRect = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                               failure: "the detached window did not mount its real Terminal tab") {
            guard let tab = try unique(in: detached, pid: pid, role: kAXRadioButtonRole, label: "Terminal") else {
                return nil
            }
            return screenBounds(tab)
        }
        let grab = CGPoint(x: source.midX, y: source.midY)
        let toCanvas = mode == "canvas-move-cross-window-canvas"
        let unrelatedRelease = mode == "canvas-move-cross-window-unrelated-release"
        let openCanvas = [0.45, 0.30, 0.60].map {
            CGPoint(x: mainFrame.minX + mainFrame.width * $0, y: mainFrame.midY)
        }.first { !sourceFrame.contains($0) }
        let landing: CGPoint
        if toCanvas {
            guard let openCanvas else {
                throw ProbeError("the private detached window covered every safe landing point in the Canvas")
            }
            landing = openCanvas
        } else {
            guard let canvasTab = try unique(in: main, pid: pid, role: kAXRadioButtonRole, label: "Canvas"),
                  let target = screenBounds(canvasTab) else {
                throw ProbeError("the original main dock did not expose a tab target")
            }
            landing = CGPoint(x: target.midX, y: target.midY)
        }
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var targetHit: AXUIElement?
        guard mainFrame.contains(landing), !sourceFrame.contains(landing),
              AXUIElementCopyElementAtPosition(system, Float(landing.x), Float(landing.y), &targetHit) == .success,
              targetHit.map({ owns($0, pid: pid) }) == true else {
            throw ProbeError("the cross-window target is occluded or outside the other owned native window")
        }
        let before = try Data(contentsOf: durable)
        func checkHeldSource() throws {
            guard try Data(contentsOf: durable) == before, ownedWindowIDs(pid: pid) == twoWindows else {
                throw ProbeError("merely moving the held pointer changed the durable placement")
            }
        }
        var outsidePreserved = false
        var escapePreserved = false
        var tabGhostOutside = floatingGhost
        var tabGhostHiddenInside = ghostHiddenInside
        if !toCanvas && !unrelatedRelease {
            let display = CGDisplayBounds(CGMainDisplayID())
            let outside = [
                CGPoint(x: display.minX + 24, y: display.midY),
                CGPoint(x: display.maxX - 24, y: display.midY),
                CGPoint(x: display.midX, y: display.maxY - 40),
            ].first { !mainFrame.contains($0) && !sourceFrame.contains($0) }
            guard let outside else { throw ProbeError("there is no safe release point outside either fixture window") }
            let restingSurfaces = ownedDragWindowIDs(pid: pid)
            try await dragOutsideDock(app: app, window: detached, pid: pid, from: grab, to: outside,
                                      windowBounds: sourceFrame, beforeRelease: {
                tabGhostOutside = !ownedDragWindowIDs(pid: pid).subtracting(restingSurfaces).isEmpty
            }) {
                try checkHeldSource()
                tabGhostHiddenInside = ownedDragWindowIDs(pid: pid).subtracting(restingSurfaces).isEmpty
            }
            try await clock.sleep(for: .milliseconds(350))
            try checkHeldSource()
            outsidePreserved = true

            try await dragOutsideDock(app: app, window: detached, pid: pid, from: grab, to: landing,
                                      windowBounds: sourceFrame, beforeRelease: {
                try checkHeldSource()
                guard let down = CGEvent(keyboardEventSource: nil, virtualKey: 53, keyDown: true),
                      let up = CGEvent(keyboardEventSource: nil, virtualKey: 53, keyDown: false) else {
                    throw ProbeError("could not issue Escape to the owned detached window")
                }
                down.flags = []
                up.flags = []
                down.postToPid(pid)
                up.postToPid(pid)
                try await clock.sleep(for: .milliseconds(200))
            }) { try checkHeldSource() }
            try await clock.sleep(for: .milliseconds(350))
            try checkHeldSource()
            escapePreserved = true
        }

        // The middle release occurs over a different valid drop region. If it
        // consumes the left capture, a late durable write cannot mimic the dock placement.
        let intermediate: CGPoint
        if unrelatedRelease {
            var intermediateHit: AXUIElement?
            guard let openCanvas, hypot(openCanvas.x - landing.x, openCanvas.y - landing.y) > 40,
                  AXUIElementCopyElementAtPosition(system, Float(openCanvas.x), Float(openCanvas.y),
                                                   &intermediateHit) == .success,
                  intermediateHit.map({ owns($0, pid: pid) }) == true else {
                throw ProbeError("the unrelated release needs an exposed Canvas point distinct from the final dock")
            }
            intermediate = openCanvas
        } else {
            intermediate = landing
        }
        var releaseMiddleOnFailure: CGEvent?
        defer {
            if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid {
                releaseMiddleOnFailure?.post(tap: .cghidEventTap)
            }
        }
        try await dragOutsideDock(app: app, window: detached, pid: pid, from: grab, to: intermediate,
                                  windowBounds: sourceFrame, returnTo: unrelatedRelease ? landing : nil,
                                  beforeRelease: {
            try checkHeldSource()
            if unrelatedRelease {
                try DisplayState().requireInputSession()
                guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      CGEventSource.buttonState(.combinedSessionState, button: .left),
                      CGEventSource.buttonState(.combinedSessionState, button: .center),
                      let up = CGEvent(mouseEventSource: nil, mouseType: .otherMouseUp,
                                       mouseCursorPosition: intermediate, mouseButton: .center) else {
                    throw ProbeError("the two physical button gestures must both be held over the target")
                }
                up.post(tap: .cghidEventTap)
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(2))),
                    failure: "the middle-button release did not leave the original left drag held"
                ) {
                    !CGEventSource.buttonState(.combinedSessionState, button: .center)
                        && CGEventSource.buttonState(.combinedSessionState, button: .left) ? true : nil
                }
                releaseMiddleOnFailure = nil
                try await clock.sleep(for: .milliseconds(350))
                try checkHeldSource()
            }
        }) {
            try checkHeldSource()
            if unrelatedRelease {
                try DisplayState().requireInputSession()
                guard let point = CGEvent(source: nil)?.location, sourceFrame.contains(point),
                      NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      CGEventSource.buttonState(.combinedSessionState, button: .left),
                      !CGEventSource.buttonState(.combinedSessionState, button: .center),
                      let down = CGEvent(mouseEventSource: nil, mouseType: .otherMouseDown,
                                         mouseCursorPosition: point, mouseButton: .center),
                      let cleanup = CGEvent(mouseEventSource: nil, mouseType: .otherMouseUp,
                                            mouseCursorPosition: point, mouseButton: .center) else {
                    throw ProbeError("could not begin a separate middle-button gesture inside the source window")
                }
                releaseMiddleOnFailure = cleanup
                down.post(tap: .cghidEventTap)
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(2))),
                    failure: "the native session did not register the separate middle-button press"
                ) {
                    CGEventSource.buttonState(.combinedSessionState, button: .center) ? true : nil
                }
            }
        }
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the native cross-window pointer release did not commit the panel into the intended \(toCanvas ? "Canvas" : "dock") target"
        ) {
            let document = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable)).document
            guard document.windows.count == 1, ownedWindowIDs(pid: pid) == initialWindows else { return nil }
            if toCanvas {
                let canvasNodes = document.canvases.values.flatMap { $0.nodes.values }
                guard canvasNodes.count == 1, canvasNodes.first?.dock.leaves == [[panel]],
                      document.windows["main"]?.dock == originalDock else { return nil }
            } else {
                guard let dock = document.windows["main"]?.dock, dock.id == originalDock.id,
                      dock.leaves.count == 1, dock.leaves[0].count == originalDockPanels.count + 1,
                      Set(dock.leaves[0]) == Set(originalDockPanels + [panel]),
                      document.canvases.values.allSatisfy({ $0.nodes.isEmpty }) else { return nil }
            }
            return try unique(in: main, pid: pid, role: kAXRadioButtonRole, label: "Terminal") == nil ? nil : true
        }
        // Observe persistence after the destination and empty source have settled:
        // the cross-window release must not also submit a source-side edit.
        try await clock.sleep(for: .milliseconds(500))
        let committed = try JSONDecoder().decode(DockLayoutWitness.self, from: Data(contentsOf: durable))
        guard committed.sequence >= sourceWitness.sequence else {
            throw ProbeError("the cross-window document sequence moved backwards")
        }
        let revisionDelta = committed.sequence - sourceWitness.sequence
        trace("the accepted cross-window drop advanced the durable sequence by \(revisionDelta)")
        try MacOSWindowProbe.printJSON([
            "samePanelDetachedFromCanvas": true,
            "oneDestinationRevision": revisionDelta == 1,
            "sourceWindowClosedAfterCrossWindowDrop": true,
            "existingDockReceivedPanel": !toCanvas,
            "canvasReceivedNewNode": toCanvas,
            "unclaimedDetachedDropPreservedSource": outsidePreserved,
            "escapePreservedSource": escapePreserved,
            "unrelatedReleasePreservedHeldSource": unrelatedRelease,
            "floatingGhostWhileOutside": tabGhostOutside,
            "floatingGhostHiddenInside": tabGhostHiddenInside,
        ])
    }

    private static func dragOutsideDock(app: AXUIElement, window: AXUIElement, pid: Int32,
                                       from: CGPoint, to: CGPoint, windowBounds: CGRect,
                                       returnTo: CGPoint? = nil,
                                       beforeRelease: (() async throws -> Void)? = nil,
                                       afterReturn: (() async throws -> Void)? = nil,
                                       verifyEngaged: () async throws -> Void) async throws {
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var hit: AXUIElement?
        try DisplayState().requireInputSession()
        guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
              AXUIElementCopyElementAtPosition(system, Float(from.x), Float(from.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true, let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the external Dock drag cannot start on the owned Terminal")
        }
        var point = from
        var held = false
        func post(_ kind: CGEventType) throws {
            try DisplayState().requireInputSession()
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  CGWarpMouseCursorPosition(point) == .success,
                  let event = CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point,
                                      mouseButton: .left) else {
                throw ProbeError("could not post a physical movement for the owned Dock drag")
            }
            // The system routes drag and release to the window that received mouse-down.
            event.flags = []
            event.post(tap: .cghidEventTap)
        }
        defer {
            if held { try? post(.leftMouseUp) }
            _ = CGWarpMouseCursorPosition(previous)
        }
        try post(.mouseMoved)
        try post(.leftMouseDown)
        held = true
        let arm = from.x > windowBounds.midX ? -52.0 : 52.0
        for step in 1...4 {
            point.x = from.x + arm * CGFloat(step) / 4
            try post(.leftMouseDragged)
            try await Task.sleep(for: .milliseconds(30))
        }
        try await verifyEngaged()
        point = to
        try post(.leftMouseDragged)
        try await Task.sleep(for: .milliseconds(300))
        try await beforeRelease?()
        if let returnTo {
            point = returnTo
            try post(.leftMouseDragged)
            try await afterReturn?()
        }
        try post(.leftMouseUp)
        held = false
        trace("the confirmed Terminal drag was released at \(point), from \(windowBounds)")
    }

    private static func dragDockLayout(app: AXUIElement, window: AXUIElement, pid: Int32,
                                      from: CGPoint, to: CGPoint? = nil, flags: CGEventFlags = [],
                                      waypoint: (CGPoint, () async throws -> Void)? = nil,
                                      afterButtonlessMotion: (() async throws -> Void)? = nil,
                                      releaseWindow: AXUIElement? = nil,
                                      beforeRelease: (() async throws -> Void)? = nil) async throws {
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        guard let previous = CGEvent(source: nil)?.location else { throw ProbeError("could not read the native pointer") }
        var point = from
        var held = false
        func post(_ kind: CGEventType) throws {
            try DisplayState().requireInputSession()
            var hit: AXUIElement?
            let focused = focusedWindow(app, pid: pid)
            let ordinaryFocus = focused.map { CFEqual($0, window) } == true
            let releaseFocus = kind == .leftMouseUp && releaseWindow.map { allowed in
                focused.map { CFEqual($0, allowed) } == true && owns(allowed, pid: pid)
            } == true
            guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  ordinaryFocus || releaseFocus,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  CGWarpMouseCursorPosition(point) == .success,
                  let event = CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point,
                                      mouseButton: .left) else { throw ProbeError("the Dock drag left the owned native window") }
            if to == nil {
                event.flags = flags
                event.setIntegerValueField(.mouseEventClickState, value: 1)
            }
            event.post(tap: .cghidEventTap)
        }
        defer {
            if held { try? post(.leftMouseUp) }
            _ = CGWarpMouseCursorPosition(previous)
        }
        try post(.mouseMoved)
        try post(.leftMouseDown)
        held = true
        func move(to destination: CGPoint) async throws {
            let origin = point
            for step in 1...12 {
                let share = CGFloat(step) / 12
                point = CGPoint(x: origin.x + share * (destination.x - origin.x), y: origin.y + share * (destination.y - origin.y))
                try post(.leftMouseDragged)
                try await Task.sleep(for: .milliseconds(30))
            }
        }
        if let (waypoint, verify) = waypoint {
            try await move(to: waypoint)
            try await verify()
        }
        if let to {
            try await move(to: to)
        } else {
            try await Task.sleep(for: .milliseconds(50))
        }
        try await beforeRelease?()
        if let afterButtonlessMotion {
            try post(.mouseMoved)
            try await afterButtonlessMotion()
        }
        try post(.leftMouseUp)
        held = false
    }
}
