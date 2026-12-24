import AppKit
import ApplicationServices
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// Presses the toolbar's Add Files Panel and takes the placement
    /// picker's best spot when the Canvas offers one.
    static func addFilesPanel(app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant,
                              activate: Bool = false, maximumWait: Duration = .seconds(6)) async throws {
        let button = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                              until: deadline, activate: activate, maximumWait: maximumWait)
        try press(button.element, until: deadline, name: "Add Files Panel")
        let position = "Create new files at position 1"
        let clock = ContinuousClock()
        let offered = min(deadline, clock.now.advanced(by: .seconds(2)))
        while clock.now < offered {
            if let ghost = try unique(in: button.window, pid: pid, role: kAXButtonRole, label: position) {
                try press(ghost, until: deadline, name: position)
                return
            }
            try await Task.sleep(for: .milliseconds(50))
        }
    }

    /// The Canvas Files panels of the window with their Files sidebar
    /// toggles, in Accessibility order.
    static func filesPanels(in window: AXUIElement, pid: Int32) throws
        -> [(panel: AXUIElement, toggle: AXUIElement)] {
        var pending = [window]
        var visited = 0
        var panels: [(panel: AXUIElement, toggle: AXUIElement)] = []
        while let element = pending.popLast() {
            visited += 1
            guard visited < 4096 else { throw ProbeError("the Files panel Accessibility tree was too large") }
            guard owns(element, pid: pid) else { continue }
            if attribute(element, kAXRoleAttribute) as? String == kAXGroupRole, hasLabel(element, "Canvas Files") {
                if let toggle = try unique(in: element, pid: pid, role: kAXButtonRole, label: "Files sidebar") {
                    panels.append((element, toggle))
                }
                continue
            }
            pending.append(contentsOf: (attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []).reversed())
        }
        return panels
    }

    /// Whether a Files panel shows its file tree.
    static func showsFilesTree(_ panel: AXUIElement, pid: Int32) throws -> Bool {
        try unique(in: panel, pid: pid, role: kAXGroupRole, label: "Drop files into current folder") != nil
    }

    /// Whether a Files panel shows an opened file.
    static func showsFile(_ panel: AXUIElement, pid: Int32) throws -> Bool {
        try unique(in: panel, pid: pid, role: kAXTextAreaRole, label: "File contents") != nil
    }

    /// Brings a Files tree on screen, where the removed whole-window Files
    /// came back: a panel that shows its tree already, else the first Files
    /// panel's Files sidebar toggle (a panel that does not hold the Files
    /// view takes it first), else a new panel from Add Files Panel.
    static func showFilesTree(app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant,
                              activate: Bool = false) async throws {
        let toolbar = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline, activate: activate)
        if try filesPanels(in: toolbar.window, pid: pid).isEmpty {
            try await addFilesPanel(app: app, pid: pid, until: deadline)
        }
        let clock = ContinuousClock()
        for _ in 0..<4 {
            let settled = min(deadline, clock.now.advanced(by: .seconds(2)))
            var toggle: AXUIElement?
            while clock.now < settled {
                guard let window = focusedWindow(app, pid: pid) else {
                    try await Task.sleep(for: .milliseconds(50))
                    continue
                }
                let panels = try filesPanels(in: window, pid: pid)
                if try panels.contains(where: { try showsFilesTree($0.panel, pid: pid) }) { return }
                toggle = panels.first?.toggle
                try await Task.sleep(for: .milliseconds(50))
            }
            guard let toggle else { break }
            try press(toggle, until: deadline, name: "Files sidebar")
        }
        throw ProbeError("no Canvas Files panel showed its file tree")
    }

    /// Presses the Files sidebar toggle of the first Files panel that shows
    /// neither its tree nor a file, which makes it take the Files view; a
    /// canvas where every Files panel shows its content is left alone.
    static func mountIdleFilesPanel(app: AXUIElement, pid: Int32,
                                    until deadline: ContinuousClock.Instant) async throws {
        let toolbar = try await desktopControl("Add Files Panel", role: kAXButtonRole, app: app, pid: pid,
                                               until: deadline)
        let idle = try filesPanels(in: toolbar.window, pid: pid).first {
            try !showsFilesTree($0.panel, pid: pid) && !showsFile($0.panel, pid: pid)
        }
        if let panel = idle {
            try press(panel.toggle, until: deadline, name: "Files sidebar")
        }
    }

    /// SavePathDialog.test.tsx:158.
    static func verifySavePathDialog(pid: Int32, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(39))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let source = workspace.appendingPathComponent("notes.md")
        let existing = workspace.appendingPathComponent("readme.md")
        let sourceBytes = Data("CATESAVECHOOSERSOURCE\n".utf8)
        let existingBytes = Data("CATESAVECHOOSEREXISTING\n".utf8)
        try sourceBytes.write(to: source, options: .withoutOverwriting)
        try existingBytes.write(to: existing, options: .withoutOverwriting)

        try await addFilesPanel(app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("notes.md", app: app, pid: pid, until: deadline)

        func filename(_ value: String) async throws -> (window: AXUIElement, element: AXUIElement) {
            try await desktopControl("File name", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: value)
        }

        func submit(_ value: String) async throws {
            let field = try await filename(value)
            let result = AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString,
                                                       kCFBooleanTrue)
            guard result == .success else {
                throw ProbeError("the Save As filename field could not receive focus")
            }
            try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        }

        func awaitDismissal() async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                            failure: "Save As left chooser controls visible") {
                guard let window = focusedWindow(app, pid: pid),
                      try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "File name") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Up one folder") == nil,
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: "Replace") == nil
                else { return nil }
                return true
            }
        }

        try await pressDesktopControl("Save As", app: app, pid: pid, until: deadline)
        _ = try await filename("notes.md")
        try await pressDesktopControl("readme.md", app: app, pid: pid, until: deadline)
        try await submit("readme.md")
        _ = try await desktopControl("Replace", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Cancel", app: app, pid: pid, until: deadline)
        _ = try await filename("readme.md")
        guard try Data(contentsOf: existing) == existingBytes else {
            throw ProbeError("cancelling replacement changed the existing file")
        }
        try await submit("readme.md")
        try await pressDesktopControl("Replace", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "Save As did not replace readme.md") {
            (try? Data(contentsOf: existing)) == sourceBytes ? true : nil
        }
        try await awaitDismissal()
        _ = try await desktopControl(existing.lastPathComponent, role: kAXRadioButtonRole, app: app,
                                     pid: pid, until: deadline)
        guard try Data(contentsOf: source) == sourceBytes else {
            throw ProbeError("replacing the Save As destination changed the source file")
        }
        trace("Save As prefilled the name and replaced after review")
    }

    /// A left click with `flags` on a labelled button, through the HID tap
    /// (GPUI reads modifiers from the click itself; a popover trigger opens
    /// on a real mouse press, not on AXPress).
    static func clickFilesRow(_ name: String, flags: CGEventFlags, app: AXUIElement, pid: Int32,
                                      until deadline: ContinuousClock.Instant) async throws {
        let row = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline,
                                           activate: true)
        let point = try filesRowCenter(row, pid: pid)
        try postFilesPointer(.mouseMoved, at: point, flags: [])
        try await ContinuousClock().sleep(for: .milliseconds(60))
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  screenBounds(row.element).map({ $0.contains(point) }) == true else {
                throw ProbeError("the \(name) row moved or lost the foreground before the click")
            }
            try postFilesPointer(type, at: point, flags: flags)
            try await ContinuousClock().sleep(for: .milliseconds(40))
        }
        trace("posted a modified click on \(name)")
    }

    private static func filesRowCenter(_ row: (window: AXUIElement, element: AXUIElement),
                                       pid: Int32) throws -> CGPoint {
        guard ownedWindowIDs(pid: pid).count == 1, let area = screenBounds(row.element),
              let window = screenBounds(row.window) else {
            throw ProbeError("the Files row exposed no stable screen geometry")
        }
        let point = CGPoint(x: area.minX + min(area.width / 2, 80), y: area.midY)
        guard window.contains(point) else {
            throw ProbeError("the Files row is outside the owned window")
        }
        return point
    }

    private static func postFilesPointer(_ type: CGEventType, at location: CGPoint, flags: CGEventFlags) throws {
        try DisplayState().requireInputSession()
        guard let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                  mouseCursorPosition: location, mouseButton: .left) else {
            throw ProbeError("could not create a Files pointer event")
        }
        event.flags = flags
        event.setIntegerValueField(.mouseEventClickState, value: 1)
        event.post(tap: .cghidEventTap)
    }
}
