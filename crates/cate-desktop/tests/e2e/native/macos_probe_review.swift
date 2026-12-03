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

    static func verifyReview(pid: Int32, source: String, workspace: URL, report: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(55))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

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
        try await pressDesktopControl("Review Empty Terminal", app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("No recorded agent edits.", role: kAXStaticTextRole,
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
        try Data().write(to: workspace.appendingPathComponent("request-review-commit"), options: .withoutOverwriting)
        let commit = try await fixtureCommit("review-fixture-commit")
        do {
            _ = try await desktopControl("Verified matching commit \(commit)", role: kAXStaticTextRole,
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
        _ = try await desktopControl("Recorded for PR #\(pullRequest)", role: kAXStaticTextRole,
                                     app: app, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("No recorded pull request", role: kAXStaticTextRole,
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
            matchWords: true, absentLabels: ["After", "working", "drift", "observed"])
        try await clickFilesRow("More review options", flags: [], app: app, pid: pid, until: deadline)
        let sideBySide: AXUIElement = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(4))),
            failure: "the review options menu did not offer Side-by-side diff"
        ) {
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            for role in [kAXMenuItemRole, kAXCheckBoxRole, kAXButtonRole] {
                if let item = try unique(in: window, pid: pid, role: role, label: "Side-by-side diff") {
                    return item
                }
            }
            return nil
        }
        try press(sideBySide, until: deadline, name: "Side-by-side diff")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-pr-opened-diff.png"),
            until: deadline, desktop: true, expectedLabels: ["After", "captured", "linked", "sample"],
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
            until: deadline, desktop: true, expectedLabels: ["After", "captured", "linked", "sample"],
            matchWords: true, absentLabels: ["working", "drift", "observed"])

        try await pressDesktopControl(source, app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("new.txt", app: app, pid: pid, until: deadline, activate: true)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-captured-diff.png"),
            until: deadline, desktop: true, expectedLabels: ["Before", "After", "previous", "recorded"],
            matchWords: true, absentLabels: ["one.txt", "independent"])
        // Legacy "Collapse all files": every expanded diff closes and the action disables.
        try await pressDesktopControl("Collapse All", app: app, pid: pid, until: deadline, activate: true)
        let _: Bool = try await waitFor(until: deadline, failure: "Collapse All did not close the open diffs") {
            guard let window = focusedWindow(app, pid: pid),
                  let collapse = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Collapse All"),
                  attribute(collapse, kAXEnabledAttribute) as? Bool == false,
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "new.txt") != nil else { return nil }
            return true
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("review-collapsed-all.png"),
            until: deadline, desktop: true, expectedLabels: ["Codex"],
            matchWords: true, absentLabels: ["Before", "After", "previous"])
        try await pressDesktopControl("Close Review Panel", app: app, pid: pid, until: deadline, activate: true)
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
            until: deadline, desktop: true, expectedLabels: ["Before", "After", "previous", "recorded"],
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
                  try unique(in: window, pid: pid, role: kAXButtonRole, label: "Close Review Panel") == nil,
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

    /// Buttons labelled `label` in the focused window, in tree order.
    private static func reviewButtons(_ label: String, app: AXUIElement, pid: Int32) throws -> [AXUIElement] {
        guard let window = focusedWindow(app, pid: pid) else { return [] }
        var pending = [window]
        var matches: [AXUIElement] = []
        var visited = 0
        while !pending.isEmpty {
            let element = pending.removeFirst()
            visited += 1
            guard visited < 4096 else { throw ProbeError("the Review Accessibility tree exceeded its node budget") }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole, hasLabel(element, label) {
                matches.append(element)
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
