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
        try await pressDesktopControl("Resume agent", app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("context-agent-resumed.png"),
                                           until: deadline, desktop: true,
                                           expectedLabels: ["CATEAGENTRESUMED"], matchWords: true)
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
            try await verifyDeclaredRelationChipsAreHidden(pid: pid)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_FLOW_COLORS"] == "1" {
            try await verifyRelationFlowColors(pid: pid)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_BROWSER_LAYER"] == "1" {
            try await verifyRelationEditorAboveBrowser(pid: pid)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_SAVED_LABELS"] == "1" {
            try await verifySavedRelationLabels(pid: pid)
            return
        }
        if let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_RELATION_HANDLE_CASE"] {
            try await verifyRelationHandles(pid: pid, mode: mode)
            return
        }
        let deadline = ContinuousClock().now.advanced(by: .seconds(65))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let source = "Left Fixture Panel"
        let destination = "Right Fixture Panel"
        let direction = "\(source) → \(destination)"
        let label = "Fixture relation Café λ"
        let duplicate = "Duplicate fixture relation"

        func pressButton(_ name: String) async throws {
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline, activate: true)
        }

        func visible(_ name: String, role: String = kAXButtonRole, value: String? = nil) async throws {
            _ = try await desktopControl(name, role: role, app: app, pid: pid,
                                         until: deadline, activate: true, expectedValue: value)
        }

        func selectEndpoints() async throws {
            try await pressButton("Connect Panels")
            try await visible("Choose a source panel.", role: kAXStaticTextRole)
            try await pressButton(source)
            try await visible("Choose a destination panel for \(source).", role: kAXStaticTextRole)
            try await pressButton(destination)
            try await visible(direction, role: kAXStaticTextRole)
        }

        func setLabel(_ value: String) async throws {
            try await replaceDesktopText("Relation label", role: kAXTextFieldRole, from: "", to: value,
                                         app: app, pid: pid, until: deadline, activate: true)
        }

        func waitForRemovedLabel(_ name: String) async throws {
            let canvas = try await desktopControl("Connect Panels", role: kAXButtonRole, app: app,
                                                  pid: pid, until: deadline, activate: true)
            let _: Bool = try await waitFor(until: deadline, failure: "the canvas still shows relation \(name)") {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, canvas.window),
                      try unique(in: window, pid: pid, role: kAXButtonRole, label: name) == nil else { return nil }
                return true
            }
        }

        try await selectEndpoints()
        try await pressButton("Save Relation")
        try await visible("Connect Panels")
        try await pressButton("Context")
        try await visible(direction, role: kAXStaticTextRole)
        try await pressButton("Verify")
        try await pressButton("Save Relation")
        try await visible("Connect Panels")
        try await pressButton("Verify")
        try await setLabel(label)
        try await pressButton("Save Relation")
        try await visible("Connect Panels")
        try await visible(label)

        try await selectEndpoints()
        try await setLabel(duplicate)
        try await pressButton("Save Relation")
        try await visible("The relation change could not be queued.", role: kAXStaticTextRole)
        try await pressButton("Close")
        try await waitForRemovedLabel(duplicate)

        try await pressButton(label)
        try await visible(direction, role: kAXStaticTextRole)
        try await visible("Relation label", role: kAXTextFieldRole, value: label)
        try await pressButton("Remove Relation")
        try await waitForRemovedLabel(label)
        // Command-Z and Shift-Command-Z reach layout history on the focused
        // canvas. Z sits on another key in layouts such as QWERTZ.
        let z = try layoutKeyCode(for: "z")
        try await pressShortcut(z, app: app, pid: pid, until: deadline)
        try await visible(label)
        try await pressShortcut(z, flags: [.maskCommand, .maskShift], app: app, pid: pid, until: deadline)
        try await waitForRemovedLabel(label)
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
        // The fixture has no terminal, so the new one is the only Terminal
        // tab (or, once its shell runs, the only terminal pane).
        let _: Bool = try await waitFor(until: deadline, failure: "the Canvas menu did not create a terminal") {
            try DisplayState().requireInputSession()
            guard let window = focusedWindow(app, pid: pid) else { return nil }
            let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "Terminal")
            let pane = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Focus terminal")
            return tab != nil || pane != nil ? true : nil
        }
        try MacOSWindowProbe.printJSON([
            "createdDirectedRelation": true, "changedKindAndLabel": true,
            "rejectedDuplicate": true, "undidAndRedidRemoval": true,
            "toggledMinimapByShortcut": true, "createdTerminalFromCanvasMenu": true,
        ])
    }

    private static func verifyDeclaredRelationChipsAreHidden(pid: Int32) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await pressShortcut(18, app: app, pid: pid, until: deadline)
        let names = ["Flow sender", "Flow Browser", "Flow receiver", "Flow alternate", "Flow Editor"]
        let declared = ["Shared first", "Shared handoff", "Receiver starts", "Alternate starts"]
        for name in names {
            _ = try await desktopControl(name, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
        }
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first, let window = focusedWindow(app, pid: pid) else {
            throw ProbeError("the flow fixture needs a single owned Canvas window")
        }
        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        try await MacOSWindowProbe.capture(pid: pid,
            to: report.appendingPathComponent("disabled-declared-relations.png"), emitSummary: false,
            until: deadline, desktop: true, expectedLabels: names, windowID: windowID,
            absentLabels: declared)
        for label in declared {
            guard try unique(in: window, pid: pid, role: kAXButtonRole, label: label) == nil else {
                throw ProbeError("disabled workspace relations still expose the mounted chip \(label)")
            }
        }
        try MacOSWindowProbe.printJSON(["mountedDeclaredRelationChipsAreHidden": true])
    }

    private static func verifyRelationFlowColors(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(32))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        _ = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                     until: deadline, activate: true)
        try await pressShortcut(18, app: app, pid: pid, until: deadline) // Command-1, Zoom to Fit
        let environment = ProcessInfo.processInfo.environment
        let verifyDimming = environment["CATE_NATIVE_RELATION_MODE_CONTROL_DIR"] != nil
        let allPaths: [(name: String, forward: CGPoint)] = [
            ("Shared first", CGPoint(x: 1, y: 0)),
            ("Shared handoff", CGPoint(x: 1, y: 0)),
            ("Receiver starts", CGPoint(x: 0, y: 1)),
            ("Alternate starts", CGPoint(x: 0, y: -1)),
        ]
        let paths = verifyDimming ? Array(allPaths.prefix(1)) : allPaths
        for path in paths {
            _ = try await desktopControl(path.name, role: kAXButtonRole, app: app, pid: pid, until: deadline)
        }
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first, let window = focusedWindow(app, pid: pid) else {
            throw ProbeError("the flow fixture needs a single owned Canvas window")
        }

        func color(in bitmap: NSBitmapImageRep, frame: CGRect, point: CGPoint) -> SIMD3<Double>? {
            let x = Int(((point.x - frame.minX) * CGFloat(bitmap.pixelsWide) / frame.width).rounded())
            let y = Int(((point.y - frame.minY) * CGFloat(bitmap.pixelsHigh) / frame.height).rounded())
            guard x >= 0, x < bitmap.pixelsWide, y >= 0, y < bitmap.pixelsHigh,
                  let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return nil }
            return SIMD3(Double(color.redComponent), Double(color.greenComponent), Double(color.blueComponent))
        }

        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        struct Sample {
            let stroke: SIMD3<Double>
            let strokeContrast: Double
            let chipContrast: Double
        }
        func capture(_ state: String, accepts: @escaping ([Sample]) -> Bool) async throws -> [Sample] {
            var samples: [Sample] = []
            try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("relation-\(state).png"),
                emitSummary: false, until: min(deadline, ContinuousClock().now.advanced(by: .seconds(8))),
                desktop: true, expectedLabels: [], windowID: windowID,
                pixelWitness: { image, frame in
                    let bitmap = NSBitmapImageRep(cgImage: image)
                    var measuredPaths: [Sample] = []
                    for path in paths {
                        guard let chip = try unique(in: window, pid: pid, role: kAXButtonRole, label: path.name),
                              let bounds = screenBounds(chip), frame.contains(bounds) else { return false }
                        let side = CGPoint(x: -path.forward.y, y: path.forward.x)
                        // The persistent chip is offset (5, 4) from the curve midpoint. Sample
                        // the straight exposed segment upstream and the adjacent Canvas.
                        let x = bounds.minX - 5 - 16 * path.forward.x
                        let y = bounds.minY - 4 - 16 * path.forward.y
                        let measured = (-7...7).compactMap { offset in
                            color(in: bitmap, frame: frame, point: CGPoint(x: x + CGFloat(offset) * side.x,
                                                                           y: y + CGFloat(offset) * side.y))
                        }
                        guard measured.count == 15 else { return false }
                        let backdrop = (measured[0] + measured[14]) / 2
                        let peak = measured[3...11].max { distance($0, backdrop) < distance($1, backdrop) }!
                        let contrast = distance(peak, backdrop)
                        var chipContrast = 0.0
                        if verifyDimming {
                            let region = bounds.insetBy(dx: 5, dy: 5)
                            guard region.width > 0, region.height > 0 else { return false }
                            var brightness: [Double] = []
                            for y in stride(from: region.minY, to: region.maxY, by: 0.5) {
                                for x in stride(from: region.minX, to: region.maxX, by: 0.5) {
                                    if let color = color(in: bitmap, frame: frame, point: CGPoint(x: x, y: y)) {
                                        brightness.append((color.x + color.y + color.z) / 3)
                                    }
                                }
                            }
                            guard let low = brightness.min(), let high = brightness.max() else { return false }
                            chipContrast = high - low
                        }
                        measuredPaths.append(Sample(stroke: peak, strokeContrast: contrast, chipContrast: chipContrast))
                    }
                    samples = measuredPaths
                    return accepts(samples)
                })
            return samples
        }
        if verifyDimming {
            func setMode(_ mode: String) throws {
                guard let peer = environment["CATE_NATIVE_FIXTURE_SEED"], peer.hasPrefix("/") else {
                    throw ProbeError("the live mode probe requires its absolute private seed executable")
                }
                let command = Process()
                command.executableURL = URL(fileURLWithPath: peer)
                command.arguments = ["--ignored", "--exact", "set_fixture_sender_context_mode"]
                command.environment = [
                    "PATH": "/usr/bin:/bin",
                    "HOME": environment["CATE_NATIVE_RELATION_MODE_CONTROL_DIR"]!,
                    "CATE_NATIVE_RELATION_MODE_CONTROL_DIR": environment["CATE_NATIVE_RELATION_MODE_CONTROL_DIR"]!,
                    "CATE_TEST_RELATION_SENDER_CONTEXT_MODE": mode,
                ]
                command.standardOutput = FileHandle.standardError
                try command.run()
                command.waitUntilExit()
                guard command.terminationStatus == 0 else {
                    throw ProbeError("the trusted fixture peer could not apply the \(mode) mode")
                }
            }
            let initial = try await capture("context-always") {
                $0[0].strokeContrast > 0.07 && $0[0].chipContrast > 0.10
            }[0]
            try setMode("off")
            _ = try await capture("context-off") {
                $0[0].strokeContrast < initial.strokeContrast * 0.70 &&
                    $0[0].chipContrast < initial.chipContrast * 0.80
            }
            try setMode("always")
            _ = try await capture("context-restored") {
                abs($0[0].strokeContrast - initial.strokeContrast) < initial.strokeContrast * 0.15 &&
                    abs($0[0].chipContrast - initial.chipContrast) < initial.chipContrast * 0.15
            }
            try MacOSWindowProbe.printJSON(["dimmedCurveAndChip": true, "restoredCurveAndChip": true])
            return
        }
        let strokes = try await capture("flow-colors") { samples in
            samples.allSatisfy { $0.strokeContrast > 0.06 }
        }.map(\.stroke)
        let distinct = 0.10
        guard strokes.count == 4,
              distance(strokes[0], strokes[1]) < distinct,
              distance(strokes[0], strokes[2]) > distinct,
              distance(strokes[0], strokes[3]) > distinct,
              distance(strokes[2], strokes[3]) > distinct else {
            throw ProbeError("the terminal flows did not preserve a shared handoff color and three distinct source colors: \(strokes)")
        }
        try MacOSWindowProbe.printJSON(["terminalFlowStrokeColorsDiffer": true, "handoffReusesSenderColor": true])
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

    private static func verifyRelationEditorAboveBrowser(pid: Int32) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(64))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let origin = try await startRelationLayerPage(until: min(deadline, clock.now.advanced(by: .seconds(4))))
        defer { origin.stop() }
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true)
        let window = toolbar.window
        let chip = "Relation above Browser"
        let report = URL(fileURLWithPath: CommandLine.arguments[3], isDirectory: true)
        guard let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the relation Browser fixture has no owned Canvas window")
        }
        func button(_ name: String) async throws {
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline)
        }
        func bounds(_ name: String, role: String = kAXButtonRole) async throws -> CGRect {
            let item = try await desktopControl(name, role: role, app: app, pid: pid, until: deadline)
            guard CFEqual(item.window, window), let frame = screenBounds(item.element), !frame.isEmpty else {
                throw ProbeError("the owned Canvas has no bounds for \(name)")
            }
            return frame
        }
        func input(_ from: String, _ to: String, label: String) async throws {
            try await replaceDesktopText(label, role: kAXTextFieldRole, from: from, to: to,
                                         app: app, pid: pid, until: deadline)
        }
        func hit(_ target: CGPoint) throws -> AXUIElement {
            let system = AXUIElementCreateSystemWide()
            try DisplayState().requireInputSession()
            try boundMessaging(system)
            var result: AXUIElement?
            guard AXUIElementCopyElementAtPosition(system, Float(target.x), Float(target.y), &result) == .success,
                  let result, owns(result, pid: pid) else {
                throw ProbeError("the relation menu check did not reach the owned window")
            }
            return result
        }

        try await chooseRelationSurface("Left", kind: "Terminal", app: app, pid: pid, until: deadline)
        try await chooseRelationSurface("Right", kind: "Browser", app: app, pid: pid, until: deadline)
        try await button("Edit Address")
        try await input("", origin.address, label: "Web address")
        try await button("Go")
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("relation-browser-before.png"),
            emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(15))), desktop: true,
            expectedLabels: [origin.title], windowID: windowID)

        try await button("Connect Panels")
        try await button("Terminal")
        try await button("Browser")
        try await input("", chip, label: "Relation label")
        try await button("Save Relation")
        try await button(chip)
        let labelBounds = try await bounds("Relation label", role: kAXTextFieldRole)
        try await button("Close")
        var pageBounds = try await bounds("Browser page", role: kAXGroupRole)
        let overlap = CGPoint(x: labelBounds.midX, y: labelBounds.midY)
        if !pageBounds.insetBy(dx: 4, dy: 4).contains(overlap) {
            guard let bar = screenBounds(toolbar.element) else {
                throw ProbeError("the relation Browser fixture lost the Canvas toolbar")
            }
            let empty = CGRect(x: bar.minX + 6, y: bar.minY - 43, width: 4, height: 4)
            let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: empty)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                             page: empty, click: false, wheel: true, physicalInput: true,
                                             wheelPixels: Int32((pageBounds.midY - overlap.y).rounded()),
                                             horizontalPixels: Int32((pageBounds.midX - overlap.x).rounded()),
                                             deadline: deadline)
            pageBounds = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                           failure: "the fixture Browser did not move beneath the relation editor") {
                guard let page = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser page"),
                      let projection = screenBounds(page),
                      projection.insetBy(dx: 4, dy: 4).contains(overlap) else { return nil }
                return projection
            }
        }
        let canvasChip = try await bounds(chip)
        let browserHit = try hit(overlap)
        guard pageBounds.contains(overlap), !hasLabel(browserHit, "Relation label") else {
            throw ProbeError("the pre-menu pointer witness was not inside only the persistent Browser page")
        }
        try await button(chip)
        let openedChip = try await bounds(chip)
        guard abs(canvasChip.midX - openedChip.midX) < 1, abs(canvasChip.midY - openedChip.midY) < 1,
              hasLabel(try hit(overlap), "Relation label") else {
            throw ProbeError("the relation menu did not take hit testing above the Browser while keeping its chip in place")
        }
        try await button("Close")
        let dismissedChip = try await bounds(chip)
        guard abs(canvasChip.midX - dismissedChip.midX) < 1, abs(canvasChip.midY - dismissedChip.midY) < 1,
              CFEqual(try hit(overlap), browserHit) else {
            throw ProbeError("dismissing the relation editor did not restore the Browser hit target and Canvas chip")
        }
        _ = try await desktopControl("Edit Address", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline, expectedValue: origin.address)
        try MacOSWindowProbe.printJSON([
            "relationMenuAboveBrowser": true, "relationChipKeptCanvasPosition": true,
        ])
    }

    private static func verifySavedRelationLabels(pid: Int32) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(36))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let first = "summarizes for"
        let second = "checks with"
        let renamed = "reports to"

        func button(_ name: String) async throws {
            try await pressDesktopControl(name, app: app, pid: pid, until: deadline, activate: true)
        }

        func control(_ name: String, role: String = kAXButtonRole,
                     value: String? = nil) async throws -> (window: AXUIElement, element: AXUIElement) {
            try await desktopControl(name, role: role, app: app, pid: pid, until: deadline,
                                     activate: true, expectedValue: value)
        }

        func dismissAndRead(_ expected: String) async throws {
            try await button("Close")
            _ = try await control(expected)
            try await button(expected)
            _ = try await control("Relation label", role: kAXTextFieldRole, value: expected)
        }

        try await chooseRelationSurface("Left", kind: "Terminal", app: app, pid: pid, until: deadline)
        try await chooseRelationSurface("Right", kind: "Browser", app: app, pid: pid, until: deadline)
        try await button("Connect Panels")
        try await button("Terminal")
        try await button("Browser")
        try await replaceDesktopText("Relation label", role: kAXTextFieldRole, from: "", to: first,
                                     app: app, pid: pid, until: deadline, activate: true)
        try await button("Save Relation")
        try await button(first)
        try await replaceDesktopText("Relation label", role: kAXTextFieldRole, from: first, to: second,
                                     app: app, pid: pid, until: deadline, activate: true)
        try await button("Save Relation")
        try await button(second)
        _ = try await control("Relation label", role: kAXTextFieldRole, value: second)
        trace("the confirmed relation kept its custom label after the editor reopened")

        // The exact personal-label action distinguishes library behavior from
        // editing this confirmed relation's label.
        try await button("Edit saved relationship \(first)")
        let inputName = "Edit saved relationship \(first)"
        let input = try await control(inputName, role: kAXTextFieldRole, value: first)
        guard let bounds = screenBounds(input.element), let windowID = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the saved label text input had no owned hit target")
        }
        let restore = try placeBrowserPointer(app: app, pid: pid, window: input.window,
                                              windowID: windowID, page: bounds)
        defer { restore() }
        _ = try await postBrowserPointer(app: app, pid: pid, window: input.window, windowID: windowID,
                                         page: bounds, click: true, wheel: false, physicalInput: true,
                                         deadline: deadline)
        let _: Bool = try await waitFor(until: deadline, failure: "the saved label text input lost its physical click") {
            guard let field = try unique(in: input.window, pid: pid, role: kAXTextFieldRole, label: inputName),
                  attribute(field, kAXFocusedAttribute) as? Bool == true,
                  let current = screenBounds(field), current.origin == bounds.origin,
                  current.size == bounds.size else { return nil }
            return true
        }
        try await replaceDesktopText(inputName, role: kAXTextFieldRole, from: first, to: renamed,
                                     app: app, pid: pid, until: deadline, activate: true)
        try await pressShortcut(36, flags: [], app: app, pid: pid, until: deadline)
        _ = try await control("Delete saved relationship \(renamed)")
        _ = try await control("Delete saved relationship \(second)")
        _ = try await control("Relation label", role: kAXTextFieldRole, value: second)

        try await button(renamed)
        try await button("Save Relation")
        try await button(renamed)
        _ = try await control("Relation label", role: kAXTextFieldRole, value: renamed)
        try await button("Delete saved relationship \(renamed)")
        let remaining = try await control("Delete saved relationship \(second)")
        let _: Bool = try await waitFor(until: deadline, failure: "the deleted saved label remained in the menu") {
            try unique(in: remaining.window, pid: pid, role: kAXButtonRole,
                       label: "Delete saved relationship \(renamed)") == nil ? true : nil
        }
        try await dismissAndRead(renamed)
        try MacOSWindowProbe.printJSON([
            "renamedAndReusedSavedLabel": true, "deletingSavedLabelPreservedRelationCopy": true,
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
        _ = try await desktopControl("Connect Panels", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline)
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
            _ = try await desktopControl("Choose a destination panel for Left Fixture Panel.", role: kAXStaticTextRole,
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
                let from: String; let to: String; let kind: String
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
            _ = try await desktopControl("Save Relation", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Use", app: app, pid: pid, until: deadline)
            try await pressDesktopControl("Save Relation", app: app, pid: pid, until: deadline)
            let relation: RelationSnapshot.Edge = try await waitFor(until: deadline, failure: "the Browser grip drop did not save its one directed relation") {
                let after = try snapshot()
                return after.relations.count == before.relations.count + 1
                    ? after.relations.values.first(where: { $0.from == "left" && $0.to == browserPanel && $0.kind == "use" })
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
                      after.relations.values.contains(where: { $0.from == "left" && $0.to == target.key && $0.kind == "use" }) else { return nil }
                return true
            }
            try MacOSWindowProbe.printJSON(["createdExactlyOneLinkedBrowser": true])
        }
    }

}
