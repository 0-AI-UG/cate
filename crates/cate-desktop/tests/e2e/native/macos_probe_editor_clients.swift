import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyEditorClients(pid: Int32, guestPID: Int32, workspace: URL, bind: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(95))
        let bindParts = bind.split(separator: ":")
        guard bindParts.count == 2, bindParts[0] == "127.0.0.1",
              let port = UInt16(bindParts[1]), port > 0 else {
            throw ProbeError("the signed editor clients require a loopback Direct listener")
        }
        let host = AXUIElementCreateApplication(pid)
        let guest = AXUIElementCreateApplication(guestPID)
        try boundMessaging(host)
        try boundMessaging(guest)

        let name = "fixture-editor-clients.txt"
        let file = workspace.appendingPathComponent("fixture-folder").appendingPathComponent(name)
        let original = "CATEEDITORORIGINAL\n"
        let hostDraft = "CATEHOSTDRAFT\nGrüße 🐈\n"
        let guestDraft = "CATEGUESTDRAFT\n別の内容\n"
        let final = "CATEEDITORSURVIVOR\nUne ligne 🐈\n"
        // Hold one local draft above the single-splice limit while the other
        // client advances the shared document through its normal editor.
        let held = String(repeating: "local draft 0123456789abcdefghijklmnopqrstuvwxyz\n", count: 3_000)
        try Data(original.utf8).write(to: file, options: .withoutOverwriting)

        try await pressDesktopControl("Join Workspace", app: guest, pid: guestPID, until: deadline, activate: true)
        _ = try await desktopControl("Join", role: kAXButtonRole, app: guest, pid: guestPID,
                                     until: deadline, activate: true)
        let key = try await copyPairingValue("Copy Device Key for Host", prefix: "cate-device-v1.",
                                             app: guest, pid: guestPID, until: deadline)
        try await pressDesktopControl("Share", app: host, pid: pid, until: deadline, activate: true)
        try await replaceDesktopText("Direct listen address and port", role: kAXTextFieldRole, from: "", to: bind,
                                     app: host, pid: pid, until: deadline)
        try await pressDesktopControl("Turn On Direct Access", app: host, pid: pid, until: deadline)
        try await replaceDesktopText("Guest device key", role: kAXTextFieldRole, from: "", to: key,
                                     app: host, pid: pid, until: deadline)
        let invitation = try await copyPairingValue("Create and Copy Invitation", prefix: "cate-direct-v1.",
                                                    app: host, pid: pid, until: deadline)
        try await pressDesktopControl("Hide Share", app: host, pid: pid, until: deadline)
        let input = try await desktopControl("Pairing code", role: kAXTextFieldRole,
                                             app: guest, pid: guestPID, until: deadline, activate: true)
        try boundMessaging(input.element)
        guard AXUIElementSetAttributeValue(input.element, kAXValueAttribute as CFString,
                                            invitation as CFString) == .success else {
            throw ProbeError("the private guest could not accept the invitation code")
        }
        try await pressDesktopControl("Join", app: guest, pid: guestPID, until: deadline)

        func expectText(_ text: String, app: AXUIElement, pid: Int32) async throws -> AXUIElement {
            let control = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                until: deadline, activate: true, expectedValue: text, maximumWait: .seconds(10))
            guard let visible = attribute(control.element, kAXValueAttribute) as? String,
                  visible.utf8.elementsEqual(text.utf8) else {
                throw ProbeError("the signed editor did not preserve the exact visible draft bytes")
            }
            return control.window
        }

        func openFile(_ app: AXUIElement, pid: Int32) async throws {
            let files = try await desktopControl("Show Files", role: kAXButtonRole, app: app, pid: pid,
                                                 until: deadline, activate: true, maximumWait: .seconds(12))
            try press(files.element, until: deadline, name: "Show Files")
            try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
            _ = try await expectText(original, app: app, pid: pid)
        }

        try await openFile(guest, pid: guestPID)
        try await openFile(host, pid: pid)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: original, to: hostDraft,
                                     app: host, pid: pid, until: deadline)
        _ = try await expectText(hostDraft, app: guest, pid: guestPID)
        trace("the signed Direct guest received the host editor's exact draft")

        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: hostDraft, to: held,
                                     app: host, pid: pid, until: deadline, activate: true)
        _ = try await desktopControl("Editor status", role: kAXStaticTextRole, app: host, pid: pid,
            until: deadline, expectedValue: "This edit exceeds the runtime's text or single-edit limit. Reduce the edit before saving.")
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: hostDraft, to: guestDraft,
                                     app: guest, pid: guestPID, until: deadline, activate: true)
        _ = try await desktopControl("Use Shared Draft", role: kAXButtonRole, app: host, pid: pid,
                                     until: deadline, activate: true)
        _ = try await expectText(held, app: host, pid: pid)
        try await pressDesktopControl("Use Shared Draft", app: host, pid: pid, until: deadline)
        _ = try await expectText(guestDraft, app: host, pid: pid)
        guard try Data(contentsOf: file) == Data(original.utf8) else {
            throw ProbeError("the two editors wrote the file before an explicit Save")
        }

        let guestWindow = try await expectText(guestDraft, app: guest, pid: guestPID)
        guard let close = ownedElement(guestWindow, kAXCloseButtonAttribute, pid: guestPID),
              attribute(close, kAXEnabledAttribute) as? Bool == true else {
            throw ProbeError("the signed guest did not expose its native close control")
        }
        try press(close, until: deadline, name: "guest window Close")
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(8))),
                                        failure: "the signed guest did not exit after closing its last window") {
            guard NSRunningApplication(processIdentifier: guestPID)?.isTerminated != false else { return nil }
            return true
        }
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: guestDraft, to: final,
                                     app: host, pid: pid, until: deadline, activate: true)
        try await pressEditorShortcut("Save", app: host, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "the surviving editor did not save the exact bytes") {
            try Data(contentsOf: file) == Data(final.utf8) ? true : nil
        }
        try MacOSWindowProbe.printJSON(["directGuestConverged": true, "staleDraftStayedLocal": true,
                                       "guestClosed": true, "survivorSavedExactBytes": true])
    }

    private static func copyPairingValue(_ label: String, prefix: String, app: AXUIElement, pid: Int32,
                                         until deadline: ContinuousClock.Instant) async throws -> String {
        let button = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        let pasteboard = NSPasteboard.general
        let previous = try ProbeClipboardSnapshot(pasteboard)
        try press(button.element, until: deadline, name: label)
        let copied: (String, Int) = try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(6))),
            failure: "the signed client did not copy the private pairing value"
        ) {
            let count = pasteboard.changeCount
            guard count != previous.changeCount, let value = pasteboard.string(forType: .string),
                  value.hasPrefix(prefix), pasteboard.changeCount == count else { return nil }
            return (value, count)
        }
        try previous.restore(pasteboard, after: copied.1)
        return copied.0
    }
}
