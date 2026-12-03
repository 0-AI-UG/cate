import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyDirectoryPagination(pid: Int32, report: URL, workspace: URL) async throws {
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
}
