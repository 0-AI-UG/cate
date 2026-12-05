import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyDirectoryPagination(pid: Int32, report: URL, workspace: URL) async throws {
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FILES_GIT_DECORATIONS"] == "1" {
            try await verifyFilesGitDecorations(pid: pid, workspace: workspace)
            return
        }
        if let probe = ProcessInfo.processInfo.environment["CATE_NATIVE_VIRTUAL_FILES_ROWS"],
           probe == "1" || probe == "keyboard-rename" {
            try await verifyVirtualFilesRows(pid: pid, workspace: workspace, keyboardAndRename: probe == "keyboard-rename")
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
                  (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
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
            func observation() throws -> (id: UInt32, window: AXUIElement, rows: Set<String>)? {
                let ids = ownedWindowIDs(pid: pid)
                let windows = elements(app, kAXWindowsAttribute)
                guard ids.count == 1, let id = ids.first,
                      windows.count == 1, let window = windows.first, owns(window, pid: pid),
                      attribute(window, kAXRoleAttribute) as? String == kAXWindowRole,
                      (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
                      let listing = try unique(in: window, pid: pid, role: kAXGroupRole,
                                               label: "Drop files into current folder", nodeBudget: 1024) else { return nil }
                let next = try unique(in: window, pid: pid, role: kAXButtonRole,
                                      label: "Next Page", nodeBudget: 1024)
                guard (next != nil) == (page == 1) else { return nil }
                var pending = [listing]
                var visited: [AXUIElement] = []
                var rows = Set<String>()
                while let element = pending.popLast() {
                    guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
                    guard visited.count < 1024 else { throw ProbeError("the paginated tree exceeded its probe budget") }
                    visited.append(element)
                    if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole {
                        for key in [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute] {
                            if let text = attribute(element, key) as? String, text.hasPrefix("fixture-paging-") {
                                rows.insert(text)
                            }
                        }
                    }
                    pending.append(contentsOf: elements(element, kAXChildrenAttribute))
                }
                // The first page has many rows. After an optional insertion, at most two remain on the last page.
                guard page == 1 ? rows.count > 2 : (1...2).contains(rows.count) else { return nil }
                return (id, window, rows)
            }
            let shown = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                          failure: "the owned Cate window did not show the expected rows from page \(page)") {
                try observation()
            }
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(filename),
                until: min(deadline, clock.now.advanced(by: .seconds(5))), desktop: true,
                expectedLabels: [], windowID: shown.id
            )
            guard let current = try observation(), current.id == shown.id,
                  CFEqual(current.window, shown.window), current.rows == shown.rows else {
                throw ProbeError("the owned pagination rows changed during capture")
            }
            trace("verified \(shown.rows.count) mounted fixture rows on page \(page) with \(filename)")
        }

        do {
            try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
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
            "Reveal Fixture Canvas", app: app, pid: pid,
            until: clock.now.advanced(by: .seconds(6)), activate: true
        )
    }

    private static func verifyFilesGitDecorations(pid: Int32, workspace: URL) async throws {
        let files = FileManager.default
        let folder = workspace.appendingPathComponent("git-status-fixture", isDirectory: true)
        try files.createDirectory(at: folder, withIntermediateDirectories: false)
        func write(_ name: String, _ contents: String) throws {
            try Data(contents.utf8).write(to: folder.appendingPathComponent(name))
        }
        func path(_ name: String) -> String { "\(folder.lastPathComponent)/\(name)" }
        func git(_ args: [String]) throws -> String {
            let process = Process()
            let pipe = Pipe()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
            process.currentDirectoryURL = workspace
            process.environment = ["PATH": "/usr/bin:/bin", "GIT_CONFIG_NOSYSTEM": "1",
                                   "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_TERMINAL_PROMPT": "0"]
            process.arguments = ["-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
                                 "-c", "user.name=Cate Fixture", "-c", "user.email=fixture@example.invalid"] + args
            process.standardOutput = pipe
            process.standardError = pipe
            try process.run()
            let bytes = pipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            let out = String(decoding: bytes, as: UTF8.self)
            guard process.terminationStatus == 0 else { throw ProbeError("fixture Git \(args): \(out)") }
            return out
        }
        let modified = "status-modified.txt"
        let original = "status-original.txt"
        let renamed = "status-renamed.txt"
        let added = "status-added.txt"
        let untracked = "status-untracked.txt"
        let clean = "status-clean.txt"
        try write(modified, "base\n")
        try write(original, "original rename content\n")
        try write(clean, "clean\n")
        _ = try git(["init", "-b", "main"])
        let baseline = [path(modified), path(original), path(clean)]
        _ = try git(["add", "--"] + baseline)
        _ = try git(["commit", "-m", "baseline", "--"] + baseline)
        try write(modified, "working edit\n")
        try write(untracked, "untracked\n")
        try write(added, "staged addition\n")
        _ = try git(["add", "--", path(added)])
        _ = try git(["mv", "--", path(original), path(renamed)])
        let status = try git(["status", "--porcelain=v1", "--untracked-files=all", "--", folder.lastPathComponent])
        guard status.contains(" M \(path(modified))"), status.contains("A  \(path(added))"),
              status.contains("?? \(path(untracked))"), status.contains("R  \(path(original)) -> \(path(renamed))"),
              !status.contains(path(clean)) else { throw ProbeError("unexpected fixture Git status: \(status)") }

        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(20))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(folder.lastPathComponent, app: app, pid: pid, until: deadline)
        let badges = [(modified, "M", "Modified"), (added, "A", "Added"),
                      (untracked, "U", "Untracked"), (renamed, "R", "Renamed")]
        let controls = try await withCheckedRows()
        let cleanRow = try await desktopControl(clean, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        trace("Files mounted changed and clean rows with confirmed Git porcelain statuses")

        func withCheckedRows() async throws -> [AXUIElement] {
            var mounted: [AXUIElement] = []
            for (file, _, _) in badges {
                let row = try await desktopControl(file, role: kAXButtonRole, app: app, pid: pid, until: deadline)
                mounted.append(row.element)
            }
            return mounted
        }
        func hasBadge(row: AXUIElement, letter: String, title: String) throws -> Bool {
            var pending = [row]
            var visited: [AXUIElement] = []
            while let element = pending.popLast() {
                guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
                guard visited.count < 64 else { throw ProbeError("the Files row exceeded its probe budget") }
                visited.append(element)
                if hasLabel(element, letter) || hasLabel(element, title) { return true }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return false
        }
        var missing: [String] = []
        let settle = min(deadline, clock.now.advanced(by: .seconds(3)))
        while true {
            missing = []
            for ((file, letter, title), row) in zip(badges, controls) {
                if try !hasBadge(row: row, letter: letter, title: title) { missing.append("\(file)=\(letter)") }
            }
            guard !missing.isEmpty, clock.now < settle else { break }
            try await clock.sleep(for: .milliseconds(100))
        }
        guard missing.isEmpty else {
            throw ProbeError("the mounted Files tree did not expose Git decorations for \(missing.joined(separator: ", "))")
        }
        for (_, letter, title) in badges where try hasBadge(row: cleanRow.element, letter: letter, title: title) {
            throw ProbeError("the clean Files row displayed the Git badge \(letter)")
        }
    }

    private static func verifyVirtualFilesRows(pid: Int32, workspace: URL, keyboardAndRename: Bool) async throws {
        let files = FileManager.default
        let folder = workspace.appendingPathComponent("fixture-virtual-files", isDirectory: true)
        try files.createDirectory(at: folder, withIntermediateDirectories: false)
        let count = keyboardAndRename ? 5_000 : 100
        let names = Set((0..<count).map { String(format: "virtual-row-%04d.txt", $0) })
        for name in names {
            try Data().write(to: folder.appendingPathComponent(name), options: .withoutOverwriting)
        }

        let deadline = ContinuousClock().now.advanced(by: .seconds(keyboardAndRename ? 35 : 20))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(folder.lastPathComponent, app: app, pid: pid, until: deadline)
        let listing = try await desktopControl("Drop files into current folder", role: kAXGroupRole,
                                               app: app, pid: pid, until: deadline)
        func scrollRegion() throws -> CGRect {
            guard let region = screenBounds(listing.element), !region.isEmpty else {
                throw ProbeError("the mounted Files tree has no scroll region")
            }
            return region
        }
        func currentRows() throws -> (mounted: Set<String>, visible: Set<String>, top: String?) {
            let region = try scrollRegion()
            var pending = [listing.element]
            var visited: [AXUIElement] = []
            var mounted = Set<String>()
            var visible = Set<String>()
            var top: (name: String, y: CGFloat)?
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
                        if top.map({ bounds.midY < $0.y }) ?? true {
                            top = (name, bounds.midY)
                        }
                    }
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return (mounted, visible, top?.name)
        }
        let before = try await waitFor(until: deadline, failure: "the Files viewport had no initial fixture rows") {
            let rows = try currentRows()
            return rows.visible.count >= 2 ? rows : nil
        }
        func scrollDown() throws {
            let region = try scrollRegion()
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
        }

        if keyboardAndRename {
            guard let first = before.top else { throw ProbeError("the Files tree had no keyboard starting row") }
            // Command-click focuses the tree without opening a file. Then target a row beyond the initial viewport.
            try await clickFilesRow(first, flags: .maskCommand, app: app, pid: pid, until: deadline)
            for _ in 0..<45 {
                try await pressShortcut(125, flags: [], app: app, pid: pid, until: deadline)
            }
            let keyboard = try await waitFor(until: deadline, failure: "ArrowDown did not reveal an offscreen Files row") {
                let rows = try currentRows()
                return rows.top != nil && !rows.visible.isSubset(of: before.visible) ? rows : nil
            }
            guard let renamed = keyboard.top else { throw ProbeError("keyboard scrolling left no visible Files rows") }
            try await chooseFromContextMenu("Rename…", target: renamed, app: app, pid: pid, until: deadline)
            let draft = "unfinished rename.txt"
            try await replaceDesktopText("New name", role: kAXTextFieldRole, from: renamed, to: draft,
                                         app: app, pid: pid, until: deadline)
            let edit = try await desktopControl("New name", role: kAXTextFieldRole, app: app, pid: pid,
                                                until: deadline, expectedValue: draft)
            try scrollDown()
            let scrolled = try await waitFor(until: deadline, failure: "the editing row did not leave the Files viewport") {
                let rows = try currentRows()
                return !rows.visible.isEmpty && !rows.visible.contains(renamed) ? rows : nil
            }
            let retained = try await desktopControl("New name", role: kAXTextFieldRole, app: app, pid: pid,
                                                    until: deadline, expectedValue: draft)
            guard CFEqual(edit.element, retained.element) else {
                throw ProbeError("scrolling replaced the offscreen Files rename control")
            }
            try await pressDesktopControl("Cancel Rename", app: app, pid: pid, until: deadline)
            let _: Bool = try await waitFor(until: deadline, failure: "cancelling kept the offscreen editor mounted") {
                try unique(in: retained.window, pid: pid, role: kAXTextFieldRole, label: "New name") == nil ? true : nil
            }
            guard [before, keyboard, scrolled].allSatisfy({ $0.mounted.count <= $0.visible.count + 15 }) else {
                throw ProbeError("a 5000-file tree left too many rows mounted during keyboard reveal or rename")
            }
            trace("keyboard reveal and the offscreen rename kept a bounded Files viewport")
            try await pressDesktopControl("Reveal Fixture Canvas", app: app, pid: pid, until: deadline)
            return
        }

        try scrollDown()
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
