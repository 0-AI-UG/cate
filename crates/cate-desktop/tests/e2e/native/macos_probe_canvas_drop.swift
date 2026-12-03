import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

struct CanvasDropEvidence: Encodable {
    let canvasFileDropOpened: Bool
    let dropPoint: [Double]
    let openedFrame: [Double]
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    /// A file dragged from another application onto empty canvas is copied
    /// into the workspace's `.cate/tmp` and opens there in a Files panel
    /// showing its contents (legacy "Drop to open on canvas").
    static func verifyCanvasFileDrop(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(40))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let terminalIndicator = ProcessInfo.processInfo.environment["CATE_NATIVE_TERMINAL_IMAGE_INDICATOR"] == "1"
        do {
            try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("native-canvas-drop-start.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: [],
                windowID: ownedWindowIDs(pid: pid).first
            )
            throw error
        }
        if terminalIndicator {
            try await pressDesktopControl("Add Terminal", app: app, pid: pid, until: deadline, activate: true)
            if let spot = try? await desktopControl("Create new terminal at position 1", role: kAXButtonRole,
                                                    app: app, pid: pid, until: deadline, maximumWait: .seconds(3)) {
                try press(spot.element, until: deadline, name: "Create new terminal at position 1")
            }
        }
        let area = try await desktopControl("Drop files into workspace temporary folder", role: kAXGroupRole,
                                            app: app, pid: pid, until: deadline, activate: true)
        let tab = try await desktopControl("Fixture Canvas", role: kAXRadioButtonRole, app: app, pid: pid,
                                           until: deadline)
        guard let bounds = screenBounds(area.element), let tabBounds = screenBounds(tab.element),
              let window = screenBounds(area.window), let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the canvas did not expose its drop area and tab bounds")
        }
        // Fit leaves a margin around the nodes: the scene's top-left corner
        // is empty canvas.
        let destination: CGPoint
        if terminalIndicator {
            let terminal = try await desktopControl("Focus terminal", role: kAXButtonRole,
                                                    app: app, pid: pid, until: deadline)
            guard let body = screenBounds(terminal.element), body.width > 40, body.height > 40 else {
                throw ProbeError("the mounted terminal did not expose a native image drop region")
            }
            destination = CGPoint(x: body.midX, y: body.midY)
        } else {
            destination = CGPoint(x: bounds.minX + 12, y: tabBounds.maxY + 16)
        }
        let source = CGPoint(x: window.maxX - 42, y: window.minY + 64)
        guard bounds.contains(destination), window.contains(source),
              windowAt(destination) == windowID, windowAt(source) == windowID else {
            throw ProbeError("the canvas has no unobstructed drag path")
        }

        let transfer = report.appendingPathComponent("native-canvas-drop", isDirectory: true)
        try FileManager.default.createDirectory(at: transfer, withIntermediateDirectories: false)
        let name = terminalIndicator ? "terminal-indicator.png" : "canvas-drop.txt"
        let input = transfer.appendingPathComponent(name)
        let output = workspace.appendingPathComponent(".cate/tmp", isDirectory: true)
            .appendingPathComponent(name)
        let bytes: Data
        if terminalIndicator {
            guard let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jf2AAAAAASUVORK5CYII="),
                  NSImage(data: png) != nil else { throw ProbeError("the fixture PNG could not be decoded") }
            bytes = png
        } else {
            bytes = Data("CATECANVASDROP\n".utf8)
        }
        try bytes.write(to: input, options: .withoutOverwriting)
        defer { if terminalIndicator { try? FileManager.default.removeItem(at: transfer) } }
        guard !FileManager.default.fileExists(atPath: output.path) else {
            throw ProbeError("the canvas drop destination already exists")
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
        if terminalIndicator {
            guard fixture.isRunning, windowAt(destination) == windowID else {
                throw ProbeError("the image drag lost its owned terminal destination")
            }
            trace("the AppKit drag carried an image onto the owned Terminal")
            let indicator: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(3))),
                failure: "the mounted terminal did not expose Drop to paste path during the native image drag"
            ) {
                try unique(in: area.window, pid: pid, role: kAXStaticTextRole, label: "Drop to paste path")
            }
            guard let indicatorBounds = screenBounds(indicator), indicatorBounds.minX >= bounds.minX - 1 else {
                throw ProbeError("the native image drop indicator extends outside the Canvas")
            }
            try postDragEvent(.leftMouseUp, at: source)
            held = false
            return
        }
        try postDragEvent(.leftMouseUp, at: destination)
        held = false
        do {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(10))),
                                            failure: "the canvas drop did not copy the expected bytes") {
                guard let copied = try? Data(contentsOf: output), copied == bytes else { return nil }
                return true
            }
        } catch {
            let listing = (try? FileManager.default.contentsOfDirectory(atPath: workspace.path)) ?? []
            trace("canvas drop unconfirmed; workspace holds \(listing), drop at \(destination) in \(bounds), tab \(tabBounds)")
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("native-canvas-drop-unconfirmed.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: [], windowID: windowID
            )
            throw error
        }
        trace("the canvas drop copied exact bytes into .cate/tmp")
        fixture.terminate()
        // The copy opens in a new Files panel on the canvas, showing it.
        let opened: (window: AXUIElement, element: AXUIElement)
        do {
            opened = try await desktopControl("Canvas Files", role: kAXGroupRole, app: app, pid: pid,
                                              until: deadline, activate: true, maximumWait: .seconds(10))
            // Its tab is titled with the file name, like legacy.
            _ = try await desktopControl(name, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        } catch {
            try? await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("native-canvas-drop-unopened.png"),
                until: clock.now.advanced(by: .seconds(3)), desktop: true, expectedLabels: [], windowID: windowID
            )
            throw error
        }
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("native-canvas-drop.png"),
            until: min(deadline, clock.now.advanced(by: .seconds(8))), desktop: true,
            expectedLabels: ["CATECANVASDROP"], matchWords: true, windowID: windowID
        )
        let frame = screenBounds(opened.element) ?? .zero
        try MacOSWindowProbe.printJSON(CanvasDropEvidence(
            canvasFileDropOpened: true,
            dropPoint: [Double(destination.x), Double(destination.y)],
            openedFrame: [Double(frame.minX), Double(frame.minY), Double(frame.width), Double(frame.height)]
        ))
    }
}
