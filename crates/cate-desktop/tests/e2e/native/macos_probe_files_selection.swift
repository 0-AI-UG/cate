import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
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
        do {
            let _: Bool = try await waitFor(until: deadline, failure: "the fixture terminal shell did not start") {
                FileManager.default.fileExists(atPath: root.appendingPathComponent("files-terminal-ready").path)
                    ? true : nil
            }
            try await pressDesktopControl("Browse Files", app: app, pid: pid, until: deadline, activate: true)
            // The Files panel opens at its legacy default size and the canvas
            // frames it; zoom out so the bottom of the terminal above shows.
            for _ in 0..<2 {
                try await pressDesktopControl("Zoom Out", app: app, pid: pid, until: deadline)
            }
            if (try? await desktopControl(row, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                          maximumWait: .seconds(3))) == nil {
                try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline,
                                              activate: true)
            }
            _ = try await desktopControl("Focus terminal", role: kAXButtonRole, app: app, pid: pid,
                                         until: deadline, activate: true)
            try await dragFilesRow(row, onto: "Focus terminal", nearBottom: true, app: app, pid: pid,
                                   until: deadline)
            let expected = "'\(workspace.path)/fixture-folder/\(row)'"
            let pasted: String = try await waitFor(until: deadline,
                                                   failure: "dropping a Files row on the terminal pasted nothing") {
                try? String(contentsOf: received, encoding: .utf8)
            }
            guard pasted == expected else {
                throw ProbeError("the terminal received \(pasted.debugDescription), not \(expected.debugDescription)")
            }
            trace("a Files row dropped on the terminal pasted its shell-escaped path")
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
