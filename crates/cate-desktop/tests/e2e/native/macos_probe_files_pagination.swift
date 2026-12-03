import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyDirectoryPagination(pid: Int32, report: URL, workspace: URL) async throws {
        if ProcessInfo.processInfo.environment["CATE_NATIVE_VIRTUAL_FILES_ROWS"] == "1" {
            try await verifyVirtualFilesRows(pid: pid, workspace: workspace)
            return
        }
        let folder = workspace.appendingPathComponent("fixture-pages", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        // One more than the protocol's 128-entry page limit. The native
        // directory iterator doesn't guarantee which name appears last.
        let entries = (0..<129).map {
            folder.appendingPathComponent("fixture-paging-\($0).txt")
        }
        for entry in entries {
            try Data().write(to: entry, options: .withoutOverwriting)
        }

        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(20))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        func nextPageControl() throws -> (AXUIElement, AXUIElement)? {
            // A full page exposes each file button and its nested accessibility nodes.
            guard let window = focusedWindow(app, pid: pid),
                  attribute(window, kAXTitleAttribute) as? String == "Cate",
                  ownedWindowIDs(pid: pid).count == 1,
                  let element = try unique(in: window, pid: pid, role: kAXButtonRole,
                                           label: "Next Page", nodeBudget: 1024),
                  attribute(element, kAXEnabledAttribute) as? Bool == true else { return nil }
            return (window, element)
        }

        func advance() async throws {
            var nextActivation = clock.now
            let next = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                         failure: "the paginated fixture did not expose Next Page") {
                if clock.now >= nextActivation, focusedWindow(app, pid: pid) == nil,
                   let process = NSRunningApplication(processIdentifier: pid) {
                    try DisplayState().requireInputSession()
                    _ = process.activate()
                    nextActivation = clock.now.advanced(by: .milliseconds(500))
                }
                return try nextPageControl()
            }
            try DisplayState().requireInputSession()
            guard let current = try nextPageControl(), CFEqual(current.0, next.0),
                  CFEqual(current.1, next.1) else {
                throw ProbeError("the owned page control changed before input")
            }
            try press(current.1, until: deadline, name: "Next Page")
        }

        func capturePage(_ page: Int, filename: String) async throws {
            let label = "Page \(page)"
            func observation() throws -> (id: UInt32, window: AXUIElement, label: AXUIElement)? {
                let ids = ownedWindowIDs(pid: pid)
                let windows = elements(app, kAXWindowsAttribute)
                guard ids.count == 1, let id = ids.first,
                      windows.count == 1, let window = windows.first, owns(window, pid: pid),
                      attribute(window, kAXRoleAttribute) as? String == kAXWindowRole,
                      attribute(window, kAXTitleAttribute) as? String == "Cate",
                      let element = try unique(in: window, pid: pid, role: kAXStaticTextRole,
                                               label: label, nodeBudget: 1024) else { return nil }
                return (id, window, element)
            }
            let shown = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                          failure: "the owned Cate window did not expose \(label)") {
                try observation()
            }
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(filename),
                until: min(deadline, clock.now.advanced(by: .seconds(5))), desktop: true,
                expectedLabels: [], windowID: shown.id
            )
            guard let current = try observation(), current.id == shown.id,
                  CFEqual(current.window, shown.window), CFEqual(current.label, shown.label) else {
                throw ProbeError("the owned pagination label changed during capture")
            }
            trace("verified exact Accessibility label \(label) with \(filename)")
        }

        do {
            try await pressDesktopControl("Show Files", app: app, pid: pid, until: deadline, activate: true)
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("files-control-unavailable.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: []
            )
            throw error
        }
        _ = try await desktopControl("New File", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline)
        try await pressDesktopControl("fixture-pages", app: app, pid: pid, until: deadline)
        do {
            try await advance()
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("directory-page-next-unavailable.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: []
            )
            throw error
        }
        do {
            try await capturePage(2, filename: "directory-page-two.png")
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("directory-page-two-unavailable.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: []
            )
            throw error
        }

        let fresh = "CATEPAGINGFRESH"
        try Data("Created while a later page was visible\n".utf8)
            .write(to: folder.appendingPathComponent(fresh), options: .withoutOverwriting)
        do {
            try await capturePage(1, filename: "directory-page-restarted.png")
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("directory-page-restart-unavailable.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: []
            )
            throw error
        }
        do {
            try await advance()
            try await capturePage(2, filename: "directory-page-two-refreshed.png")
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("directory-page-two-refreshed-unavailable.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: []
            )
            throw error
        }
        trace("external creation returned the later directory page to a fresh first page")

        // Leave only the external entry so its visibility is independent of
        // native directory order and scroll clipping.
        for entry in entries {
            try FileManager.default.removeItem(at: entry)
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("directory-page-fresh-entry.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(5))), desktop: true,
            expectedLabels: [fresh], matchWords: true, absentLabels: ["Next"]
        )
        trace("the directory showed the external entry after the old pages disappeared")
        // Capturing the owned window can succeed while Cate is inactive.
        try await pressDesktopControl(
            "Show Canvas", app: app, pid: pid,
            until: clock.now.advanced(by: .seconds(6)), activate: true
        )
    }

    private static func verifyVirtualFilesRows(pid: Int32, workspace: URL) async throws {
        let files = FileManager.default
        let folder = workspace.appendingPathComponent("fixture-virtual-files", isDirectory: true)
        try files.createDirectory(at: folder, withIntermediateDirectories: false)
        let names = Set((0..<100).map { String(format: "virtual-row-%03d.txt", $0) })
        for name in names {
            try Data().write(to: folder.appendingPathComponent(name), options: .withoutOverwriting)
        }

        let deadline = ContinuousClock().now.advanced(by: .seconds(20))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await pressDesktopControl("Show Files", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(folder.lastPathComponent, app: app, pid: pid, until: deadline)
        let listing = try await desktopControl("Drop files into current folder", role: kAXGroupRole,
                                               app: app, pid: pid, until: deadline)
        guard let region = screenBounds(listing.element), !region.isEmpty else {
            throw ProbeError("the mounted Files tree has no scroll region")
        }
        func currentRows() throws -> (mounted: Set<String>, visible: Set<String>) {
            var pending = [listing.element]
            var visited: [AXUIElement] = []
            var mounted = Set<String>()
            var visible = Set<String>()
            while let element = pending.popLast() {
                guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
                guard visited.count < 1536 else { throw ProbeError("the Files row tree exceeded its probe budget") }
                visited.append(element)
                if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                   let name = [kAXTitleAttribute, kAXDescriptionAttribute].compactMap({
                       attribute(element, $0) as? String
                   }).first(where: { names.contains($0) }) {
                    mounted.insert(name)
                    if let bounds = screenBounds(element), region.contains(CGPoint(x: bounds.midX, y: bounds.midY)) {
                        visible.insert(name)
                    }
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return (mounted, visible)
        }
        let before = try await waitFor(until: deadline, failure: "the Files viewport had no initial fixture rows") {
            let rows = try currentRows()
            return rows.visible.count >= 2 ? rows : nil
        }
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        let point = CGPoint(x: region.midX, y: region.midY)
        try DisplayState().requireInputSession()
        var target: AXUIElement?
        guard CGPreflightPostEventAccess(),
              NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              focusedWindow(app, pid: pid).map({ CFEqual($0, listing.window) }) == true,
              ownedWindowIDs(pid: pid).count == 1,
              AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &target) == .success,
              target.map({ owns($0, pid: pid) }) == true,
              let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: -Int32(region.height * 2), wheel2: 0, wheel3: 0) else {
            throw ProbeError("could not post a wheel event to the owned Files tree")
        }
        wheel.location = point
        wheel.post(tap: .cghidEventTap)
        let after = try await waitFor(until: deadline, failure: "scrolling did not reveal a different range of Files rows") {
            let rows = try currentRows()
            return rows.visible.count >= 2 && before.visible.isDisjoint(with: rows.visible) ? rows : nil
        }
        trace("native scroll replaced \(before.visible.count) visible Files rows with \(after.visible.count)")
        guard before.mounted.count <= before.visible.count + 15,
              after.mounted.count <= after.visible.count + 15,
              before.visible.isDisjoint(with: after.mounted) else {
            throw ProbeError("the Files tree kept \(after.mounted.count) rows mounted after scrolling to \(after.visible.count) visible rows")
        }
    }
}
