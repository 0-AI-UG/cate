import AppKit
import ApplicationServices
import Darwin
import Foundation

private struct SkillsProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

@main
@MainActor
struct WorkspaceSkillsOwnerProbe {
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
            throw SkillsProbeError("the signed Workspace Skills fixture needs native Accessibility and input")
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
            throw SkillsProbeError("could not create the private desktop log")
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
            throw SkillsProbeError("could not bound the fixture Accessibility calls")
        }
        let probe = WorkspaceSkillsOwnerProbe(pid: pid, app: app)
        let result = try await probe.measure(args[5], root: root)
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        print(String(decoding: json, as: UTF8.self))
    }

    private func measure(_ mode: String, root: URL) async throws -> [String: Any] {
        var retry = clock.now
        let _: AXUIElement = try await wait(.seconds(14), "the local workspace overview") {
            if !self.foreground, self.clock.now >= retry {
                _ = NSRunningApplication(processIdentifier: self.pid)?.activate()
                retry = self.clock.now.advanced(by: .milliseconds(500))
            }
            return self.foreground ? self.button("Show Canvas") : nil
        }
        switch mode {
        case "management": return try await management()
        case "sources": return try await sources(root: root)
        case "tree": return try await workspaceTree(root: root)
        default: throw SkillsProbeError("unknown Skills test mode")
        }
    }

    private func showSettingsPage(_ query: String, button name: String) async throws {
        try key(43, flags: .maskCommand) // Settings
        try await type(query, into: "Search settings")
        try await press(name)
    }

    private func management() async throws -> [String: Any] {
        try await showSettingsPage("Skills", button: "Skills")
        try await type("cate-cli", into: "Search skills")
        try await press("Search")
        try await press("Manage cate-cli")
        let _: AXUIElement = try await wait(.seconds(6), "the live installed status in Skills management") {
            self.button("Refresh installed status")
        }
        let expected = ["Claude Code", "Codex", "Cursor", "Grok", "OpenCode", "Pi", "Kiro"]
        let rendered = controls().compactMap { element -> String? in
            guard attribute(element, kAXRoleAttribute) as? String == kAXButtonRole else { return nil }
            return labels(element).first(where: expected.contains)
        }
        var installed: [String] = []
        for provider in ["Claude Code", "Codex"] {
            try await press(provider)
            let _: AXUIElement = try await wait(.seconds(4), "Remove for the real installed \(provider) skill") {
                guard let remove = self.button("Remove"), self.enabled(remove) else { return nil }
                return remove
            }
            installed.append(provider)
        }
        return ["renderedProviderOrder": rendered, "renderedInstalledProviders": installed]
    }

    private func sourceRemovalButton(_ repo: String) -> AXUIElement? {
        let elements = controls()
        guard let label = elements.first(where: { labels($0).contains(repo) }),
              let name = frame(label) else { return nil }
        let matches = elements.filter {
            guard attribute($0, kAXRoleAttribute) as? String == kAXButtonRole,
                  labels($0).contains("Remove Source"), let button = frame($0) else { return false }
            return abs(button.midY - name.midY) <= 12
        }
        return matches.count == 1 ? matches.first : nil
    }

    private func frame(_ element: AXUIElement) -> CGRect? {
        guard let origin = attribute(element, kAXPositionAttribute), let size = attribute(element, kAXSizeAttribute),
              CFGetTypeID(origin) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else { return nil }
        var point = CGPoint.zero
        var extent = CGSize.zero
        guard AXValueGetValue(origin as! AXValue, .cgPoint, &point),
              AXValueGetValue(size as! AXValue, .cgSize, &extent) else { return nil }
        return CGRect(origin: point, size: extent)
    }

    private func sources(root: URL) async throws -> [String: Any] {
        try await showSettingsPage("Skill Sources", button: "Skill Sources")
        let one = "fixture-owner/one"
        let two = "fixture-owner/two"
        let _: String = try await wait(.seconds(6), "the runtime-owned original Skill Source") {
            self.text(containing: one)
        }
        try await type("nope", into: "GitHub repository")
        try await press("Add Source")
        let invalid = try await wait(.seconds(4), "repository-shape validation feedback") {
            self.text(containing: "Enter a GitHub repository and a valid optional ref and subdirectory.")
        }
        try await type(two, into: "GitHub repository")
        try await press("Add Source")
        let _: String = try await wait(.seconds(6), "the runtime-owned new Skill Source") {
            guard self.control("GitHub repository", role: kAXTextFieldRole).flatMap({
                self.attribute($0, kAXValueAttribute) as? String
            }) == "" else { return nil }
            return self.text(containing: two)
        }

        func prepareRemoval() async throws {
            let remove = try await wait(.seconds(4), "the first source's Remove action") {
                self.sourceRemovalButton(one)
            }
            try press(remove)
            let _: String = try await wait(.seconds(4), "the first source's exact removal prompt") {
                self.text(containing: "Remove \(one) from skill sources?")
            }
        }

        try await prepareRemoval()
        try Data().write(to: root.appendingPathComponent("source-confirmation-open"), options: .atomic)
        let _: Bool = try await wait(.seconds(6), "the independent runtime source read while the prompt is open") {
            FileManager.default.fileExists(atPath: root.appendingPathComponent("source-confirmation-observed").path)
                ? true : nil
        }
        try await press("Cancel Removal")
        let _: AXUIElement = try await wait(.seconds(4), "the retained source after cancel") {
            guard self.button("Confirm Removal") == nil else { return nil }
            return self.sourceRemovalButton(one)
        }
        try await prepareRemoval()
        try await press("Confirm Removal")
        let _: Bool = try await wait(.seconds(6), "the first source retiring while its sibling stays listed") {
            self.text(containing: one) == nil && self.text(containing: two) != nil ? true : nil
        }
        return ["listedSeed": true, "listedAddition": true, "invalidFeedback": true,
                "invalidMessage": invalid, "cancelKeptSeed": true]
    }

    private func workspaceTree(root: URL) async throws -> [String: Any] {
        let title = "Show skills in workspace overview"
        let preferences = root.appendingPathComponent("d/device/sidebar-settings.json")
        func writePreference(_ expected: Bool) async throws {
            try await showSettingsPage("Sidebar", button: "Sidebar Settings")
            let toggle = try await wait(.seconds(5), "the mounted sidebar Skills preference switch") {
                self.control(title, role: kAXCheckBoxRole) ?? self.button(title)
            }
            try press(toggle)
            let _: Bool = try await wait(.seconds(5), "the durable sidebar Skills preference \(expected)") {
                guard let bytes = try? Data(contentsOf: preferences),
                      let json = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
                      json["showSkillsInWorkspaceOverview"] as? Bool == expected else { return nil }
                return true
            }
            try await press("Hide Sidebar Settings")
        }
        func visibleSkillRows() -> [String] {
            controls().compactMap { element in
                guard attribute(element, kAXRoleAttribute) as? String == kAXButtonRole else { return nil }
                return labels(element).first(where: ["Skills", "Claude Code", "Codex", "cate-cli"].contains)
            }
        }
        try await writePreference(false)
        let disabled = visibleSkillRows()
        try await writePreference(true)
        try await press("Hide Sidebar")
        let _: AXUIElement = try await wait(.seconds(4), "the overview leaving the window") {
            guard self.button("Show Canvas") == nil else { return nil }
            return self.button("Show Sidebar")
        }
        try await press("Show Sidebar")
        let _: AXUIElement = try await wait(.seconds(4), "the mounted workspace overview after restoration") {
            self.button("Show Canvas")
        }
        return ["persistedDisabled": true, "persistedEnabled": true, "sidebarRemounted": true,
                "skillRowsWhileDisabled": disabled, "skillRowsAfterEnablingAndRemounting": visibleSkillRows()]
    }

    private var foreground: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    }

    private func button(_ label: String) -> AXUIElement? { control(label, role: kAXButtonRole) }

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
        guard let value = attribute(app, kAXFocusedWindowAttribute),
              CFGetTypeID(value) == AXUIElementGetTypeID() else { return [] }
        var pending = [value as! AXUIElement]
        var visited = Set<AXUIElement>()
        var result: [AXUIElement] = []
        while let element = pending.popLast(), visited.count < 1500 {
            var owner: pid_t = 0
            guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
                  visited.insert(element).inserted else { continue }
            result.append(element)
            pending.append(contentsOf: (attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []).reversed())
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
            throw SkillsProbeError("the signed window did not press \(labels(target))")
        }
    }

    private func type(_ text: String, into label: String) async throws {
        let field = try await wait(.seconds(5), label) { self.control(label, role: kAXTextFieldRole) }
        guard foreground, AXUIElementSetAttributeValue(field, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success else {
            throw SkillsProbeError("the signed input could not focus \(label)")
        }
        try key(0, flags: .maskCommand) // Select All
        for var character in text.utf16 {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true) else {
                throw SkillsProbeError("could not send the signed fixture's synthetic query")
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
        guard foreground else { throw SkillsProbeError("the signed fixture lost native focus") }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                throw SkillsProbeError("could not emit the signed fixture's shortcut")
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
        throw SkillsProbeError("did not observe \(what)")
    }
}
