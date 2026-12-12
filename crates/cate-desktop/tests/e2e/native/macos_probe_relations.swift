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
        if ProcessInfo.processInfo.environment["CATE_NATIVE_HIDE_DECLARED_RELATIONS"] == "1" {
            try await verifyDisabledRelationsHideConnections(pid: pid)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_FLOW_COLORS"] == "1" {
            try await verifyRelationCurvesAreNeutral(pid: pid)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_BROWSER_LAYER"] == "1" {
            try await verifyConnectionMenuAboveBrowser(pid: pid)
            return
        }
        if let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_HANDLE_CASE"] {
            try await verifyRelationHandles(pid: pid, mode: mode)
            return
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(65))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        func visible(_ name: String, role: String = kAXButtonRole) async throws {
            _ = try await desktopControl(name, role: role, app: app, pid: pid, until: deadline, activate: true)
        }

        func waitForConnection(_ shown: Bool) async throws {
            let canvas = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app,
                                                  pid: pid, until: deadline, activate: true)
            let _: Bool = try await waitFor(until: deadline, failure: shown
                ? "the canvas did not show the connection" : "the canvas still shows the connection") {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, canvas.window) else { return nil }
                let control = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Connection options")
                return (control != nil) == shown ? true : nil
            }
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

        // Relations join panels that take part in them, so the Surfaces
        // become a Terminal and a Browser first.
        try await chooseRelationSurface("Left", kind: "Terminal", app: app, pid: pid, until: deadline)
        try await chooseRelationSurface("Right", kind: "Browser", app: app, pid: pid, until: deadline)
        try await pressLeftRelationGrip(app: app, pid: pid, until: deadline)
        let target = try await desktopControl("Browser", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        try press(target.element, until: deadline, name: "Browser connection target")
        try await waitForConnection(true)

        // A pair connected either way is not offered again.
        try await pressLeftRelationGrip(app: app, pid: pid, until: deadline)
        try await visible("No panels available to connect", role: kAXMenuItemRole)
        try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline) // Escape
        try await verifyMidpointBend(app: app, pid: pid, until: deadline)

        try await pressDesktopControl("Connection options", app: app, pid: pid, until: deadline, activate: true)
        let remove = try await desktopControl("Remove connection", role: kAXMenuItemRole, app: app, pid: pid,
                                              until: deadline)
        try press(remove.element, until: deadline, name: "Remove connection")
        try await waitForConnection(false)
        // Command-Z and Shift-Command-Z reach layout history on the focused
        // canvas. Z sits on another key in layouts such as QWERTZ.
        let z = try layoutKeyCode(for: "z")
        try await pressShortcut(z, app: app, pid: pid, until: deadline)
        try await waitForConnection(true)
        try await pressShortcut(z, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await waitForConnection(false)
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
        // The left relation endpoint already has a Terminal tab.
        let _: Bool = try await waitFor(until: deadline, failure: "the Canvas menu did not create a terminal") {
            try DisplayState().requireInputSession()
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, toolbar.window) else { return nil }
            return try terminalTabs(in: window) == originalTerminalCount + 1 ? true : nil
        }
        try MacOSWindowProbe.printJSON([
            "createdConnection": true, "refusedDuplicatePair": true, "undidAndRedidRemoval": true,
            "bentConnectionInOneEdit": true, "toggledMinimapByShortcut": true,
            "createdTerminalFromCanvasMenu": true,
        ])
    }

    private static func verifyMidpointBend(app: AXUIElement, pid: Int32,
                                           until deadline: ContinuousClock.Instant) async throws {
        struct FixtureEngine: Decodable { let socket: String }
        struct Snapshot: Decodable {
            struct Document: Decodable {
                struct Edge: Decodable {
                    struct Point: Decodable { let x: Double; let y: Double }
                    let from: String
                    let to: String
                    let waypoint: Point?
                }
                let relations: [String: Edge]
            }
            let sequence: UInt64
            let document: Document
        }
        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        let ready = try JSONDecoder().decode(FixtureEngine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent()
            .appendingPathComponent("document.json")
        func snapshot() throws -> Snapshot {
            try JSONDecoder().decode(Snapshot.self, from: Data(contentsOf: documentURL))
        }
        let before: Snapshot = try await waitFor(until: deadline, failure: "the relation was not saved before bending") {
            let value = try snapshot()
            return value.document.relations.count == 1 ? value : nil
        }
        guard let (relationID, relation) = before.document.relations.first, relation.waypoint == nil else {
            throw ProbeError("the connection fixture did not start with one natural midpoint")
        }
        let label = "Connection options"
        let control = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        guard let bounds = screenBounds(control.element), let window = screenBounds(control.window),
              let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the relation midpoint did not expose a pointer target")
        }
        let start = CGPoint(x: bounds.midX, y: bounds.midY)
        let direction: CGFloat = start.y - window.minY > 115 ? -1 : 1
        let destination = CGPoint(x: start.x, y: start.y + direction * 48)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        func post(_ type: CGEventType, at point: CGPoint) throws {
            try DisplayState().requireInputSession()
            var hit: AXUIElement?
            guard CGPreflightPostEventAccess(), window.contains(point),
                  focusedWindow(app, pid: pid).map({ CFEqual($0, control.window) }) == true,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  let hit, owns(hit, pid: pid), type != .leftMouseDown || hasLabel(hit, label),
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: point, mouseButton: .left) else {
                throw ProbeError("the bend pointer left the owned Canvas or missed the midpoint")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
        }
        guard CGWarpMouseCursorPosition(start) == .success else {
            throw ProbeError("could not move the pointer to the midpoint")
        }
        var pointer = start
        var held = false
        defer {
            if CGEvent(source: nil).map({ hypot($0.location.x - pointer.x, $0.location.y - pointer.y) < 3 }) == true {
                if held { try? post(.leftMouseUp, at: pointer) }
                _ = CGWarpMouseCursorPosition(previous)
            }
        }
        try post(.mouseMoved, at: start)
        try await Task.sleep(for: .milliseconds(50))
        try post(.leftMouseDown, at: start)
        held = true
        for step in 1...4 {
            pointer = CGPoint(x: start.x, y: start.y + direction * CGFloat(step * 12))
            try post(.leftMouseDragged, at: pointer)
            try await Task.sleep(for: .milliseconds(35))
        }
        func midpointFollowsPointer() throws -> Bool {
            guard let element = try unique(in: control.window, pid: pid, role: kAXButtonRole, label: label),
                  let bounds = screenBounds(element) else { return false }
            return hypot(bounds.midX - destination.x, bounds.midY - destination.y) < 3
        }
        let previewDeadline = min(deadline, ContinuousClock().now.advanced(by: .seconds(4)))
        let _: Bool = try await waitFor(until: previewDeadline, failure: "the held connection did not preview its new midpoint") {
            try midpointFollowsPointer() ? true : nil
        }
        guard try snapshot().sequence == before.sequence else {
            throw ProbeError("the relation preview wrote to the workspace before pointer release")
        }
        try post(.leftMouseUp, at: destination)
        held = false
        let _: Bool = try await waitFor(until: deadline, failure: "release did not save exactly one bend at the moved midpoint") {
            let after = try snapshot()
            guard after.sequence == before.sequence + 1, after.document.relations.count == 1,
                  let edge = after.document.relations[relationID], edge.from == relation.from, edge.to == relation.to,
                  let waypoint = edge.waypoint, waypoint.x.isFinite, waypoint.y.isFinite else { return nil }
            return try midpointFollowsPointer() ? true : nil
        }
    }

    private static func verifyDisabledRelationsHideConnections(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await pressShortcut(18, app: app, pid: pid, until: deadline)
        let names = ["Flow sender", "Flow Browser", "Flow receiver", "Flow alternate", "Flow Editor"]
        for name in names {
            _ = try await desktopControl(name, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        }
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first, let window = focusedWindow(app, pid: pid) else {
            throw ProbeError("the flow fixture needs a single owned Canvas window")
        }
        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        try await MacOSWindowProbe.capture(pid: pid,
            to: report.appendingPathComponent("disabled-relations.png"), emitSummary: false,
            until: deadline, desktop: true, expectedLabels: names, windowID: windowID)
        guard try unique(in: window, pid: pid, role: kAXButtonRole, label: "Connection options") == nil else {
            throw ProbeError("disabled workspace relations still expose a mounted connection control")
        }
        try MacOSWindowProbe.printJSON(["mountedConnectionControlsAreHidden": true])
    }

    private static func verifyRelationCurvesAreNeutral(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await pressShortcut(18, app: app, pid: pid, until: deadline) // Command-1, Zoom to Fit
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
                   hasLabel(element, "Connection options"), let bounds = screenBounds(element) {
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
        let paths: [(center: CGPoint, forward: CGPoint)] = try await waitFor(
            until: deadline, failure: "the flow fixture did not show four connection controls") { try midpoints() }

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

    /// Presses the left node's relation grip, which lists the panels it can
    /// connect to.
    private static func pressLeftRelationGrip(app: AXUIElement, pid: Int32,
                                              until deadline: ContinuousClock.Instant) async throws {
        let canvas = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                              until: deadline, activate: true)
        var pending = [canvas.window]
        var visited = 0
        var grips: [(element: AXUIElement, bounds: CGRect)] = []
        while let element = pending.popLast() {
            guard owns(element, pid: pid) else { continue }
            visited += 1
            guard visited <= 2048 else { throw ProbeError("the relation Canvas AX tree exceeded its bound") }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
               hasLabel(element, "Relation Grip"), let bounds = screenBounds(element), !bounds.isEmpty {
                grips.append((element, bounds))
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        guard let grip = grips.min(by: { $0.bounds.midX < $1.bounds.midX }) else {
            throw ProbeError("the owned Canvas has no visible relation grip")
        }
        try press(grip.element, until: deadline, name: "Relation Grip for the left node")
    }

    private static func chooseRelationSurface(_ side: String, kind: String, app: AXUIElement, pid: Int32,
                                              until deadline: ContinuousClock.Instant) async throws {
        let surface = try await desktopControl("\(side) Fixture Panel", role: kAXRadioButtonRole, app: app,
                                               pid: pid, until: deadline, activate: true)
        guard let tab = screenBounds(surface.element) else {
            throw ProbeError("the \(side) fixture Surface did not provide its bounds")
        }
        // The two Surfaces offer identically named creation controls. Resolve
        // the intended node using the midpoint between their tab labels.
        let sibling = try unique(in: surface.window, pid: pid, role: kAXRadioButtonRole,
                                 label: "\(side == "Right" ? "Left" : "Right") Fixture Panel")
        let boundary = sibling.flatMap(screenBounds).map { (tab.midX + $0.midX) / 2 } ?? tab.minX
        var pending = [surface.window]
        var visited = 0
        var candidates: [AXUIElement] = []
        while let element = pending.popLast() {
            guard owns(element, pid: pid) else { continue }
            visited += 1
            guard visited <= 2048 else { throw ProbeError("the relation Surface AX tree exceeded its bound") }
            if hasLabel(element, kind), attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
               let control = screenBounds(element), (control.midX > boundary) == (side == "Right") {
                candidates.append(element)
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        guard candidates.count == 1, let selected = candidates.first else {
            throw ProbeError("the seeded \(side) Surface did not offer exactly one \(kind)")
        }
        try press(selected, until: deadline, name: "\(kind) in the \(side) Surface")
        _ = try await desktopControl(kind, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
    }

    private static func verifyConnectionMenuAboveBrowser(pid: Int32) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(64))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let origin = try await startRelationLayerPage(until: min(deadline, clock.now.advanced(by: .seconds(4))))
        defer { origin.stop() }
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        let window = toolbar.window
        let control = "Connection options"
        let item = "Remove connection"
        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        guard let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the relation Browser fixture has no owned Canvas window")
        }
        func bounds(_ name: String, role: String = kAXButtonRole) async throws -> CGRect {
            let found = try await desktopControl(name, role: role, app: app, pid: pid, until: deadline)
            guard CFEqual(found.window, window), let frame = screenBounds(found.element), !frame.isEmpty else {
                throw ProbeError("the owned Canvas has no bounds for \(name)")
            }
            return frame
        }
        func hit(_ target: CGPoint) throws -> AXUIElement {
            let system = AXUIElementCreateSystemWide()
            try DisplayState().requireInputSession()
            try boundMessaging(system)
            var result: AXUIElement?
            guard AXUIElementCopyElementAtPosition(system, Float(target.x), Float(target.y), &result) == .success,
                  let result, owns(result, pid: pid) else {
                throw ProbeError("the connection menu check did not reach the owned window")
            }
            return result
        }
        // The menu opens where the pointer clicks the midpoint control.
        func openMenu() async throws -> CGRect {
            let button = try await bounds(control)
            let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                                  page: button)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                             page: button, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
            return try await bounds(item, role: kAXMenuItemRole)
        }
        func closeMenu() async throws {
            try await pressShortcut(53, flags: [], app: app, pid: pid, until: deadline) // Escape
            let _: Bool = try await waitFor(until: deadline, failure: "Escape did not close the connection menu") {
                try unique(in: window, pid: pid, role: kAXMenuItemRole, label: item) == nil ? true : nil
            }
        }

        try await chooseRelationSurface("Left", kind: "Terminal", app: app, pid: pid, until: deadline)
        try await chooseRelationSurface("Right", kind: "Browser", app: app, pid: pid, until: deadline)
        try await openBrowserAddress(origin.address, from: "", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("relation-browser-before.png"),
            emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(15))), desktop: true,
            expectedLabels: [origin.title], windowID: windowID)

        try await pressLeftRelationGrip(app: app, pid: pid, until: deadline)
        let target = try await desktopControl("Browser", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        try press(target.element, until: deadline, name: "Browser connection target")
        let canvasControl = try await bounds(control)
        let menuItem = try await openMenu()
        try await closeMenu()
        // The menu row runs from the midpoint into the Browser on the right.
        let overlap = CGPoint(x: menuItem.maxX - 8, y: menuItem.midY)
        let pageBounds = try await bounds("Browser page", role: kAXGroupRole)
        let browserHit = try hit(overlap)
        guard pageBounds.insetBy(dx: 4, dy: 4).contains(overlap), !hasLabel(browserHit, item) else {
            throw ProbeError("the pre-menu pointer witness was not inside only the persistent Browser page")
        }
        _ = try await openMenu()
        let openedControl = try await bounds(control)
        guard abs(canvasControl.midX - openedControl.midX) < 1, abs(canvasControl.midY - openedControl.midY) < 1,
              hasLabel(try hit(overlap), item) else {
            throw ProbeError("the connection menu did not take hit testing above the Browser while keeping its control in place")
        }
        try await closeMenu()
        let dismissedControl = try await bounds(control)
        guard abs(canvasControl.midX - dismissedControl.midX) < 1, abs(canvasControl.midY - dismissedControl.midY) < 1,
              CFEqual(try hit(overlap), browserHit) else {
            throw ProbeError("dismissing the connection menu did not restore the Browser hit target and Canvas control")
        }
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: origin.address)
        try MacOSWindowProbe.printJSON([
            "connectionMenuAboveBrowser": true, "connectionControlKeptCanvasPosition": true,
        ])
    }

    private static func verifyRelationHandles(pid: Int32, mode: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(36))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let canvas = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app,
                                               pid: pid, until: deadline, activate: true)
        let left = try await desktopControl("Left Fixture Panel", role: kAXRadioButtonRole,
                                             app: app, pid: pid, until: deadline)
        let right = try await desktopControl("Right Fixture Panel", role: kAXRadioButtonRole,
                                              app: app, pid: pid, until: deadline)
        guard CFEqual(left.window, canvas.window), CFEqual(right.window, canvas.window),
              let leftTab = screenBounds(left.element), let rightTab = screenBounds(right.element),
              leftTab.minX < rightTab.minX else { throw ProbeError("the two seeded relation nodes were not visible") }
        func controls(_ name: String) throws -> [AXUIElement] {
            var pending = [canvas.window]
            var visited: [AXUIElement] = []
            var result: [AXUIElement] = []
            while let element = pending.popLast() {
                guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
                guard visited.count < 2048 else { throw ProbeError("the relation Accessibility tree exceeded its budget") }
                visited.append(element)
                if hasLabel(element, name), screenBounds(element)?.isEmpty == false { result.append(element) }
                pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
            }
            return result
        }
        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        let initialGrips = try controls("Relation Grip")
        if mode == "focused-grip" {
            let at = CGPoint(x: leftTab.midX, y: leftTab.midY)
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            try DisplayState().requireInputSession()
            var hit: AXUIElement?
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  CGPreflightPostEventAccess(),
                  AXUIElementCopyElementAtPosition(system, Float(at.x), Float(at.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  let prior = CGEvent(source: nil)?.location,
                  CGWarpMouseCursorPosition(at) == .success else {
                throw ProbeError("the left fixture tab had no owned pointer target")
            }
            defer { _ = CGWarpMouseCursorPosition(prior) }
            for kind in [CGEventType.leftMouseDown, .leftMouseUp] {
                guard let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                          mouseCursorPosition: at, mouseButton: .left) else {
                    throw ProbeError("the left fixture tab did not receive a native click")
                }
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.post(tap: .cghidEventTap)
            }
            var owner = left.element
            var sourceGrip: AXUIElement?
            for _ in 0..<8 {
                guard let parent = ownedElement(owner, kAXParentAttribute, pid: pid) else { break }
                if let grip = try unique(in: parent, pid: pid, role: kAXButtonRole, label: "Relation Grip") {
                    sourceGrip = grip
                    break
                }
                owner = parent
            }
            guard let sourceGrip else { throw ProbeError("the focused node showed no relation grip in its own tab bar") }
            try press(sourceGrip, until: deadline, name: "Relation Grip for Left Fixture Panel")
            // Surfaces take no part in relations, so the menu offers no target.
            _ = try await desktopControl("No panels available to connect", role: kAXMenuItemRole,
                                         app: app, pid: pid, until: deadline)
            try MacOSWindowProbe.printJSON(["focusedLeftNodeRelationGrip": true])
            return
        }
        if mode == "ports" {
            guard initialGrips.count == 8 else {
                try? await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("relation-grips.png"),
                                                   emitSummary: false, desktop: true, expectedLabels: [])
                throw ProbeError("the mounted Canvas exposes \(initialGrips.count) relation grips for two nodes instead of four per node")
            }
            try MacOSWindowProbe.printJSON(["fourRelationPortsPerNode": true])
            return
        }

        guard !initialGrips.isEmpty else {
            throw ProbeError("the owned Canvas has no visible source relation grip")
        }
        struct FixtureEngine: Decodable { let socket: String }
        struct RelationSnapshot: Decodable {
            struct Panel: Decodable { let kind: String; let title: String }
            struct Edge: Decodable {
                let from: String; let to: String
                let fromSide: String?; let toSide: String?
            }
            struct Document: Decodable { let panels: [String: Panel]; let relations: [String: Edge] }
            let document: Document
        }
        let ready = try JSONDecoder().decode(FixtureEngine.self,
            from: Data(contentsOf: report.appendingPathComponent("engine-ready.json")))
        let documentURL = URL(fileURLWithPath: ready.socket).deletingLastPathComponent()
            .appendingPathComponent("document.json")
        func snapshot() throws -> RelationSnapshot.Document {
            try JSONDecoder().decode(RelationSnapshot.self, from: Data(contentsOf: documentURL)).document
        }
        var browserPanel: String?
        let destination: CGPoint
        if mode == "browser" {
            let browserChoice = try controls("Browser").filter { element in
                attribute(element, kAXRoleAttribute) as? String == kAXButtonRole
                    && (screenBounds(element)?.midX ?? 0) > rightTab.minX
            }
            guard browserChoice.count == 1 else { throw ProbeError("the right Surface did not offer Browser") }
            try press(browserChoice[0], until: deadline, name: "Browser in the right Surface")
            let browser = try await desktopControl("Browser start page", role: kAXGroupRole, app: app,
                                                    pid: pid, until: deadline)
            guard let bounds = screenBounds(browser.element), CFEqual(browser.window, canvas.window) else {
                throw ProbeError("the right Browser did not mount in the owned Canvas")
            }
            browserPanel = try await waitFor(until: deadline, failure: "the right Browser was not durably placed") {
                try snapshot().panels.first(where: { $0.value.kind == "browser" })?.key
            }
            destination = CGPoint(x: bounds.minX + 8, y: bounds.midY)
        } else {
            guard mode == "empty", let toolbar = screenBounds(canvas.element) else {
                throw ProbeError("the relation probe has no empty Canvas destination")
            }
            destination = CGPoint(x: toolbar.minX + 8, y: toolbar.minY - 40)
        }

        let grips = try controls("Relation Grip")
        guard let source = grips.compactMap(screenBounds).min(by: { $0.midX < $1.midX }),
              let windowBounds = screenBounds(canvas.window), let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the source relation grip did not expose a visible position")
        }
        let start = CGPoint(x: source.midX, y: source.midY)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        func post(_ type: CGEventType, point: CGPoint) throws {
            try DisplayState().requireInputSession()
            var hit: AXUIElement?
            guard CGPreflightPostEventAccess(), windowBounds.contains(point),
                  focusedWindow(app, pid: pid).map({ CFEqual($0, canvas.window) }) == true,
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: point, mouseButton: .left) else {
                throw ProbeError("the relation pointer left its owned Canvas window")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
        }
        guard CGWarpMouseCursorPosition(start) == .success else {
            throw ProbeError("the pointer could not move onto the source grip")
        }
        var pointer = start
        var held = false
        defer {
            if CGEvent(source: nil).map({ hypot($0.location.x - pointer.x, $0.location.y - pointer.y) < 3 }) == true {
                if held { try? post(.leftMouseUp, point: pointer) }
                _ = CGWarpMouseCursorPosition(previous)
            }
        }
        let before = try snapshot()
        try post(.mouseMoved, point: start)
        try await clock.sleep(for: .milliseconds(50))
        try post(.leftMouseDown, point: start)
        held = true
        for step in 1...8 {
            let fraction = CGFloat(step) / 8
            pointer = CGPoint(x: start.x + (destination.x - start.x) * fraction,
                              y: start.y + (destination.y - start.y) * fraction)
            try post(.leftMouseDragged, point: pointer)
            try await clock.sleep(for: .milliseconds(35))
        }
        try post(.leftMouseUp, point: destination)
        held = false
        trace("dragged the mounted native Relation Grip onto the \(mode) target")

        if let browserPanel {
            let relation: RelationSnapshot.Edge = try await waitFor(until: deadline, failure: "the Browser grip drop did not save its one connection") {
                let after = try snapshot()
                return after.relations.count == before.relations.count + 1
                    ? after.relations.values.first(where: { $0.from == "left" && $0.to == browserPanel })
                    : nil
            }
            guard relation.fromSide == "right", relation.toSide == "left" else {
                throw ProbeError("the Browser grip drop saved its edge without the explicit right and left ports")
            }
            try MacOSWindowProbe.printJSON(["snappedToTheBrowserPort": true])
        } else {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the empty Canvas grip drop did not open the linked-panel picker") {
                try controls("New linked panel").isEmpty ? nil : true
            }
            let browser = try await desktopControl("Browser", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            try press(browser.element, until: deadline, name: "linked Browser panel")
            let _: Bool = try await waitFor(until: deadline, failure: "the linked-panel picker did not create its one Browser and edge") {
                let after = try snapshot()
                guard after.panels.count == before.panels.count + 1,
                      after.relations.count == before.relations.count + 1,
                      let target = after.panels.first(where: { $0.value.kind == "browser" }),
                      after.relations.values.contains(where: { $0.from == "left" && $0.to == target.key }) else { return nil }
                return true
            }
            try MacOSWindowProbe.printJSON(["createdExactlyOneLinkedBrowser": true])
        }
    }

}
