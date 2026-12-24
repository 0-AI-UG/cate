import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    private static func verifyRepositoryDiffRows(app: AXUIElement, pid: Int32, workspace: URL, mode: String,
                                                 until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let path = "diff-rows-probe.txt"
        let rows = (0..<5000).map { String(format: "D%04d\n", $0) }.joined()
        try Data(rows.utf8).write(to: workspace.appendingPathComponent(path), options: .withoutOverwriting)
        try await pressDesktopControl("Repository", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("Working Tree", app: app, pid: pid, until: deadline)
        let file = try await desktopControl(path, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try press(file.element, until: deadline, name: path)
        let window = file.window

        func mountedRows() throws -> [Int: AXUIElement] {
            var pending = [window]
            var visited = 0
            var lines: [Int: AXUIElement] = [:]
            while let element = pending.popLast() {
                guard owns(element, pid: pid) else { continue }
                visited += 1
                guard visited < 1000 else {
                    throw ProbeError("the long diff exceeded its bounded native accessibility tree")
                }
                for key in [kAXTitleAttribute, kAXValueAttribute, kAXDescriptionAttribute] {
                    guard let text = attribute(element, key) as? String, text.count == 5,
                          text.first == "D", let line = Int(text.dropFirst()) else { continue }
                    lines[line] = element
                    break
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return lines
        }

        let first = try await waitFor(until: deadline, failure: "the 5,000-line Git diff showed no initial rows") {
            let lines = try mountedRows()
            return lines[0] != nil ? lines : nil
        }
        guard first.count < 150, first[4999] == nil, let row = first[0],
              let cursor = CGEvent(source: nil)?.location else {
            throw ProbeError("the initial long diff did not expose a bounded head viewport")
        }
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var clicked: CGPoint?
        defer {
            if let clicked, CGEvent(source: nil).map({
                hypot($0.location.x - clicked.x, $0.location.y - clicked.y) < 3
            }) == true {
                _ = CGWarpMouseCursorPosition(cursor)
            }
        }
        func clickRow(_ row: AXUIElement) async throws {
            guard let bounds = screenBounds(row), let windowBounds = screenBounds(window) else {
                throw ProbeError("the native diff row has no screen bounds")
            }
            let point = CGPoint(x: bounds.minX + min(bounds.width / 2, 8), y: bounds.midY)
            var hit: AXUIElement?
            try DisplayState().requireInputSession()
            guard windowBounds.contains(point), CGPreflightPostEventAccess(),
                  NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true else {
                throw ProbeError("the native diff row did not own the physical click target")
            }
            for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                          mouseCursorPosition: point, mouseButton: .left) else {
                    throw ProbeError("the owned diff lost physical input focus")
                }
                event.post(tap: .cghidEventTap)
                try await Task.sleep(for: .milliseconds(45))
            }
            clicked = point
        }
        func copyExactSelection() async throws {
            let pasteboard = NSPasteboard.general
            let previous = try ProbeClipboardSnapshot(pasteboard)
            try await pressShortcut(try layoutKeyCode(for: "c"), app: app, pid: pid, until: deadline)
            let (change, copied): (Int, String) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "Command-C did not copy from the owned repository diff"
            ) {
                let change = pasteboard.changeCount
                guard previous.changeCount != change, let text = pasteboard.string(forType: .string),
                      pasteboard.changeCount == change else { return nil }
                return (change, text)
            }
            let fixtureLines = copied.split(separator: "\n")
            if !fixtureLines.isEmpty && fixtureLines.allSatisfy({ line in
                line.count == 5 && line.first == "D" && Int(line.dropFirst()) != nil
            }) {
                try previous.restore(pasteboard, after: change)
            }
            guard copied == rows else {
                throw ProbeError("the mounted diff copied different bytes from the selected 5,000 source lines")
            }
        }

        try await clickRow(row)
        trace("physical click on the long diff head, which exposed \(first.count) source rows")
        let diffFocus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
        var middle: Int?
        if mode == "selection" {
            try await pressShortcut(try layoutKeyCode(for: "a"), app: app, pid: pid, until: deadline)
            try await copyExactSelection()
            for _ in 0..<3 {
                try await pressShortcut(121, flags: [], app: app, pid: pid, until: deadline) // Page Down
                try await Task.sleep(for: .milliseconds(140))
            }
            middle = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "the selected diff never painted an intermediate source row"
            ) {
                try mountedRows().keys.filter { $0 >= 40 && $0 < 400 }.min()
            }
        }
        try await pressShortcut(119, flags: [], app: app, pid: pid, until: deadline) // End
        let end = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(7))), failure: "End did not expose the distant diff tail"
        ) {
            let lines = try mountedRows()
            return lines[4999] != nil ? lines : nil
        }
        if mode == "focus" {
            guard let diffFocus, let current = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                  CFEqual(diffFocus, current) else {
                throw ProbeError("End did not leave keyboard focus inside the owned repository diff")
            }
            guard end[0] != nil else {
                throw ProbeError("the virtual diff retired its protected head while keyboard focus stayed inside it")
            }
            try await pressShortcut(48, flags: [], app: app, pid: pid, until: deadline) // Tab
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "leaving diff focus did not retire the protected head while the tail stayed presented"
            ) {
                guard let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                      !CFEqual(focused, diffFocus) else { return nil }
                let current = try mountedRows()
                return current[0] == nil && current[4999] != nil ? true : nil
            }
            try MacOSWindowProbe.printJSON(["protectedDiffRowRetiredOnBlur": true])
            return
        }
        if mode == "selection" {
            try await copyExactSelection()
            guard let middle, end[middle] != nil, let tail = end[4999] else {
                throw ProbeError("the selected intermediate row retired before the selection cleared")
            }
            try await clickRow(tail)
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "clearing the selection did not retire its intermediate row"
            ) {
                let current = try mountedRows()
                return current[middle] == nil && current[4999] != nil ? true : nil
            }
            try MacOSWindowProbe.printJSON(["selectedDiffRowRetiredOnClear": true])
            return
        }
        guard end.count < 150, end[0] == nil else {
            throw ProbeError("the long diff kept its remote head rows mounted at the tail")
        }
        try await pressShortcut(115, flags: [], app: app, pid: pid, until: deadline) // Home
        let head = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(7))), failure: "Home did not restore the initial diff rows"
        ) {
            let lines = try mountedRows()
            return lines[0] != nil ? lines : nil
        }
        guard head.count < 150, head[4999] == nil else {
            throw ProbeError("the long diff kept its remote tail rows mounted at the head")
        }
        try MacOSWindowProbe.printJSON(["sourceRows": 5000, "initialAXRows": first.count,
                                       "tailAXRows": end.count, "restoredAXRows": head.count])
    }

    static func verifyReview(pid: Int32, workspace: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(55))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        guard let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_REPOSITORY_DIFF_ROWS"],
              ["1", "focus", "selection"].contains(mode) else {
            throw ProbeError("CATE_NATIVE_REPOSITORY_DIFF_ROWS must be 1, focus or selection")
        }
        try await verifyRepositoryDiffRows(app: app, pid: pid, workspace: workspace, mode: mode, until: deadline)
    }
}
