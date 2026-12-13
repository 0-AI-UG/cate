import AppKit
import ApplicationServices
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

private struct RepositoryProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct GitHubRepositoryOwnerProbe {
    let pid: pid_t
    let app: AXUIElement
    let clock = ContinuousClock()

    static func main() async {
        do {
            try await run()
        } catch {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
    }

    private static func run() async throws {
        let args = CommandLine.arguments
        guard args.count == 6, AXIsProcessTrusted(), CGPreflightPostEventAccess() else {
            throw RepositoryProbeError("the signed GitHub owner fixture needs native Accessibility and input")
        }
        let original = NSWorkspace.shared.frontmostApplication
        let root = URL(fileURLWithPath: args[2], isDirectory: true)
        let home = root.appendingPathComponent("home", isDirectory: true)
        let engines = root.appendingPathComponent("engines", isDirectory: true)
        let data = root.appendingPathComponent("d", isDirectory: true)
        let device = data.appendingPathComponent("device", isDirectory: true)
        for dir in [home, engines, device] {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
        }
        try Data(#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#.utf8)
            .write(to: device.appendingPathComponent("ui-state.json"), options: .atomic)
        let log = root.appendingPathComponent("desktop.log")
        guard FileManager.default.createFile(atPath: log.path, contents: nil) else {
            throw RepositoryProbeError("could not create the private desktop log")
        }
        let output = try FileHandle(forWritingTo: log)
        defer { try? output.close() }
        let desktop = Process()
        desktop.executableURL = URL(fileURLWithPath: "/usr/bin/sandbox-exec")
        desktop.arguments = ["-D", "socket=\(args[4])", "-f", root.appendingPathComponent("offline.sb").path,
                             args[1], "--workspace", args[3]]
        desktop.environment = ["HOME": home.path, "PATH": "/usr/bin:/bin",
                               "CATE_DESKTOP_DATA_ROOT": data.path, "CATE_DESKTOP_ENGINE_ROOT": engines.path,
                               "CATE_DESKTOP_RELEASE_KEY": root.appendingPathComponent("release-key.spki").path]
        desktop.currentDirectoryURL = root
        desktop.standardInput = FileHandle.nullDevice
        desktop.standardOutput = FileHandle.nullDevice
        desktop.standardError = output
        try desktop.run()
        defer {
            if desktop.isRunning {
                desktop.terminate()
                for _ in 0..<50 where desktop.isRunning { usleep(20_000) }
                if desktop.isRunning { _ = kill(desktop.processIdentifier, SIGKILL) }
                desktop.waitUntilExit()
            }
            _ = original?.activate()
        }
        let pid = desktop.processIdentifier
        let app = AXUIElementCreateApplication(pid)
        guard AXUIElementSetMessagingTimeout(app, 0.25) == .success else {
            throw RepositoryProbeError("could not bound the fixture Accessibility calls")
        }
        let probe = GitHubRepositoryOwnerProbe(pid: pid, app: app)
        let result = try await probe.measure(args[5])
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private func measure(_ mode: String) async throws -> [String: Any] {
        var retry = clock.now
        let _: AXUIElement = try await wait(.seconds(14), "the offline local Canvas") {
            if !self.foreground, self.clock.now >= retry {
                _ = NSRunningApplication(processIdentifier: self.pid)?.activate()
                retry = self.clock.now.advanced(by: .milliseconds(500))
            }
            return self.foreground ? self.button("Repository") : nil
        }
        if mode == "settings" { return try await settings() }
        if mode == "settings-header" { return try await settingsHeader() }
        try await press("Repository")
        let _: AXUIElement = try await wait(.seconds(5), "the native repository toolbar") {
            self.button("Working Tree")
        }
        let overview: AXUIElement = try await wait(.seconds(5), "the Pull Requests view tab") {
            self.accountOverviewButton()
        }
        try press(overview)
        let _: AXUIElement = try await wait(.seconds(5), "the admitted direct pull-request command") {
            guard let control = self.button("Open Pull Request"), self.enabled(control) else { return nil }
            return control
        }
        var row: [String: Any] = [
            "worktreesMounted": true,
            "directPullRequestFormAvailable": true,
            "accountOverviewFound": true,
        ]
        if mode == "overview" {
            let _: String = try await wait(.seconds(8), "the fixture pull request in the mounted list") {
                self.text(containing: "Fixture pull request #42")
            }
            row["fixturePullRequestVisible"] = true
            return row
        }
        if mode == "open" { return try await open(row) }

        try await press("Open Pull Request")
        let input = "Public GitHub pull request URL"
        try await type("https://example.test/fixture/request/42", into: input)
        let _: AXUIElement = try await wait(.seconds(4), "the disabled inspection for a non-GitHub URL") {
            guard let button = self.button("Inspect Pull Request"), !self.enabled(button) else { return nil }
            return button
        }
        row["invalidUrlDisabled"] = true
        try await type("https://github.com/cate-test/different-repository/pull/42", into: input)
        let _: AXUIElement = try await wait(.seconds(4), "inspection enabled for the syntactically valid URL") {
            guard let button = self.button("Inspect Pull Request"), self.enabled(button) else { return nil }
            return button
        }
        row["validUrlEnabled"] = true
        try await press("Inspect Pull Request")
        let error = try await wait(.seconds(6), "the runtime's exact GitHub origin mismatch") {
            self.text(containing: "Workspace origin does not identify the requested GitHub repository")
        }
        row["workspaceOriginRejected"] = true
        row["workspaceOriginError"] = error
        row["checkoutAdmitted"] = button("Check Out Pull Request") != nil
        return row
    }

    /// Opens the pull request twice. The terminal notes its folder in the file
    /// the runtime's shell writes; the Rust side checks which one it is.
    private func open(_ found: [String: Any]) async throws -> [String: Any] {
        var row = found
        let terminals = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
            .appendingPathComponent("terminals")
        let title = "#42 Fixture pull request"
        for again in [false, true] {
            if again {
                let tab: AXUIElement = try await wait(.seconds(5), "the Pull Requests view tab again") {
                    self.accountOverviewButton()
                }
                try press(tab)
            }
            let open: AXUIElement = try await wait(.seconds(12), "the enabled Open in Cate button") {
                guard let button = self.button("Open in Cate"), self.enabled(button) else { return nil }
                return button
            }
            try press(open)
            let _: String = try await wait(.seconds(30), "the opened pull request's title") {
                self.text(containing: title)
            }
            let _: String = try await wait(.seconds(10), "the file the pull request adds") {
                self.text(containing: "theirs.txt")
            }
            if again {
                // Time for a second terminal, which must not come.
                try await clock.sleep(for: .seconds(2))
                row["openedAgain"] = true
                continue
            }
            row["pullRequestTitleShown"] = true
            row["ownChangeShown"] = true
            row["foreignChangeShown"] = text(containing: "newer.txt") != nil
            let _: Bool = try await wait(.seconds(10), "a terminal in the pull request's worktree") {
                let started = (try? String(contentsOf: terminals, encoding: .utf8)) ?? ""
                return started.contains("/.cate/worktrees/") ? true : nil
            }
            row["terminalStarted"] = true
        }
        return row
    }

    private func settings() async throws -> [String: Any] {
        try key(43, flags: .maskCommand) // Settings
        let _: AXUIElement = try await wait(.seconds(6), "the native Settings search field") {
            self.control("Search settings", role: kAXTextFieldRole)
        }
        let _: Bool = try await wait(.seconds(4), "mounted device and workspace Settings navigation") {
            self.text(containing: "Device") != nil && self.text(containing: "Canvas Fixture") != nil ? true : nil
        }
        try await type("Appearance", into: "Search settings")
        let _: AXUIElement = try await wait(.seconds(4), "the Appearance navigation result") {
            self.button("Appearance")
        }
        try await type("GitHub", into: "Search settings")
        let found = try await wait(.seconds(4), "the completed GitHub search navigation") {
            if self.githubAccountButton() != nil { return true }
            if self.button("Appearance") == nil, self.button("Hide Appearance") != nil { return false }
            return nil as Bool?
        }
        if found, let entry = githubAccountButton() {
            try press(entry)
        }
        return [
            "deviceSettingsMounted": true,
            "workspaceSettingsMounted": true,
            "workingAppearanceSearch": true,
            "accountSearchQuery": "GitHub",
            "accountSettingsFound": found,
            "previousAppearanceResultFiltered": button("Appearance") == nil,
            "accountCheckVisible": text(containing: "Checking GitHub") != nil,
            "signInVisible": button("Sign in to GitHub") != nil,
        ]
    }

    private func settingsHeader() async throws -> [String: Any] {
        var result = try await settings()
        guard result["accountSettingsFound"] as? Bool == true else {
            throw RepositoryProbeError("Settings search did not expose the GitHub account page")
        }
        let account = "Authenticated as cate-fixture"
        let _: String = try await wait(.seconds(8), "the authenticated fixture account") {
            self.text(containing: account)
        }
        result["fixtureAccountShown"] = true
        try await press("Hide GitHub")
        let _: Bool = try await wait(.seconds(6), "Settings to close") {
            self.control("Search settings", role: kAXTextFieldRole) == nil ? true : nil
        }
        try await press("Repository")
        let _: AXUIElement = try await wait(.seconds(5), "the Repository remote group") {
            self.control("Repository remote", role: kAXGroupRole)
        }
        for label in ["GitHub", "Issues", "Actions", "New pull request"] {
            let _: AXUIElement = try await wait(.seconds(3), "the Repository remote's \(label) action") {
                self.button(label)
            }
        }
        try await requirePaintedRemote("cate-test/workspace-origin")
        let headerSettings: AXUIElement = try await wait(.seconds(3), "the Repository remote's GitHub settings action") {
            self.button("GitHub settings")
        }
        result["fixtureRemoteAndActionsShown"] = true
        try press(headerSettings)
        let _: String = try await wait(.seconds(8), "the same account page from the Repository header") {
            self.text(containing: account)
        }
        result["repositoryHeaderOpenedSameAccount"] = true
        return result
    }

    /// The remote name is plain paint, beside the accessible link controls.
    private func requirePaintedRemote(_ slug: String) async throws {
        guard foreground else { throw RepositoryProbeError("Cate lost focus before the Repository capture") }
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        let windows = content.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }
        guard windows.count == 1, let window = windows.first else {
            throw RepositoryProbeError("the fixture did not have one owned Repository window")
        }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let config = SCStreamConfiguration()
        config.width = Int(window.frame.width * CGFloat(filter.pointPixelScale))
        config.height = Int(window.frame.height * CGFloat(filter.pointPixelScale))
        config.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        let read = VNRecognizeTextRequest()
        read.recognitionLevel = .accurate
        read.usesLanguageCorrection = false
        try VNImageRequestHandler(cgImage: image).perform([read])
        let lines = (read.results ?? []).compactMap { $0.topCandidates(1).first?.string }
        guard lines.contains(where: { $0.contains(slug) }) else {
            throw RepositoryProbeError("the Repository header did not paint \(slug): \(lines.prefix(30))")
        }
    }

    private var foreground: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    }

    private func button(_ label: String) -> AXUIElement? { control(label, role: kAXButtonRole) }

    private func githubAccountButton() -> AXUIElement? {
        matching(role: kAXButtonRole) { label in
            ["github", "github settings", "github account", "github account settings"].contains(label.lowercased())
        }
    }

    private func accountOverviewButton() -> AXUIElement? {
        controls().first { element in
            let role = attribute(element, kAXRoleAttribute) as? String ?? ""
            return [kAXButtonRole, kAXRadioButtonRole, kAXMenuItemRole].contains(role)
                && labels(element).contains { ["Pull Requests", "GitHub Pull Requests"].contains($0) }
        }
    }

    private func control(_ label: String, role: String) -> AXUIElement? {
        matching(role: role) { $0 == label }
    }

    private func matching(role: String, _ predicate: (String) -> Bool) -> AXUIElement? {
        controls().first { attribute($0, kAXRoleAttribute) as? String == role && labels($0).contains(where: predicate) }
    }

    private func text(containing substring: String) -> String? {
        controls().lazy.flatMap { self.labels($0) }.first { $0.contains(substring) }
    }

    private func labels(_ element: AXUIElement) -> [String] {
        [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].compactMap { attribute(element, $0) as? String }
    }

    private func controls() -> [AXUIElement] {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, kAXFocusedWindowAttribute as CFString, &value) == .success,
              let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return [] }
        var pending: [AXUIElement] = [value as! AXUIElement]
        var visited = Set<AXUIElement>()
        var result: [AXUIElement] = []
        while let element = pending.popLast(), visited.count < 1500 {
            var owner: pid_t = 0
            guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
                  visited.insert(element).inserted else { continue }
            result.append(element)
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return result
    }

    private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }

    private func enabled(_ element: AXUIElement) -> Bool {
        (attribute(element, kAXEnabledAttribute) as? NSNumber)?.boolValue ?? true
    }

    private func press(_ label: String) async throws {
        let target = try await wait(.seconds(5), label) { self.button(label) }
        try press(target)
    }

    private func press(_ target: AXUIElement) throws {
        guard foreground, enabled(target),
              AXUIElementPerformAction(target, kAXPressAction as CFString) == .success else {
            throw RepositoryProbeError("the signed window did not press \(labels(target))")
        }
    }

    private func type(_ text: String, into label: String) async throws {
        let field = try await wait(.seconds(5), label) { self.control(label, role: kAXTextFieldRole) }
        guard foreground, AXUIElementSetAttributeValue(field, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success else {
            throw RepositoryProbeError("the signed input could not focus \(label)")
        }
        try key(0, flags: .maskCommand) // Select All
        for var character in text.utf16 {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true) else {
                throw RepositoryProbeError("could not send the signed fixture's synthetic query")
            }
            event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
            event.postToPid(pid)
        }
        let _: AXUIElement = try await wait(.seconds(4), "the exact synthetic text in \(label)") {
            guard let input = self.control(label, role: kAXTextFieldRole),
                  self.attribute(input, kAXValueAttribute) as? String == text else { return nil }
            return input
        }
    }

    private func key(_ code: CGKeyCode, flags: CGEventFlags) throws {
        guard foreground else { throw RepositoryProbeError("the signed fixture lost native focus") }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw RepositoryProbeError("could not emit the signed fixture's shortcut")
            }
            event.flags = flags
            event.postToPid(pid)
        }
    }

    private func wait<T>(_ duration: Duration, _ what: String, _ result: () -> T?) async throws -> T {
        let deadline = clock.now.advanced(by: duration)
        while clock.now < deadline {
            if let value = result() { return value }
            try await clock.sleep(for: .milliseconds(20))
        }
        throw RepositoryProbeError("did not observe \(what)")
    }
}
