import AppKit
import ApplicationServices
import Darwin
import Foundation
import Security

private struct SignedProcess {
    let group: Int32
    private let requirement: SecRequirement

    init(group: Int32, codeHash: String) throws {
        guard group > 0, codeHash.utf8.count == 40, codeHash.utf8.allSatisfy({
            (48...57).contains($0) || (97...102).contains($0)
        }) else {
            throw ProbeError("invalid private app process group or code hash")
        }
        self.group = group
        var requirement: SecRequirement?
        let source = "identifier \"com.cate.app.beta\" and cdhash H\"\(codeHash)\""
        guard SecRequirementCreateWithString(source as CFString, [], &requirement) == errSecSuccess,
              let requirement else {
            throw ProbeError("could not create the pinned native signing requirement")
        }
        self.requirement = requirement
    }

    func matches(pid: Int32) -> Bool {
        guard pid > 0, getpgid(pid) == group else { return false }
        let attributes = [kSecGuestAttributePid as String: pid] as CFDictionary
        var code: SecCode?
        return SecCodeCopyGuestWithAttributes(nil, attributes, [], &code) == errSecSuccess
            && code.map { SecCodeCheckValidity($0, [], requirement) == errSecSuccess } == true
            && getpgid(pid) == group
    }
}

@main
struct MacOSUpdateWelcome {
    @MainActor
    static func main() async {
        do {
            let args = Array(CommandLine.arguments.dropFirst())
            if args == ["preflight"] {
                let display = DisplayState()
                try MacOSWindowProbe.printJSON(display)
                if display.screenLocked == true {
                    throw ProbeError("Welcome restart requires an unlocked macOS console")
                }
                try display.requireInputSession()
                return
            }
            if args.count == 4, args[0] == "verify-process", let pid = Int32(args[1]), let group = Int32(args[2]) {
                let expected = try SignedProcess(group: group, codeHash: args[3])
                guard expected.matches(pid: pid) else { throw ProbeError("the running code or process group did not match the pin") }
                try MacOSWindowProbe.printJSON(["verifiedPID": pid])
                return
            }
            guard args.count == 5, args[0] == "restart", let previous = Int32(args[1]), previous > 0,
                  args[2].hasPrefix("/") else {
                throw ProbeError("usage: update-welcome preflight | restart <previous-pid> <private executable> <previous cdhash> <candidate cdhash> | verify-process <pid> <group> <cdhash>")
            }
            guard #available(macOS 14.0, *) else {
                throw ProbeError("Welcome update input requires macOS 14 or newer")
            }
            let previousCode = try SignedProcess(group: previous, codeHash: args[3])
            let candidateCode = try SignedProcess(group: previous, codeHash: args[4])
            try await restart(previous: previous, executable: URL(fileURLWithPath: args[2]),
                              previousCode: previousCode, candidateCode: candidateCode)
        } catch {
            FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
            exit(1)
        }
    }

    @available(macOS 14.0, *)
    @MainActor
    private static func restart(previous: Int32, executable: URL,
                                previousCode: SignedProcess, candidateCode: SignedProcess) async throws {
        try DisplayState().requireInputSession()
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(35))
        func owns(_ app: NSRunningApplication, code: SignedProcess) -> Bool {
            app.bundleIdentifier == "com.cate.app.beta" && !app.isTerminated
                && app.executableURL?.standardizedFileURL.path == executable.path
                && code.matches(pid: app.processIdentifier)
        }
        let old = try await MacOSProbeInput.waitFor(until: deadline, failure: "the private previous app did not register") {
            NSRunningApplication(processIdentifier: previous).flatMap { owns($0, code: previousCode) ? $0 : nil }
        }
        let app = AXUIElementCreateApplication(previous)
        try MacOSProbeInput.boundMessaging(app)
        let welcome = try await MacOSProbeInput.desktopControl(
            "Open Folder…", role: kAXButtonRole, app: app, pid: previous, until: deadline,
            activate: true, maximumWait: .seconds(15))
        let update = try await MacOSProbeInput.desktopControl(
            "Restart now", role: kAXButtonRole, app: app, pid: previous, until: deadline,
            maximumWait: .seconds(25))
        guard owns(old, code: previousCode), CFEqual(welcome.window, update.window) else {
            throw ProbeError("the update dialog's Restart now was not in the previous app's owned Welcome window")
        }
        try DisplayState().requireInputSession()
        try MacOSProbeInput.press(update.element, until: deadline, name: "Restart now")

        let readyDeadline = clock.now.advanced(by: .seconds(20))
        let replacement = try await MacOSProbeInput.waitFor(
            until: readyDeadline, failure: "the updater did not launch a replacement at the private app path"
        ) {
            let matches = NSWorkspace.shared.runningApplications.filter {
                $0.processIdentifier != previous && owns($0, code: candidateCode)
            }
            guard matches.count <= 1 else { throw ProbeError("more than one replacement owns the private app path") }
            return matches.first
        }
        let replacementPID = replacement.processIdentifier
        let replacementApp = AXUIElementCreateApplication(replacementPID)
        try MacOSProbeInput.boundMessaging(replacementApp)
        _ = try await MacOSProbeInput.desktopControl(
            "Open Folder…", role: kAXButtonRole, app: replacementApp, pid: replacementPID,
            until: readyDeadline, activate: true, maximumWait: .seconds(15))
        guard owns(replacement, code: candidateCode) else {
            throw ProbeError("the pinned replacement retired before Welcome readiness")
        }
        try MacOSWindowProbe.printJSON(["previousPID": previous, "replacementPID": replacementPID])
    }
}
