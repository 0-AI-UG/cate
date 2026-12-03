import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

// The probe launches this source in a separate process so AppKit owns the
// native cross-application drag and Cate receives the normal NSDraggingInfo.
@MainActor
final class FileDropSourceView: NSView, NSDraggingSource {
    let source: URL
    let report: URL
    private var began = false

    init(frame: CGRect, source: URL, report: URL) {
        self.source = source
        self.report = report
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = NSColor.systemBlue.cgColor
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {}

    override func mouseDragged(with event: NSEvent) {
        guard !began else { return }
        began = true
        let drag = NSDraggingItem(pasteboardWriter: source as NSURL)
        drag.setDraggingFrame(bounds, contents: nil)
        beginDraggingSession(with: [drag], event: event, source: self)
            .animatesToStartingPositionsOnCancelOrFail = false
        try? Data().write(to: report.appendingPathComponent("drag-began"), options: .atomic)
    }

    func draggingSession(_ session: NSDraggingSession,
                         sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        .copy
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint,
                         operation: NSDragOperation) {
        try? Data(String(operation.rawValue).utf8)
            .write(to: report.appendingPathComponent("drag-result"), options: .atomic)
    }

    static func run(source: URL, report: URL, center: CGPoint) throws {
        let app = NSApplication.shared
        guard app.setActivationPolicy(.accessory), let primary = NSScreen.screens.first else {
            throw ProbeError("the AppKit fixture could not open a drag source")
        }
        let frame = CGRect(x: center.x - 26, y: primary.frame.maxY - center.y - 26,
                           width: 52, height: 52)
        let window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered,
                              defer: false)
        window.contentView = FileDropSourceView(frame: CGRect(origin: .zero, size: frame.size),
                                                source: source, report: report)
        window.orderFrontRegardless()
        try Data(String(window.windowNumber).utf8)
            .write(to: report.appendingPathComponent("drag-ready"), options: .atomic)
        withExtendedLifetime(window) { app.run() }
    }
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyFileDrop(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(18))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("New File", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline, activate: true)
        let folder = "fixture-folder"
        let target = try await desktopControl(folder, role: kAXButtonRole, app: app,
                                              pid: pid, until: deadline)
        guard let rect = screenBounds(target.element), let window = screenBounds(target.window),
              let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the focused Files window did not expose owned directory row bounds")
        }
        let destination = CGPoint(x: rect.midX, y: rect.midY)
        let source = CGPoint(x: window.maxX - 42, y: window.minY + 64)
        guard window.contains(destination), window.contains(source),
              hypot(source.x - destination.x, source.y - destination.y) > 80,
              windowAt(destination) == windowID, windowAt(source) == windowID else {
            throw ProbeError("the owned Files window has no unobstructed drag path")
        }

        let transfer = report.appendingPathComponent("native-file-drop", isDirectory: true)
        try FileManager.default.createDirectory(at: transfer, withIntermediateDirectories: false)
        let name = "CATEOSDROPROW"
        let input = transfer.appendingPathComponent(name)
        let output = workspace.appendingPathComponent(folder, isDirectory: true)
            .appendingPathComponent(name)
        let parentOutput = workspace.appendingPathComponent(name)
        let receiptPath = transfer.appendingPathComponent("drag-result")
        let bytes = Data("CATEOSDROP\nGrüße\n".utf8)
        try bytes.write(to: input, options: .withoutOverwriting)
        guard !FileManager.default.fileExists(atPath: output.path) else {
            throw ProbeError("the private drop destination already exists")
        }

        let fixture = Process()
        fixture.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
        fixture.arguments = ["file-drop-source", input.path, transfer.path,
                             String(Double(source.x)), String(Double(source.y))]
        try fixture.run()
        defer { if fixture.isRunning { fixture.terminate() } }
        let sourceWindow: UInt32 = try await waitFor(until: deadline,
                                                    failure: "the AppKit drag source did not present an owned window") {
            guard fixture.isRunning,
                  let receipt = try? String(contentsOf: transfer.appendingPathComponent("drag-ready"), encoding: .utf8),
                  let id = UInt32(receipt), ownedWindowIDs(pid: fixture.processIdentifier) == [id],
                  windowAt(source) == id, windowAt(destination) == windowID else { return nil }
            return id
        }
        try postDragEvent(.leftMouseDown, at: source)
        var held = true
        defer { if held, windowAt(source) == sourceWindow { try? postDragEvent(.leftMouseUp, at: source) } }
        let begin = CGPoint(x: source.x - 8, y: source.y)
        try postDragEvent(.leftMouseDragged, at: begin)
        let _: Bool = try await waitFor(until: deadline, failure: "the source did not start an AppKit dragging session") {
            FileManager.default.fileExists(atPath: transfer.appendingPathComponent("drag-began").path) ? true : nil
        }
        for step in 1...12 {
            let fraction = CGFloat(step) / 12
            let point = CGPoint(x: begin.x + (destination.x - begin.x) * fraction,
                                y: begin.y + (destination.y - begin.y) * fraction)
            try postDragEvent(.leftMouseDragged, at: point)
            try await clock.sleep(for: .milliseconds(24))
        }
        guard windowAt(destination) == windowID, screenBounds(target.element) == rect else {
            throw ProbeError("the Files drop target changed during the native drag")
        }
        try postDragEvent(.leftMouseUp, at: destination)
        held = false
        if let answer = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_FILE_DROP_CONFIRMATION"] {
            guard ["Copy", "Cancel"].contains(answer) else {
                throw ProbeError("unknown Files confirmation fixture answer")
            }
            let confirmation: AXUIElement = try await waitFor(
                until: deadline, failure: "the mounted Files drop did not offer Copy and Cancel"
            ) {
                if FileManager.default.fileExists(atPath: output.path)
                    || FileManager.default.fileExists(atPath: parentOutput.path) {
                    throw ProbeError("the mounted Files pane copied the dropped file before confirmation")
                }
                guard let window = focusedWindow(app, pid: pid),
                      let copy = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Copy"),
                      let cancel = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Cancel")
                else { return nil }
                return answer == "Copy" ? copy : cancel
            }
            try press(confirmation, until: deadline, name: answer)
            if answer == "Cancel" {
                try await clock.sleep(for: .milliseconds(500))
                guard !FileManager.default.fileExists(atPath: output.path),
                      !FileManager.default.fileExists(atPath: parentOutput.path),
                      try Data(contentsOf: input) == bytes else {
                    throw ProbeError("the cancelled native Files drop changed the workspace or source")
                }
                try MacOSWindowProbe.printJSON(["nativeFileDropCancelled": true])
                return
            }
        }
        do {
            let _: Bool = try await waitFor(until: deadline, failure: "the native drop did not copy the expected bytes") {
                guard let receipt = try? String(contentsOf: receiptPath, encoding: .utf8),
                      UInt(receipt) == NSDragOperation.copy.rawValue,
                      let copied = try? Data(contentsOf: output), copied == bytes,
                      try Data(contentsOf: input) == bytes else { return nil }
                return true
            }
        } catch {
            let evidence: [String: Any] = [
                "appKitOperation": (try? String(contentsOf: receiptPath, encoding: .utf8)) ?? "unavailable",
                "sourceBytesMatch": (try? Data(contentsOf: input)) == bytes,
                "targetExists": FileManager.default.fileExists(atPath: output.path),
                "targetBytesMatch": (try? Data(contentsOf: output)) == bytes,
                "parentExists": FileManager.default.fileExists(atPath: parentOutput.path),
                "parentBytesMatch": (try? Data(contentsOf: parentOutput)) == bytes,
            ]
            if let data = try? JSONSerialization.data(withJSONObject: evidence, options: .sortedKeys) {
                try? data.write(to: transfer.appendingPathComponent("unconfirmed-import.json"), options: .atomic)
            }
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("native-drop-unconfirmed.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: [], windowID: windowID
            )
            throw error
        }
        trace("the native drop copied exact bytes to the selected directory row")
        fixture.terminate()
        _ = try await desktopControl("Imported 1 file.", role: kAXStaticTextRole,
                                     app: app, pid: pid, until: deadline, activate: true)
        // The copy can complete before the root listing has been refreshed.
        _ = try await desktopControl("New File", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline, activate: true)
        try await pressDesktopControl(folder, app: app, pid: pid, until: deadline, activate: true)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("native-drop-listed.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(6))), desktop: true,
            expectedLabels: [folder, name], matchWords: true, windowID: windowID
        )
        guard !FileManager.default.fileExists(atPath: parentOutput.path) else {
            throw ProbeError("the directory row drop also copied into the parent folder")
        }
        try MacOSWindowProbe.printJSON(["nativeFileDropCopied": true])
    }

    static func windowAt(_ location: CGPoint) -> UInt32? {
        let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
            as? [[String: Any]] ?? []
        return windows.first { window in
            guard window[kCGWindowLayer as String] as? Int == 0,
                  let dictionary = window[kCGWindowBounds as String] as? [String: Any],
                  let rect = CGRect(dictionaryRepresentation: dictionary as CFDictionary) else { return false }
            return rect.contains(location)
        }?[kCGWindowNumber as String] as? UInt32
    }

    static func postDragEvent(_ type: CGEventType, at location: CGPoint) throws {
        try DisplayState().requireInputSession()
        guard let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                  mouseCursorPosition: location, mouseButton: .left) else {
            throw ProbeError("could not create a native fixture mouse event")
        }
        event.flags = []
        event.setIntegerValueField(.mouseEventClickState, value: 1)
        event.post(tap: .cghidEventTap)
    }
}
