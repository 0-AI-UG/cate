import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    private struct ReviewEvidence: Encodable {
        let verifiedMatchingCommit: String
        let commitDisclosureVerified: Bool
        let selectedDiffPreserved: Bool
        let capturedPullRequest: UInt32
        let capturedPullRequestCommit: String
        let pullRequestCommitDisclosureVerified: Bool
        let pullRequestDiffPreserved: Bool
    }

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

    static func verifyReview(pid: Int32, source: String, workspace: URL, report: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(55))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        if let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_REPOSITORY_DIFF_ROWS"],
           ["1", "focus", "selection"].contains(mode) {
            try await verifyRepositoryDiffRows(app: app, pid: pid, workspace: workspace, mode: mode,
                                               until: deadline)
            return
        }

        if ProcessInfo.processInfo.environment["CATE_NATIVE_REVIEW_EXISTING_TERMINAL"] == "1" {
            try await verifyReviewInExistingTerminal(app: app, pid: pid, workspace: workspace,
                                                     report: report, until: deadline)
            return
        }

        func fixtureCommit(_ marker: String) async throws -> String {
            try await waitFor(until: deadline, failure: "the Review fixture did not publish \(marker)") {
                guard let hash = try? String(contentsOf: workspace.appendingPathComponent(marker), encoding: .utf8),
                      [40, 64].contains(hash.count), hash.allSatisfy(\.isHexDigit) else { return nil }
                return hash
            }
        }

        let add = try await desktopControl("Add Review Panel", role: kAXButtonRole, app: app,
                                            pid: pid, until: deadline, activate: true)
        try press(add.element, until: deadline, name: "Add Review Panel")
        // The canvas has nodes, so the new panel waits in the legacy placement
        // picker; its spots mirror the small fixture nodes. Free placement
        // keeps Review's default size so its diffs stay in view.
        try await placeFreely(app: app, pid: pid, until: deadline)
        _ = try await desktopControl("one.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        _ = try await desktopControl("new.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await selectReviewScope("Review Empty Terminal", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("No matching changes", role: kAXStaticTextRole,
                                     app: app, pid: pid, until: deadline, activate: true)
        try Data().write(to: workspace.appendingPathComponent("request-live-review"), options: .withoutOverwriting)
        try await pressDesktopControl("live-review.txt", app: app, pid: pid, until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-live-first.png"),
            until: deadline, desktop: true, expectedLabels: ["first", "observed", "edit"], matchWords: true)
        try Data().write(to: workspace.appendingPathComponent("request-next-review"), options: .withoutOverwriting)
        _ = try await desktopControl("live-review-next.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-live-pinned.png"),
            until: deadline, desktop: true, expectedLabels: ["first", "observed", "edit"],
            matchWords: true, absentLabels: ["new.txt", "one.txt"])
        if ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_REVIEW_TOOLBAR"] == "1" {
            try await verifyRecordedReviewToolbar(app: app, pid: pid, until: deadline)
            return
        }
        // Keep the separately invoked legacy Agent Changes assertion isolated from
        // the general Review acceptance gate.
        if ProcessInfo.processInfo.environment["CATE_NATIVE_REVIEW_AGENT_CHANGES"] == "1" {
            try await verifyAgentChanges(app: app, pid: pid, workspace: workspace, until: deadline)
            return
        }
        try Data().write(to: workspace.appendingPathComponent("request-review-commit"), options: .withoutOverwriting)
        let commit = try await fixtureCommit("review-fixture-commit")
        do {
            _ = try await desktopControl(String(commit.prefix(7)), role: kAXStaticTextRole,
                                         app: app, pid: pid, until: deadline, activate: true, maximumWait: .seconds(10))
        } catch {
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-commit-failure.png"),
                emitSummary: false, until: deadline, desktop: true, expectedLabels: [])
            throw error
        }
        try await pressDesktopControl("Collapse commit \(commit)", app: app, pid: pid,
                                      until: deadline, activate: true)
        let expand = "Expand commit \(commit)"
        let _: Bool = try await waitFor(until: deadline, failure: "collapsing the commit did not hide its file rows") {
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: expand) != nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole,
                             label: "live-review.txt") == nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole,
                             label: "live-review-next.txt") == nil else { return nil }
            return true
        }
        try await pressDesktopControl(expand, app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("live-review-next.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-verified-commit.png"),
            until: deadline, desktop: true, expectedLabels: ["first", "observed", "edit"],
            matchWords: true, absentLabels: ["new.txt", "one.txt"])

        let pullRequest: UInt32 = 42
        let prSample = "review-pr/pr-sample.txt"
        let prSibling = "review-pr/pr-sibling.txt"
        try Data().write(to: workspace.appendingPathComponent("request-review-pr"), options: .withoutOverwriting)
        let prCommit = try await fixtureCommit("review-fixture-pr-commit")
        guard prCommit != commit else { throw ProbeError("the captured PR reused the primary checkout commit") }
        _ = try await desktopControl("PR #\(pullRequest)", role: kAXStaticTextRole,
                                     app: app, pid: pid, until: deadline, activate: true)
        let collapsePR = "Collapse commit \(prCommit) in PR #\(pullRequest)"
        let expandPR = "Expand commit \(prCommit) in PR #\(pullRequest)"
        _ = try await desktopControl(collapsePR, role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true, maximumWait: .seconds(10))
        // Keep the new heading visible without pushing the open primary diff below the Review viewport.
        try await pressDesktopControl(collapsePR, app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(expandPR, role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-pr-retained-primary.png"),
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(6))),
            desktop: true, expectedLabels: ["first", "observed", "edit"],
            matchWords: true, absentLabels: ["working", "drift"])
        try await pressDesktopControl(expandPR, app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(prSibling, role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        // Expanded files stack their diffs; close the primary one before opening the PR sample.
        try await pressDesktopControl("live-review.txt", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(prSample, app: app, pid: pid, until: deadline, activate: true)
        // Legacy review options: the unified diff by default, Side-by-side from the options menu.
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-pr-unified-diff.png"),
            until: deadline, desktop: true, expectedLabels: ["captured", "linked", "sample"],
            matchWords: true, absentLabels: ["working", "drift", "observed"])
        try await pickReviewOption("Side-by-side diff", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-pr-opened-diff.png"),
            until: deadline, desktop: true, expectedLabels: ["captured", "linked", "sample"],
            matchWords: true, absentLabels: ["working", "drift", "observed"])
        let prFile = workspace.appendingPathComponent("review-pr", isDirectory: true)
            .appendingPathComponent("pr-sample.txt")
        guard try Data(contentsOf: prFile) == Data("captured linked sample\n".utf8) else {
            throw ProbeError("the PR fixture did not write the captured linked checkout bytes")
        }
        try Data("working copy drift\n".utf8).write(to: prFile, options: .atomic)
        try await pressDesktopControl(collapsePR, app: app, pid: pid, until: deadline, activate: true)
        let _: Bool = try await waitFor(until: deadline, failure: "collapsing the captured PR commit did not hide only its file rows") {
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: expandPR) != nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: prSample) == nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: prSibling) == nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "live-review.txt") != nil else { return nil }
            return true
        }
        try await pressDesktopControl(expandPR, app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl(prSibling, role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-pr-selected-diff.png"),
            until: deadline, desktop: true, expectedLabels: ["captured", "linked", "sample"],
            matchWords: true, absentLabels: ["working", "drift", "observed"])

        try await selectReviewScope(source, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("new.txt", app: app, pid: pid, until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-captured-diff.png"),
            until: deadline, desktop: true, expectedLabels: ["previous", "recorded"],
            matchWords: true, absentLabels: ["one.txt", "independent"])
        // Electron "Collapse all files" in the options menu closes every expanded diff.
        try await pickReviewOption("Collapse all files", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("new.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-collapsed-all.png"),
            until: deadline, desktop: true, expectedLabels: [],
            matchWords: true, absentLabels: ["previous", "recorded"])
        try await closeReviewPanel(app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Add Review Panel", app: app, pid: pid, until: deadline, activate: true)
        try await placeFreely(app: app, pid: pid, until: deadline)
        _ = try await desktopControl("one.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        // Legacy "Search files and terminals" filters the file rows.
        try await pressDesktopControl("Search files and terminals", app: app, pid: pid, until: deadline,
                                      activate: true)
        try await replaceDesktopText("Search files and terminals", role: kAXTextFieldRole, from: "", to: "one.txt",
                                     app: app, pid: pid, until: deadline, activate: true)
        let _: Bool = try await waitFor(until: deadline, failure: "Review search did not filter the file rows") {
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "one.txt") != nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "new.txt") == nil else { return nil }
            return true
        }
        try await pressDesktopControl("Close review search", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("new.txt", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        trace("Review search kept only matching files and closing it restored them")
        // The display options belong to the device: the new panel keeps Side-by-side.
        try await pressDesktopControl("new.txt", app: app, pid: pid, until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-new-panel-split.png"),
            until: deadline, desktop: true, expectedLabels: ["previous", "recorded"],
            matchWords: true)
        trace("a new Review panel kept the saved Side-by-side display")
        // Legacy "Go to <terminal>" shows a group's source terminal. The live
        // groups come from the fixture's open terminal panel; both name it.
        let goTo = "Go to Review Empty Terminal"
        let control: AXUIElement = try await waitFor(until: deadline, failure: "Review offered no \(goTo) button") {
            try reviewButtons(goTo, app: app, pid: pid).first
        }
        guard try reviewButtons("Go to \(source)", app: app, pid: pid).isEmpty else {
            throw ProbeError("Review offered Go to for a closed source terminal")
        }
        try press(control, until: deadline, name: goTo)
        // The terminal's tab replaces the canvas that holds the Review panel.
        let _: Bool = try await waitFor(until: deadline, failure: "\(goTo) did not show the terminal's tab") {
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXToolbarRole, label: "Review actions") == nil,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "one.txt") == nil else { return nil }
            return true
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-go-to-source.png"),
            until: deadline, desktop: true, expectedLabels: [])
        trace("\(goTo) showed the source terminal's tab")

        try MacOSWindowProbe.printJSON(ReviewEvidence(verifiedMatchingCommit: commit,
            commitDisclosureVerified: true, selectedDiffPreserved: true, capturedPullRequest: pullRequest,
            capturedPullRequestCommit: prCommit, pullRequestCommitDisclosureVerified: true,
            pullRequestDiffPreserved: true))
    }


    private static func verifyRecordedReviewToolbar(app: AXUIElement, pid: Int32,
                                                     until deadline: ContinuousClock.Instant) async throws {
        let toolbarLabel = "Review actions"
        let searchLabel = "Search files and terminals"
        let toolbar = try await desktopControl(toolbarLabel, role: kAXToolbarRole, app: app, pid: pid,
                                               until: deadline)
        guard try unique(in: toolbar.element, pid: pid, role: kAXButtonRole, label: "Select source terminal") != nil,
              try unique(in: toolbar.element, pid: pid, role: kAXButtonRole, label: "Go to Review Empty Terminal") != nil,
              try unique(in: toolbar.element, pid: pid, role: kAXTextFieldRole, label: searchLabel) == nil,
              let search = try unique(in: toolbar.element, pid: pid, role: kAXButtonRole, label: searchLabel) else {
            throw ProbeError("the mounted Review toolbar did not expose its session controls and collapsed search")
        }
        try press(search, until: deadline, name: searchLabel)
        let expanded = try await desktopControl(searchLabel, role: kAXTextFieldRole,
                                                app: app, pid: pid, until: deadline)
        let liveToolbar = try await desktopControl(toolbarLabel, role: kAXToolbarRole,
                                                   app: app, pid: pid, until: deadline)
        guard try unique(in: liveToolbar.element, pid: pid, role: kAXTextFieldRole,
                         label: searchLabel).map({ CFEqual($0, expanded.element) }) == true else {
            throw ProbeError("the expanded search did not remain inside the Review toolbar")
        }
        try await pressDesktopControl("Close review search", app: app, pid: pid, until: deadline)
        let ready = try await desktopControl(toolbarLabel, role: kAXToolbarRole,
                                             app: app, pid: pid, until: deadline)
        guard let trigger = try unique(in: ready.element, pid: pid, role: kAXButtonRole,
                                       label: "Filter by agent") else {
            try MacOSWindowProbe.printJSON([
                "panelSourceInToolbar": true, "searchCollapsedAndOpened": true,
                "agentFilterInToolbar": false, "agentFilterIdentifiesCodex": false,
                "agentMenuCenteredBelowTrigger": false
            ])
            return
        }
        let identifiesCodex = [kAXHelpAttribute, kAXTitleAttribute, kAXDescriptionAttribute].contains {
            (attribute(trigger, $0) as? String)?.contains("Codex") == true
        }
        guard let triggerBounds = screenBounds(trigger), !triggerBounds.isEmpty else {
            throw ProbeError("the mounted agent filter trigger had no bounds")
        }
        try press(trigger, until: deadline, name: "Filter by agent")
        let menu = try await desktopControl("Filter agent changes", role: kAXMenuRole,
                                            app: app, pid: pid, until: deadline)
        guard let menuBounds = screenBounds(menu.element), !menuBounds.isEmpty else {
            throw ProbeError("the mounted agent filter menu had no bounds")
        }
        try MacOSWindowProbe.printJSON([
            "panelSourceInToolbar": true, "searchCollapsedAndOpened": true,
            "agentFilterInToolbar": true, "agentFilterIdentifiesCodex": identifiesCodex,
            "agentMenuCenteredBelowTrigger": abs(menuBounds.midX - triggerBounds.midX) <= 2
                && menuBounds.minY >= triggerBounds.maxY - 2
        ])
    }

    private static func verifyAgentChanges(app: AXUIElement, pid: Int32, workspace: URL,
                                           until deadline: ContinuousClock.Instant) async throws {
        // Start unfiltered so the terminal action must actively select its source.
        try await pressDesktopControl("Clear review scope: Review Empty Terminal", app: app, pid: pid,
                                      until: deadline, activate: true)
        _ = try await desktopControl("one.txt", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline, activate: true)
        let returnToAgent = "Go to Review Empty Terminal"
        let agentTab: AXUIElement = try await waitFor(
            until: deadline, failure: "the first live edit has no link back to its agent terminal") {
            try reviewButtons(returnToAgent, app: app, pid: pid).first
        }
        try press(agentTab, until: deadline, name: returnToAgent)
        let unrelated = "unreported-agent-e2e.txt"
        try Data("unreported workspace edit\n".utf8).write(
            to: workspace.appendingPathComponent(unrelated), options: .withoutOverwriting)
        // The agent overlay over the terminal opens its card; the card's
        // Review changes row opens Review on this agent's edits.
        let overlay = "Agent overlay: "
        let pill: AXUIElement = try await waitFor(
            until: deadline, failure: "the active agent terminal showed no agent overlay") {
            let controls = try reviewButtons(overlay, app: app, pid: pid, prefix: true)
            guard controls.count < 2 else { throw ProbeError("the agent overlay was ambiguous") }
            return controls.first
        }
        try press(pill, until: deadline, name: "agent overlay")
        try await pressDesktopControl("Open agent changes", app: app, pid: pid, until: deadline)
        let actionDeadline = min(deadline, ContinuousClock().now.advanced(by: .seconds(8)))
        do {
            let _: Bool = try await waitFor(
                until: actionDeadline, failure: "Agent Changes did not show only the selected terminal session") {
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "live-review.txt") != nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "live-review-next.txt") != nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "one.txt") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "new.txt") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: unrelated) == nil else { return nil }
                return true
            }
        } catch {
            if let window = focusedWindow(app, pid: pid) {
                let shown = try ["live-review.txt", "live-review-next.txt", "one.txt", "new.txt", unrelated]
                    .filter { try unique(in: window, pid: pid, role: kAXButtonRole, label: $0) != nil }
                let terminal = try reviewButtons(overlay, app: app, pid: pid, prefix: true).count
                trace("After Agent Changes click, visible Review files: \(shown); terminal agent overlays: \(terminal)")
            }
            throw error
        }
        trace("Agent Changes showed only the exact terminal session and omitted an unreported Git edit")
        try MacOSWindowProbe.printJSON(["agentChangesFilteredExactSource": true])
    }

    /// Opens `trigger` and presses its menu item `item`.
    private static func pickMenuItem(_ item: String, from trigger: String, app: AXUIElement, pid: Int32,
                                     until deadline: ContinuousClock.Instant) async throws {
        try await clickFilesRow(trigger, flags: [], app: app, pid: pid, until: deadline)
        let element: AXUIElement = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(4))),
            failure: "\(trigger) did not offer \(item)"
        ) {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            for role in [kAXMenuItemRole, kAXCheckBoxRole, kAXButtonRole] {
                if let found = try unique(in: window, pid: pid, role: role, label: item) {
                    return found
                }
            }
            return nil
        }
        try press(element, until: deadline, name: item)
    }

    /// An item of the Review toolbar's "More review options" menu.
    private static func pickReviewOption(_ item: String, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        try await pickMenuItem(item, from: "More review options", app: app, pid: pid, until: deadline)
    }

    /// Scopes Review to one source terminal through the scope chip's picker.
    private static func selectReviewScope(_ source: String, app: AXUIElement, pid: Int32,
                                          until deadline: ContinuousClock.Instant) async throws {
        try await pickMenuItem(source, from: "Select source terminal", app: app, pid: pid, until: deadline)
    }

    /// Closes the Review panel from its own tab.
    private static func closeReviewPanel(app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws {
        let tab = try await desktopControl("Review", role: kAXRadioButtonRole, app: app, pid: pid,
                                           until: deadline, activate: true)
        guard let close = try unique(in: tab.element, pid: pid, role: kAXButtonRole, label: "Close panel") else {
            throw ProbeError("the Review tab exposed no Close panel control")
        }
        try press(close, until: deadline, name: "Close Review panel")
    }

    /// Buttons labelled `label` in the focused window, in tree order.
    private static func reviewButtons(_ label: String, app: AXUIElement, pid: Int32,
                                      prefix: Bool = false) throws -> [AXUIElement] {
        guard let window = focusedWindow(app, pid: pid) else { return [] }
        var pending = [window]
        var matches: [AXUIElement] = []
        var visited = 0
        while !pending.isEmpty {
            let element = pending.removeFirst()
            visited += 1
            guard visited < 4096 else { throw ProbeError("the Review Accessibility tree exceeded its node budget") }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole {
                let found = prefix
                    ? [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains {
                        (attribute(element, $0) as? String)?.hasPrefix(label) == true
                    }
                    : hasLabel(element, label)
                if found { matches.append(element) }
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return matches
    }

    /// Arms the placement picker's free placement (F) and clicks just above
    /// the Canvas toolbar, where the new panel lands at its default size.
    private static func placeFreely(app: AXUIElement, pid: Int32,
                                    until deadline: ContinuousClock.Instant) async throws {
        _ = try await desktopControl("Create new review at position 1", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline, activate: true)
        try await pressShortcut(try layoutKeyCode(for: "f"), flags: [], app: app, pid: pid, until: deadline)
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        guard let bar = screenBounds(toolbar.element), let area = screenBounds(toolbar.window),
              let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the Canvas toolbar exposed no bounds")
        }
        let point = CGPoint(x: bar.midX, y: bar.minY - 60)
        guard area.contains(point), CGWarpMouseCursorPosition(point) == .success else {
            throw ProbeError("the free placement point was not inside the owned window")
        }
        defer { _ = CGWarpMouseCursorPosition(previous) }
        try await Task.sleep(for: .milliseconds(100))
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            try DisplayState().requireInputSession()
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                      mouseButton: .left) else {
                throw ProbeError("could not create the free placement click")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
            try await Task.sleep(for: .milliseconds(60))
        }
        let _: Bool = try await waitFor(until: deadline, failure: "free placement did not create the Review panel") {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            return try unique(in: window, pid: pid, role: kAXButtonRole,
                              label: "Create new review at position 1") == nil ? true : nil
        }
    }
}
