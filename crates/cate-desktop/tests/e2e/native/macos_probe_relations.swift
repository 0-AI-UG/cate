import AppKit
import ApplicationServices
import Foundation
import simd

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyRelationContextChip(pid: Int32, report: URL, mode: String) async throws {
        guard ["once", "off"].contains(mode) else { throw ProbeError("unknown fixture context mode") }
        let deadline = ContinuousClock().now.advanced(by: .seconds(23))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Fixture Context Docs", role: kAXRadioButtonRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        // The fixture verifies the running agent and its terminal before opening the window.
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("context-agent-live.png"),
                                           until: deadline, desktop: true, expectedLabels: [])
        let name = "1 connected panels, " + (mode == "once" ? "next message" : "off")
        try await hoverDesktopControl("Hide Sidebar", app: app, pid: pid, until: deadline)
        let chip = try await desktopControl(name, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first, let frame = screenBounds(chip.window),
              let initial = screenBounds(chip.element), frame.contains(initial), !initial.isEmpty else {
            throw ProbeError("the connected context button did not have bounds in the owned window")
        }

        func capture(_ state: String, bounds: CGRect, label: String?, absent: [String] = []) async throws {
            let crop = bounds.insetBy(dx: -4, dy: -4).intersection(frame)
            let region = CGRect(x: (crop.minX - frame.minX) / frame.width,
                                y: (frame.maxY - crop.maxY) / frame.height,
                                width: crop.width / frame.width, height: crop.height / frame.height)
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("context-\(state).png"),
                                               until: deadline, desktop: true,
                                               expectedLabels: label.map { ["1", "panel", $0] } ?? [],
                                               matchWords: true, textRegion: region,
                                               windowID: windowID, absentLabels: absent)
        }

        if mode == "once" {
            try await capture("armed", bounds: initial, label: "Next")
            return
        }

        try await capture("off-collapsed", bounds: initial, label: nil, absent: ["Off"])
        try await hoverDesktopControl(name, app: app, pid: pid, until: deadline)
        let expanded: CGRect = try await waitFor(until: deadline, failure: "hover did not expand the Off context chip") {
            guard let current = try unique(in: chip.window, pid: pid, role: kAXButtonRole, label: name),
                  let bounds = screenBounds(current), frame.contains(bounds),
                  bounds.width > initial.width + 20 else { return nil }
            return bounds
        }
        try await capture("off-hovered", bounds: expanded, label: "Off")
        try await hoverDesktopControl("Hide Sidebar", app: app, pid: pid, until: deadline)
        let settled: CGRect = try await waitFor(until: deadline, failure: "the Off chip stayed expanded after hover left") {
            guard let current = try unique(in: chip.window, pid: pid, role: kAXButtonRole, label: name),
                  let bounds = screenBounds(current), abs(bounds.width - initial.width) < 1 else { return nil }
            return bounds
        }
        try await capture("off-restored", bounds: settled, label: nil, absent: ["Off"])
    }

    static func verifyRelations(pid: Int32) async throws {
        if ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_FLOW_COLORS"] == "1" {
            try await verifyRelationCurvesAreNeutral(pid: pid)
            return
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(65))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        func visible(_ name: String, role: String = kAXButtonRole) async throws {
            _ = try await desktopControl(name, role: role, app: app, pid: pid, until: deadline, activate: true)
        }

        func terminalTabs(in window: AXUIElement) throws -> Int {
            var pending = [window]
            var visited: [AXUIElement] = []
            var count = 0
            while let element = pending.popLast() {
                guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
                guard visited.count < 2048 else { throw ProbeError("the relation Canvas AX tree exceeded its bound") }
                visited.append(element)
                if attribute(element, kAXRoleAttribute) as? String == kAXRadioButtonRole,
                   hasLabel(element, "Terminal") {
                    count += 1
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return count
        }

        // Shift-Command-M toggles the minimap both ways, like legacy.
        let m = try layoutKeyCode(for: "m")
        try await visible("Show minimap")
        try await pressShortcut(m, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await visible("Hide minimap")
        try await pressShortcut(m, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await visible("Show minimap")

        // A right click on empty canvas offers legacy's "New …" entries and
        // places the pick there. Empty canvas sits just above the toolbar.
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        guard let bar = screenBounds(toolbar.element), let area = screenBounds(toolbar.window),
              let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the Canvas toolbar exposed no bounds")
        }
        let originalTerminalCount = try terminalTabs(in: toolbar.window)
        let point = CGPoint(x: bar.minX + 8, y: bar.minY - 40)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var hit: AXUIElement?
        guard area.contains(point),
              AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true,
              CGWarpMouseCursorPosition(point) == .success else {
            throw ProbeError("the empty Canvas point was not inside the owned window")
        }
        for type in [CGEventType.rightMouseDown, .rightMouseUp] {
            try DisplayState().requireInputSession()
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                      mouseButton: .right) else {
                throw ProbeError("could not create the Canvas right click")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
            try await Task.sleep(for: .milliseconds(60))
        }
        _ = CGWarpMouseCursorPosition(previous)
        let newTerminal = try await desktopControl("New Terminal", role: kAXMenuItemRole, app: app, pid: pid,
                                                   until: deadline)
        try press(newTerminal.element, until: deadline, name: "New Terminal")
        let _: Bool = try await waitFor(until: deadline, failure: "the Canvas menu did not create a terminal") {
            try DisplayState().requireInputSession()
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, toolbar.window) else { return nil }
            return try terminalTabs(in: window) == originalTerminalCount + 1 ? true : nil
        }
        try MacOSWindowProbe.printJSON([
            "toggledMinimapByShortcut": true, "createdTerminalFromCanvasMenu": true,
        ])
    }

    private static func verifyRelationCurvesAreNeutral(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first, let window = focusedWindow(app, pid: pid) else {
            throw ProbeError("the flow fixture needs a single owned Canvas window")
        }

        // Each connection carries one midpoint control and no label. The seed
        // draws two along the top row and two downward from it.
        func midpoints() throws -> [(center: CGPoint, forward: CGPoint)]? {
            var pending = [window]
            var visited = 0
            var found: [CGRect] = []
            while let element = pending.popLast() {
                guard owns(element, pid: pid) else { continue }
                visited += 1
                guard visited <= 2048 else { throw ProbeError("the relation Canvas AX tree exceeded its bound") }
                if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                   hasLabel(element, "Remove connection"), let bounds = screenBounds(element) {
                    found.append(bounds)
                }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            guard found.count == 4 else { return nil }
            let rows = found.sorted { $0.midY < $1.midY }
            let top = rows.prefix(2).sorted { $0.midX < $1.midX }
            let bottom = rows.suffix(2).sorted { $0.midX < $1.midX }
            // Sender to Browser, Browser to receiver, receiver down to Editor
            // and alternate up to Browser.
            return [(top[0], CGPoint(x: 1, y: 0)), (top[1], CGPoint(x: 1, y: 0)),
                    (bottom[1], CGPoint(x: 0, y: 1)), (bottom[0], CGPoint(x: 0, y: -1))]
                .map { (CGPoint(x: $0.0.midX, y: $0.0.midY), $0.1) }
        }
        func color(in bitmap: NSBitmapImageRep, frame: CGRect, point: CGPoint) -> SIMD3<Double>? {
            let x = Int(((point.x - frame.minX) * CGFloat(bitmap.pixelsWide) / frame.width).rounded())
            let y = Int(((point.y - frame.minY) * CGFloat(bitmap.pixelsHigh) / frame.height).rounded())
            guard x >= 0, x < bitmap.pixelsWide, y >= 0, y < bitmap.pixelsHigh,
                  let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return nil }
            return SIMD3(Double(color.redComponent), Double(color.greenComponent), Double(color.blueComponent))
        }

        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        var strokes: [SIMD3<Double>] = []
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("relation-curves.png"),
            emitSummary: false, until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
            desktop: true, expectedLabels: [], windowID: windowID,
            pixelWitness: { image, frame in
                guard let paths = try midpoints() else { return false }
                let bitmap = NSBitmapImageRep(cgImage: image)
                var measured: [SIMD3<Double>] = []
                for path in paths {
                    let side = CGPoint(x: -path.forward.y, y: path.forward.x)
                    // Sample the exposed curve upstream of the midpoint control
                    // and the Canvas on either side of it.
                    let x = path.center.x - 20 * path.forward.x
                    let y = path.center.y - 20 * path.forward.y
                    let samples = (-7...7).compactMap { offset in
                        color(in: bitmap, frame: frame, point: CGPoint(x: x + CGFloat(offset) * side.x,
                                                                       y: y + CGFloat(offset) * side.y))
                    }
                    guard samples.count == 15 else { return false }
                    let backdrop = (samples[0] + samples[14]) / 2
                    let peak = samples[3...11].max { distance($0, backdrop) < distance($1, backdrop) }!
                    guard distance(peak, backdrop) > 0.06 else { return false }
                    measured.append(peak)
                }
                strokes = measured
                return true
            })
        guard strokes.count == 4, strokes.allSatisfy({ distance($0, strokes[0]) < 0.10 }) else {
            throw ProbeError("the connections did not share one neutral stroke: \(strokes)")
        }
        try MacOSWindowProbe.printJSON(["connectionsShareOneStroke": true])
    }
}
