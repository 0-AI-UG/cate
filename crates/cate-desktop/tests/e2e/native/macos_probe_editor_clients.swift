import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyEditorClients(pid: Int32, guestPID: Int32, workspace: URL, bind: String) async throws {
        if ProcessInfo.processInfo.environment["CATE_NATIVE_EDITOR_APPEARANCE"] == "1" {
            let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
            try await verifyMountedEditorAppearance(pid: pid, workspace: workspace, report: report)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_EDITOR_WEB_HANDOFF"] == "1" {
            try await verifyEditorBrowserChooser(pid: pid, workspace: workspace)
            return
        }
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

        // The host invites without knowing the guest; the guest's key is bound
        // when it redeems the code. Share has no sidebar button: File > Share Workspace… opens it.
        // Let the guest window settle first so it cannot take focus from the host's menu command.
        _ = try await desktopControl("Join Workspace…", role: kAXButtonRole, app: guest, pid: guestPID,
                                     until: deadline, activate: true)
        _ = try await desktopControl("Open Workspace…", role: kAXButtonRole, app: host, pid: pid,
                                     until: deadline, activate: true)
        let share: AXUIElement = try await waitFor(until: deadline, failure: "the host has no File > Share Workspace…") {
            // Menu commands go to the focused window, so the host must be frontmost.
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  focusedWindow(host, pid: pid) != nil else {
                _ = NSRunningApplication(processIdentifier: pid)?.activate()
                return nil
            }
            guard let raw = attribute(host, kAXMenuBarAttribute), CFGetTypeID(raw) == AXUIElementGetTypeID() else {
                return nil
            }
            for top in attribute(raw as! AXUIElement, kAXChildrenAttribute) as? [AXUIElement] ?? []
            where attribute(top, kAXTitleAttribute) as? String == "File" {
                for list in attribute(top, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
                    for entry in attribute(list, kAXChildrenAttribute) as? [AXUIElement] ?? []
                    where attribute(entry, kAXTitleAttribute) as? String == "Share Workspace…" {
                        return entry
                    }
                }
            }
            return nil
        }
        guard AXUIElementPerformAction(share, kAXPressAction as CFString) == .success else {
            throw ProbeError("the host did not run File > Share Workspace…")
        }
        // Access is off: Create Invite turns on Nearby only (on `bind`, which
        // the fixture gives the host) and shows the code.
        try await pressDesktopControl("Create Invite", app: host, pid: pid, until: deadline)
        let invitation = try await copyPairingValue("Copy pairing code", prefix: "cate-direct-v2.",
                                                    app: host, pid: pid, until: deadline)
        try await pressDesktopControl("Hide Share", app: host, pid: pid, until: deadline)
        try await pressDesktopControl("Join Workspace…", app: guest, pid: guestPID, until: deadline, activate: true)
        _ = try await desktopControl("Join workspace", role: kAXButtonRole, app: guest, pid: guestPID,
                                     until: deadline, activate: true)
        let input = try await desktopControl("Pairing code", role: kAXTextFieldRole,
                                             app: guest, pid: guestPID, until: deadline, activate: true)
        try boundMessaging(input.element)
        guard AXUIElementSetAttributeValue(input.element, kAXValueAttribute as CFString,
                                            invitation as CFString) == .success else {
            throw ProbeError("the private guest could not accept the invitation code")
        }
        try await pressDesktopControl("Join workspace", app: guest, pid: guestPID, until: deadline)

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
            try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true, maximumWait: .seconds(12))
            try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
            if pid == guestPID {
                let pasteboard = NSPasteboard.general
                let previous = try ProbeClipboardSnapshot(pasteboard)
                try await chooseFromContextMenu("Copy Path", target: name, app: app, pid: pid, until: deadline)
                let copied: (String, Int) = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    failure: "the paired Files row did not copy a path"
                ) {
                    let count = pasteboard.changeCount
                    guard count != previous.changeCount,
                          let value = pasteboard.string(forType: .string), pasteboard.changeCount == count
                    else { return nil }
                    return (value, count)
                }
                try previous.restore(pasteboard, after: copied.1)
                guard copied.0.hasPrefix("/"),
                      URL(fileURLWithPath: copied.0).resolvingSymlinksInPath() == file.resolvingSymlinksInPath()
                else { throw ProbeError("the paired Files row copied the wrong runtime path") }
                trace("the paired Files row copied the runtime's absolute path")
            }
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
            _ = try await expectText(original, app: app, pid: pid)
        }

        try await openFile(guest, pid: guestPID)
        // The guest's file selection now belongs to the panel record, so
        // the host already mounts the same Editor in its independent window.
        _ = try await expectText(original, app: host, pid: pid)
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
        _ = try await desktopControl("Reload", role: kAXButtonRole, app: host, pid: pid,
                                     until: deadline, activate: true)
        _ = try await expectText(held, app: host, pid: pid)
        try await pressDesktopControl("Reload", app: host, pid: pid, until: deadline)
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

    private static func verifyMountedEditorAppearance(pid: Int32, workspace: URL, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(85))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let folder = workspace.appendingPathComponent("fixture-folder", isDirectory: true)
        let names = ["fixture-appearance-a.txt", "fixture-appearance-b.txt"]
        let texts = ["MMMMMMMMMMMM\nalpha\n", "MMMMMMMMMMMM\nbeta\n"]
        for (name, text) in zip(names, texts) {
            try Data(text.utf8).write(to: folder.appendingPathComponent(name), options: .withoutOverwriting)
        }
        func pressButton(_ name: String) async throws {
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline, activate: true)
        }
        func editor(_ text: String) async throws -> (window: AXUIElement, element: AXUIElement) {
            try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                     until: deadline, activate: true, expectedValue: text)
        }
        func widths(_ textsToMeasure: [String], name: String, minimum: [CGFloat]? = nil) async throws -> [CGFloat] {
            var measured: [CGFloat] = []
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(name), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                desktop: true, expectedLabels: [], pixelWitness: { image, window in
                    guard let owner = focusedWindow(app, pid: pid) else { return false }
                    let scale = CGFloat(image.width) / window.width
                    var widths: [CGFloat] = []
                    for (index, text) in textsToMeasure.enumerated() {
                        guard let node = try unique(in: owner, pid: pid, role: kAXTextAreaRole,
                                                    label: "File contents", expectedValue: text),
                              let bounds = screenBounds(node) else { return false }
                        let content = CGRect(x: bounds.minX + 6, y: bounds.minY + 4,
                                             width: min(bounds.width - 12, 340), height: min(bounds.height - 8, 56))
                        guard window.contains(content),
                              let crop = image.cropping(to: CGRect(x: (content.minX - window.minX) * scale,
                                                                    y: (content.minY - window.minY) * scale,
                                                                    width: content.width * scale,
                                                                    height: content.height * scale).integral),
                              let space = CGColorSpace(name: CGColorSpace.sRGB),
                              let bitmap = CGContext(data: nil, width: crop.width, height: crop.height,
                                                     bitsPerComponent: 8, bytesPerRow: crop.width * 4, space: space,
                                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                                        CGImageAlphaInfo.premultipliedLast.rawValue),
                              let pixels = bitmap.data?.assumingMemoryBound(to: UInt8.self) else { return false }
                        bitmap.draw(crop, in: CGRect(x: 0, y: 0, width: crop.width, height: crop.height))
                        var widest = 0
                        for y in 0..<crop.height {
                            let row = y * crop.width * 4
                            let background = Int(pixels[row + (crop.width - 2) * 4])
                            var first: Int? = nil
                            var last: Int? = nil
                            for x in 0..<(crop.width - 3) where abs(Int(pixels[row + x * 4]) - background) > 40 {
                                if first == nil { first = x }
                                last = x
                            }
                            if let first, let last { widest = max(widest, last - first + 1) }
                        }
                        let width = CGFloat(widest) / scale
                        guard width > 12, minimum.map({ width > $0[index] }) ?? true else { return false }
                        widths.append(width)
                    }
                    measured = widths
                    return true
                })
            return measured
        }
        func sampleEditors(_ name: String, light: Bool) async throws {
            let left = try await editor(texts[0])
            let right = try await editor(texts[1])
            guard CFEqual(left.window, right.window), !CFEqual(left.element, right.element),
                  let windowID = ownedWindowIDs(pid: pid).first,
                  let leftBounds = screenBounds(left.element), let rightBounds = screenBounds(right.element)
            else { throw ProbeError("the two editors did not expose separate visible regions in their owned window") }
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(name), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(7))),
                desktop: true, expectedLabels: [], windowID: windowID,
                pixelWitness: { image, window in
                    let scale = CGFloat(image.width) / window.width
                    for bounds in [leftBounds, rightBounds] {
                        let sample = CGRect(x: (bounds.midX - window.minX) * scale,
                                            y: (bounds.midY - window.minY) * scale, width: 16, height: 16).integral
                        guard window.contains(CGPoint(x: bounds.midX, y: bounds.midY)),
                              let crop = image.cropping(to: sample) else { return false }
                        let colors = try MacOSWindowProbe.interiorColors(in: crop)
                        let red = colors.map { Int($0 >> 24) }.reduce(0, +) / colors.count
                        guard light ? red > 170 : red < 110 else { return false }
                    }
                    return true
                })
        }

        try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
        try await pressButton("fixture-folder")
        try await clickFilesRow(names[0], flags: [], app: app, pid: pid, until: deadline)
        let singleWidth = try await widths([texts[0]], name: "editor-first-font.png")[0]
        try await pressButton("Files sidebar")
        for name in names {
            try await clickFilesRow(name, flags: .maskCommand, app: app, pid: pid, until: deadline)
        }
        try await chooseFromContextMenu("Open 2 Files on Canvas", target: names[1], app: app, pid: pid,
                                        until: deadline)
        try await pressButton("Hide Sidebar")
        try await stepCanvasZoom(-5, app: app, pid: pid, fromCurrentZoom: true, until: deadline)
        _ = try await editor(texts[1])
        trace("the second Canvas editor opened with the expected source bytes")
        // The first opened panel shows its file once it takes the Files view.
        try await mountIdleFilesPanel(app: app, pid: pid, until: deadline)
        let first = try await editor(texts[0])
        trace("opening the first Canvas editor loaded its expected source bytes")
        do {
            _ = try await editor(texts[1])
        } catch {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, first.window),
                  try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                             expectedValue: texts[0]) != nil else { throw error }
            try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("editor-mount-gap.png"),
                                               emitSummary: false, desktop: true, expectedLabels: [])
            throw ProbeError("opening one Canvas editor retired the other mounted editor")
        }
        let before = try await widths(texts, name: "editors-default-font.png")
        guard abs(before[0] - before[1]) <= 2 else {
            throw ProbeError("the two editors disagreed on the painted shared default font: \(before)")
        }
        trace("the first editor painted \(singleWidth) points before both mounted editors agreed at the canvas zoom")
        try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
        try await pressButton("Device Tools settings")
        try await pressButton("Editor font size")
        let size = try await desktopControl("20", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        try press(size.element, until: deadline, name: "20 point Editor font")
        try await replaceDesktopText("Editor font family", role: kAXTextFieldRole, from: "", to: "Monaco",
                                     app: app, pid: pid, until: deadline)
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        try await pressButton("Hide Editor Settings")
        let after = try await widths(texts, name: "editors-updated-font.png", minimum: before.map { $0 * 1.3 })
        trace("both mounted editors increased their glyph widths from \(before) to \(after)")

        for (theme, name, light) in [("Graphite", "editor-graphite.png", false),
                                     ("Light Subtle", "editor-light.png", true),
                                     ("Graphite", "editor-graphite-restored.png", false)] {
            try await pressShortcut(try layoutKeyCode(for: ","), app: app, pid: pid, until: deadline)
            try await pressButton("Device General settings")
            try await pressButton("Appearance")
            try await pressButton("Theme \(theme)")
            try await pressButton("Hide Appearance")
            try await sampleEditors(name, light: light)
        }
        try MacOSWindowProbe.printJSON(["bothEditorsMounted": true, "bothFontsUpdated": true,
                                       "bothThemesChangedAndRestored": true])
    }

    private static func verifyEditorBrowserChooser(pid: Int32, workspace: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let filename = "Open in Browser #1.HTML"
        let contents = "<!doctype html><p>private workspace fixture</p>\n"
        let file = workspace.appendingPathComponent("fixture-folder", isDirectory: true).appendingPathComponent(filename)
        try Data(contents.utf8).write(to: file, options: .withoutOverwriting)
        try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
        try await pressDesktopControl(filename, app: app, pid: pid, until: deadline)
        let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                              until: deadline, expectedValue: contents)
        let document = try browserFixtureDocument(in: workspace)
        let original = try Data(contentsOf: document)
        let trigger: (window: AXUIElement, element: AXUIElement)
        do {
            trigger = try await desktopControl("Open in browser", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, maximumWait: .seconds(4))
        } catch {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, editor.window),
                  try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents",
                             expectedValue: contents) != nil else { throw error }
            throw ProbeError("the mounted workspace HTML editor did not expose Open in browser")
        }
        guard CFEqual(trigger.window, editor.window) else {
            throw ProbeError("the Browser handoff control belongs to another window")
        }
        try press(trigger.element, until: deadline, name: "Open in browser")
        _ = try await desktopControl("Create new browser at position 1", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline)
        let returned = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                                until: deadline, expectedValue: contents)
        guard CFEqual(returned.window, editor.window),
              try unique(in: returned.window, pid: pid, role: kAXButtonRole,
                         label: "Create new browser at position 1") == nil,
              try Data(contentsOf: document) == original else {
            throw ProbeError("cancelling the Editor Browser chooser changed its workspace document")
        }
        try MacOSWindowProbe.printJSON(["htmlBrowserChooserCancelled": true])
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
