import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// Presses the toolbar's Add Files Panel and takes the placement
    /// picker's best spot when the Canvas offers one.
    static func addFilesPanel(app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant,
                              activate: Bool = false, maximumWait: Duration = .seconds(6)) async throws {
        let button = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: activate, maximumWait: maximumWait)
        try press(button.element, until: deadline, name: "Add Files Panel")
        let position = "Create new files at position 1"
        let clock = ContinuousClock()
        let offered = min(deadline, clock.now.advanced(by: .seconds(2)))
        while clock.now < offered {
            if let ghost = try unique(in: button.window, pid: pid, role: kAXButtonRole, label: position) {
                try press(ghost, until: deadline, name: position)
                return
            }
            try await Task.sleep(for: .milliseconds(50))
        }
    }

    /// The Canvas Files panels of the window with their Files sidebar
    /// toggles, in Accessibility order.
    static func filesPanels(in window: AXUIElement, pid: Int32) throws
        -> [(panel: AXUIElement, toggle: AXUIElement)] {
        var pending = [window]
        var visited = 0
        var panels: [(panel: AXUIElement, toggle: AXUIElement)] = []
        while let element = pending.popLast() {
            visited += 1
            guard visited < 4096 else { throw ProbeError("the Files panel Accessibility tree was too large") }
            guard owns(element, pid: pid) else { continue }
            if attribute(element, kAXRoleAttribute) as? String == kAXGroupRole, hasLabel(element, "Canvas Files") {
                if let toggle = try unique(in: element, pid: pid, role: kAXButtonRole, label: "Files sidebar") {
                    panels.append((element, toggle))
                }
                continue
            }
            pending.append(contentsOf: (attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []).reversed())
        }
        return panels
    }

    /// Whether a Files panel shows its file tree.
    static func showsFilesTree(_ panel: AXUIElement, pid: Int32) throws -> Bool {
        try unique(in: panel, pid: pid, role: kAXGroupRole, label: "Drop files into current folder") != nil
    }

    /// Whether a Files panel shows an opened file.
    static func showsFile(_ panel: AXUIElement, pid: Int32) throws -> Bool {
        try unique(in: panel, pid: pid, role: kAXTextAreaRole, label: "File contents") != nil
    }

    /// Brings a Files tree on screen, where the removed whole-window Files
    /// came back: a panel that shows its tree already, else the first Files
    /// panel's Files sidebar toggle (a panel that does not hold the Files
    /// view takes it first), else a new panel from Add Files Panel.
    static func showFilesTree(app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant,
                              activate: Bool = false) async throws {
        let toolbar = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, activate: activate)
        if try filesPanels(in: toolbar.window, pid: pid).isEmpty {
            try await addFilesPanel(app: app, pid: pid, until: deadline)
        }
        let clock = ContinuousClock()
        for _ in 0..<4 {
            let settled = min(deadline, clock.now.advanced(by: .seconds(2)))
            var toggle: AXUIElement?
            while clock.now < settled {
                guard let window = focusedWindow(app, pid: pid) else {
                    try await Task.sleep(for: .milliseconds(50))
                    continue
                }
                let panels = try filesPanels(in: window, pid: pid)
                if try panels.contains(where: { try showsFilesTree($0.panel, pid: pid) }) { return }
                toggle = panels.first?.toggle
                try await Task.sleep(for: .milliseconds(50))
            }
            guard let toggle else { break }
            try press(toggle, until: deadline, name: "Files sidebar")
        }
        throw ProbeError("no Canvas Files panel showed its file tree")
    }

    /// Presses the Files sidebar toggle of the first Files panel that shows
    /// neither its tree nor a file, which makes it take the Files view; a
    /// canvas where every Files panel shows its content is left alone.
    static func mountIdleFilesPanel(app: AXUIElement, pid: Int32,
                                    until deadline: ContinuousClock.Instant) async throws {
        let toolbar = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline)
        let idle = try filesPanels(in: toolbar.window, pid: pid).first {
            try !showsFilesTree($0.panel, pid: pid) && !showsFile($0.panel, pid: pid)
        }
        if let panel = idle {
            try press(panel.toggle, until: deadline, name: "Files sidebar")
        }
    }

    /// SavePathDialog.test.tsx:93, :124, :133, :158 and :182.
    static func verifySavePathDialog(pid: Int32, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(39))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let source = workspace.appendingPathComponent("notes.md")
        let existing = workspace.appendingPathComponent("readme.md")
        let cancelled = workspace.appendingPathComponent("cancelled.md")
        let sourceBytes = Data("CATESAVECHOOSERSOURCE\n".utf8)
        let existingBytes = Data("CATESAVECHOOSEREXISTING\n".utf8)
        try sourceBytes.write(to: source, options: .withoutOverwriting)
        try existingBytes.write(to: existing, options: .withoutOverwriting)
        try FileManager.default.createDirectory(at: workspace.appendingPathComponent("src"),
                                                withIntermediateDirectories: false)

        try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("notes.md", app: app, pid: pid, until: deadline)

        func filename(_ value: String) async throws -> (window: AXUIElement, element: AXUIElement) {
            try await desktopControl("File name", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: value)
        }

        func submit(_ value: String) async throws {
            let field = try await filename(value)
            let result = AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString,
                                                       kCFBooleanTrue)
            guard result == .success else {
                throw ProbeError("the Save As filename field could not receive focus")
            }
            try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        }

        func awaitDismissal() async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                            failure: "Save As left chooser controls visible") {
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "File name") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Up one folder") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Replace") == nil
                else { return nil }
                return true
            }
        }

        try await pressDesktopControl("Save As", app: app, pid: pid, until: deadline)
        let defaultName = try await filename("notes.md")
        let folder = try await desktopControl("src", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline)
        let file = try await desktopControl("readme.md", role: kAXButtonRole, app: app, pid: pid,
                                            until: deadline)
        guard let folderBounds = screenBounds(folder.element), let fileBounds = screenBounds(file.element),
              folderBounds.midY < fileBounds.midY else {
            throw ProbeError("Save As must list the root folder before the root file")
        }
        guard let up = try unique(in: defaultName.window, pid: pid, role: kAXButtonRole, label: "Up one folder"),
              attribute(up, kAXEnabledAttribute) as? Bool == false else {
            throw ProbeError("Save As must disable Up at the workspace root")
        }
        try await pressDesktopControl(workspace.lastPathComponent, app: app, pid: pid, until: deadline)
        _ = try await desktopControl("readme.md", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await replaceDesktopText("File name", role: kAXTextFieldRole, from: "notes.md", to: "cancelled.md",
                                     app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Cancel", app: app, pid: pid, until: deadline)
        try await awaitDismissal()
        guard !FileManager.default.fileExists(atPath: cancelled.path) else {
            throw ProbeError("cancelling Save As created the cancelled destination")
        }

        try await pressDesktopControl("Save As", app: app, pid: pid, until: deadline)
        _ = try await filename("notes.md")
        try await pressDesktopControl("readme.md", app: app, pid: pid, until: deadline)
        try await submit("readme.md")
        _ = try await desktopControl("Replace", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Cancel", app: app, pid: pid, until: deadline)
        _ = try await filename("readme.md")
        guard try Data(contentsOf: existing) == existingBytes else {
            throw ProbeError("cancelling replacement changed the existing file")
        }
        try await submit("readme.md")
        try await pressDesktopControl("Replace", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "Save As did not replace readme.md") {
            (try? Data(contentsOf: existing)) == sourceBytes ? true : nil
        }
        try await awaitDismissal()
        _ = try await desktopControl(existing.lastPathComponent, role: kAXRadioButtonRole, app: app,
                                     pid: pid, until: deadline)
        guard try Data(contentsOf: source) == sourceBytes else {
            throw ProbeError("replacing the Save As destination changed the source file")
        }
        trace("Save As prefilled the name, kept the root listing, cancelled cleanly and replaced after review")
    }

    /// Legacy Files multi-selection and in-tree drag: Command-click picks
    /// rows, "Delete 3 Items" removes them after one confirmation, and a row
    /// dragged onto a folder row moves into it. `folder` is the live tree folder.
    static func verifyFilesSelection(app: AXUIElement, pid: Int32, report: URL, folder: URL,
                                     until deadline: ContinuousClock.Instant) async throws {
        let files = FileManager.default
        let picked = ["multi-a.txt", "multi-b.txt", "multi-c.txt"]
        let moved = "move-me.txt"
        let target = "drop-target"
        for name in picked + [moved] {
            try Data("CATEMULTI\n".utf8).write(to: folder.appendingPathComponent(name), options: .withoutOverwriting)
        }
        try files.createDirectory(at: folder.appendingPathComponent(target), withIntermediateDirectories: false)
        for name in picked + [moved, target] {
            _ = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                         activate: true)
        }
        do {
            // Rows follow the runtime's listing order. Command-click the topmost
            // picked row, Shift-click the lowest to add the visible range, then
            // Command-click any other row inside that range off again.
            var rows: [(name: String, y: CGFloat)] = []
            for name in try files.contentsOfDirectory(atPath: folder.path) {
                let row = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline, activate: true)
                guard let bounds = screenBounds(row.element) else {
                    throw ProbeError("the \(name) row exposed no bounds")
                }
                rows.append((name, bounds.midY))
            }
            rows.sort { $0.y < $1.y }
            guard let first = rows.firstIndex(where: { picked.contains($0.name) }),
                  let last = rows.lastIndex(where: { picked.contains($0.name) }) else {
                throw ProbeError("the picked rows were not listed")
            }
            try await clickFilesRow(rows[first].name, flags: .maskCommand, app: app, pid: pid, until: deadline)
            try await clickFilesRow(rows[last].name, flags: .maskShift, app: app, pid: pid, until: deadline)
            for row in rows[first...last] where !picked.contains(row.name) {
                try await clickFilesRow(row.name, flags: .maskCommand, app: app, pid: pid, until: deadline)
            }
            // Legacy "Copy 3 Items" captures the selected files for another workspace.
            try await chooseFromContextMenu("Copy 3 Items", target: "multi-b.txt", app: app, pid: pid,
                                            until: deadline)
            _ = try await desktopControl("3 files copied. Open another workspace to paste them.",
                                         role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
            trace("Copy 3 Items copied the selected files")
            try await chooseFromContextMenu("Delete 3 Items", target: "multi-b.txt", app: app, pid: pid,
                                            until: deadline)
            _ = try await desktopControl("Delete 3 items? This cannot be undone.", role: kAXStaticTextRole,
                                         app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Confirm Delete 3 Items", app: app, pid: pid, until: deadline,
                                          activate: true)
            let _: Bool = try await waitFor(until: deadline, failure: "Delete 3 Items left a selected file") {
                picked.allSatisfy { !files.fileExists(atPath: folder.appendingPathComponent($0).path) } ? true : nil
            }
            guard files.fileExists(atPath: folder.appendingPathComponent(moved).path) else {
                throw ProbeError("Delete 3 Items removed a row outside the selection")
            }
            trace("Command-click then Shift-click selected three rows and Delete 3 Items removed exactly them")

            try await dragFilesRow(moved, onto: target, app: app, pid: pid, until: deadline)
            let destination = folder.appendingPathComponent(target).appendingPathComponent(moved)
            let _: Bool = try await waitFor(until: deadline, failure: "dragging a row onto a folder did not move it") {
                files.fileExists(atPath: destination.path)
                    && !files.fileExists(atPath: folder.appendingPathComponent(moved).path) ? true : nil
            }
            guard try Data(contentsOf: destination) == Data("CATEMULTI\n".utf8) else {
                throw ProbeError("the dragged file changed its contents")
            }
            trace("dragging a row onto a folder row moved the file into that folder")

            // Delete on a symlink row unlinks the link itself; its target stays.
            let link = "link-out"
            let linkTarget = report.appendingPathComponent("files-symlink-target.txt")
            try Data("CATELINKTARGET\n".utf8).write(to: linkTarget, options: .withoutOverwriting)
            try files.createSymbolicLink(at: folder.appendingPathComponent(link), withDestinationURL: linkTarget)
            _ = try await desktopControl(link, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                         activate: true)
            try await chooseFromContextMenu("Delete", target: link, app: app, pid: pid, until: deadline)
            _ = try await desktopControl("Delete \"\(link)\"? This cannot be undone.", role: kAXStaticTextRole,
                                         app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Confirm Delete \(link)", app: app, pid: pid, until: deadline,
                                          activate: true)
            let _: Bool = try await waitFor(until: deadline, failure: "Delete did not unlink the symlink row") {
                (try? files.destinationOfSymbolicLink(atPath: folder.appendingPathComponent(link).path)) == nil
                    ? true : nil
            }
            guard try Data(contentsOf: linkTarget) == Data("CATELINKTARGET\n".utf8) else {
                throw ProbeError("deleting the symlink changed its target")
            }
            trace("Delete on a symlink row unlinked the link and kept its target")
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("files-selection-failure.png"),
                emitSummary: false, until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw error
        }
    }

    /// Legacy terminal drop: a Files row dragged onto a writable terminal
    /// pastes its shell-escaped absolute path. Runs on the canvas, where
    /// "Open on Canvas" left a Files panel and "Open in Integrated Terminal"
    /// a terminal whose fixture shell writes what it receives to
    /// `files-terminal-drop` beside the workspace.
    static func verifyFilesRowTerminalDrop(app: AXUIElement, pid: Int32, report: URL, workspace: URL,
                                           until deadline: ContinuousClock.Instant) async throws {
        let root = workspace.deletingLastPathComponent()
        let received = root.appendingPathComponent("files-terminal-drop")
        // Not the opened fixture-note.txt: its panel now takes that title too.
        let row = "fixture-copy.txt"
        let searchDrop = ProcessInfo.processInfo.environment["CATE_NATIVE_FILES_SEARCH_TERMINAL_DROP"] == "1"
        do {
            let _: Bool = try await waitFor(until: deadline, failure: "the fixture terminal shell did not start") {
                FileManager.default.fileExists(atPath: root.appendingPathComponent("files-terminal-ready").path)
                    ? true : nil
            }
            try await pressDesktopControl("Files sidebar", app: app, pid: pid, until: deadline, activate: true)
            // The Files panel opens at its legacy default size and the canvas
            // frames it; zoom out so the bottom of the terminal above shows.
            try await stepCanvasZoom(-4, app: app, pid: pid, fromCurrentZoom: true, until: deadline)
            let source: String
            let expected: String
            if searchDrop {
                let name = "fixture search drop.txt"
                let query = "catefindterminaldrop"
                let folder = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
                try Data("first\nsecond\n\(query)\n".utf8).write(
                    to: folder.appendingPathComponent(name),
                    options: .withoutOverwriting)
                try await pressShortcut(try layoutKeyCode(for: "f"), flags: [.maskCommand, .maskShift],
                                                app: app, pid: pid, until: deadline)
                let field = try await desktopControl("Search", role: kAXTextFieldRole,
                                                     app: app, pid: pid, until: deadline)
                let current = attribute(field.element, kAXValueAttribute) as? String ?? ""
                try await replaceDesktopText("Search", role: kAXTextFieldRole, from: current, to: query,
                                             app: app, pid: pid, until: deadline)
                source = "fixture-folder/\(name), line 3"
                expected = "'\(folder.path)/\(name):3'"
            } else {
                if (try? await desktopControl(row, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                              maximumWait: .seconds(3))) == nil {
                    try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline,
                                                  activate: true)
                }
                source = row
                expected = "'\(workspace.path)/fixture-folder/\(row)'"
            }
            _ = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            try await dragFilesRow(source, onto: "Focus terminal", nearBottom: true, app: app, pid: pid,
                                   until: deadline)
            let pasteDeadline = searchDrop ? min(deadline, ContinuousClock().now.advanced(by: .seconds(5))) : deadline
            let pasted: String = try await waitFor(until: pasteDeadline,
                                                   failure: "dropping a Files row on the terminal pasted nothing") {
                try? String(contentsOf: received, encoding: .utf8)
            }
            guard pasted == expected else {
                throw ProbeError("the terminal received \(pasted.debugDescription), not \(expected.debugDescription)")
            }
            trace("a Files row dropped on the terminal pasted its shell-escaped path")
            if searchDrop {
                try JSONEncoder().encode(["searchResultLinePasted": true]).write(
                    to: report.appendingPathComponent("files-terminal-search-drop.json"))
            }
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("files-terminal-drop-failure.png"),
                emitSummary: false, until: min(deadline, ContinuousClock().now.advanced(by: .seconds(3))),
                desktop: true, expectedLabels: [])
            throw error
        }
    }

    /// A left click with `flags` on a labelled button, through the HID tap
    /// (GPUI reads modifiers from the click itself; a popover trigger opens
    /// on a real mouse press, not on AXPress).
    static func clickFilesRow(_ name: String, flags: CGEventFlags, app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant) async throws {
        let row = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                           activate: true)
        let point = try filesRowCenter(row, pid: pid)
        try postFilesPointer(.mouseMoved, at: point, flags: [])
        try await ContinuousClock().sleep(for: .milliseconds(60))
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  screenBounds(row.element).map({ $0.contains(point) }) == true else {
                throw ProbeError("the \(name) row moved or lost the foreground before the click")
            }
            try postFilesPointer(type, at: point, flags: flags)
            try await ContinuousClock().sleep(for: .milliseconds(40))
        }
        trace("posted a modified click on \(name)")
    }

    /// `nearBottom` drops low on the destination, for a canvas node whose top
    /// lies outside the view.
    static func dragFilesRow(_ name: String, onto folder: String, nearBottom: Bool = false,
                             app: AXUIElement, pid: Int32,
                             until deadline: ContinuousClock.Instant) async throws {
        let source = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                              activate: true)
        let destination = try await desktopControl(folder, role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline)
        let from = try filesRowCenter(source, pid: pid)
        var to = try filesRowCenter(destination, pid: pid)
        if nearBottom, let bounds = screenBounds(destination.element) {
            to.y = bounds.maxY - min(bounds.height / 2, 40)
        }
        try postFilesPointer(.mouseMoved, at: from, flags: [])
        try await ContinuousClock().sleep(for: .milliseconds(60))
        try postFilesPointer(.leftMouseDown, at: from, flags: [])
        var held = true
        defer { if held { try? postFilesPointer(.leftMouseUp, at: from, flags: []) } }
        for step in 1...16 {
            let fraction = CGFloat(step) / 16
            let point = CGPoint(x: from.x + (to.x - from.x) * fraction, y: from.y + (to.y - from.y) * fraction)
            try postFilesPointer(.leftMouseDragged, at: point, flags: [])
            try await ContinuousClock().sleep(for: .milliseconds(24))
        }
        guard screenBounds(destination.element).map({ $0.contains(to) }) == true else {
            throw ProbeError("the \(folder) row moved during the drag")
        }
        try postFilesPointer(.leftMouseUp, at: to, flags: [])
        held = false
        trace("dragged \(name) onto \(folder)")
    }

    private static func filesRowCenter(_ row: (window: AXUIElement, element: AXUIElement),
                                       pid: Int32) throws -> CGPoint {
        guard ownedWindowIDs(pid: pid).count == 1, let area = screenBounds(row.element),
              let window = screenBounds(row.window) else {
            throw ProbeError("the Files row exposed no stable screen geometry")
        }
        let point = CGPoint(x: area.minX + min(area.width / 2, 80), y: area.midY)
        guard window.contains(point) else {
            throw ProbeError("the Files row is outside the owned window")
        }
        return point
    }

    private static func postFilesPointer(_ type: CGEventType, at location: CGPoint, flags: CGEventFlags) throws {
        try DisplayState().requireInputSession()
        guard let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                  mouseCursorPosition: location, mouseButton: .left) else {
            throw ProbeError("could not create a Files pointer event")
        }
        event.flags = flags
        event.setIntegerValueField(.mouseEventClickState, value: 1)
        event.post(tap: .cghidEventTap)
    }
}
