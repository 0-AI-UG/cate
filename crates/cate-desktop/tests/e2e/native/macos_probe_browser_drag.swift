import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

private struct BrowserDragDocument: Decodable {
    struct Node: Decodable {
        struct Rect: Decodable, Equatable {
            let x: Double
            let y: Double
            let width: Double
            let height: Double
        }
        let rect: Rect
    }

    struct Canvas: Decodable { let nodes: [String: Node] }
    struct Document: Decodable { let canvases: [String: Canvas] }
    let format: Int
    let sequence: Int
    let document: Document

    static func read(_ path: URL) throws -> (sequence: Int, rect: Node.Rect) {
        let saved = try JSONDecoder().decode(Self.self, from: Data(contentsOf: path))
        let nodes = saved.document.canvases.values.flatMap { $0.nodes.values }
        guard saved.format == 1, nodes.count == 1, let node = nodes.first else {
            throw ProbeError("the Browser drag workspace did not contain exactly one confirmed Canvas node")
        }
        return (saved.sequence, node.rect)
    }
}

@MainActor
private struct BrowserDragPointer {
    let pid: Int32
    let app: AXUIElement
    let window: AXUIElement
    let windowID: CGWindowID
    let bounds: CGRect
    let system = AXUIElementCreateSystemWide()

    func ownsWindow() -> Bool {
        MacOSProbeInput.focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true &&
            MacOSProbeInput.ownedWindowIDs(pid: pid) == [windowID] &&
            MacOSProbeInput.screenBounds(window) == bounds
    }

    func post(_ type: CGEventType, at point: CGPoint) throws {
        try DisplayState().requireInputSession()
        var hit: AXUIElement?
        guard CGPreflightPostEventAccess(), ownsWindow(), bounds.contains(point),
              AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              hit.map({ MacOSProbeInput.owns($0, pid: pid) }) == true,
              CGWarpMouseCursorPosition(point) == .success,
              let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                  mouseButton: .left) else {
            throw ProbeError("could not post a physical drag to the owned Browser window at \(point)")
        }
        event.flags = []
        event.setIntegerValueField(.mouseEventClickState, value: 1)
        event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
        event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
        event.post(tap: .cghidEventTap)
    }
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    private static func browserDragTabBar(in window: AXUIElement, pid: Int32) throws -> CGRect? {
        guard let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: "Browser"),
              let bar = ownedElement(tab, kAXParentAttribute, pid: pid),
              attribute(bar, kAXRoleAttribute) as? String == kAXTabGroupRole else { return nil }
        return screenBounds(bar)
    }

    static func profileLoadingBrowserGesture(zoom: Bool, app: AXUIElement, pid: Int32,
                                             window: AXUIElement, windowID: CGWindowID,
                                             until deadline: ContinuousClock.Instant) async throws -> ContinuousClock.Instant {
        guard let before = try browserDragTabBar(in: window, pid: pid), let bounds = screenBounds(window),
              before.minX - bounds.minX > 24, let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the Browser loading fixture must leave a blank Canvas margin")
        }
        let pointer = BrowserDragPointer(pid: pid, app: app, window: window, windowID: windowID, bounds: bounds)
        try boundMessaging(pointer.system)
        let point = CGPoint(x: before.minX - 20, y: before.midY)
        try pointer.post(.mouseMoved, at: point)
        defer { _ = CGWarpMouseCursorPosition(previous) }
        let clock = ContinuousClock()
        try await clock.sleep(for: .milliseconds(60))
        guard pointer.ownsWindow(), let hover = CGEvent(source: nil)?.location,
              hypot(hover.x - point.x, hover.y - point.y) < 2,
              let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: zoom ? -20 : -40, wheel2: 0, wheel3: 0) else {
            throw ProbeError("could not deliver a wheel gesture to the loading Browser Canvas")
        }
        event.location = point
        event.flags = zoom ? .maskControl : []
        event.post(tap: .cghidEventTap)
        return try await waitFor(until: deadline, failure: "the Canvas did not transform while the SVG remained unavailable") {
            guard pointer.ownsWindow(), let after = try browserDragTabBar(in: window, pid: pid) else { return nil }
            let changed = zoom ? abs(after.width - before.width) >= 2 :
                abs(after.minY - before.minY) >= 8 && abs(after.width - before.width) < 1
            return changed ? clock.now : nil
        }
    }

    static func verifyBrowserAddressDrag(pid: Int32, report: URL, workspace: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(25))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Reset Zoom", app: app, pid: pid, until: deadline)
        try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
        let control = try await desktopControl("Web address", role: kAXTextFieldRole, app: app,
                                              pid: pid, until: deadline)
        let window = control.window
        guard ownedWindowIDs(pid: pid).count == 1, let id = ownedWindowIDs(pid: pid).first else {
            throw ProbeError("the blank Browser drag requires one on-screen Cate window")
        }
        func requiresBlankUnfocusedAddress() throws {
            let address = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address")
            let focused = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
            guard let address, attribute(address, kAXValueAttribute) as? String == "",
                  attribute(address, kAXFocusedAttribute) as? Bool != true,
                  focused.map({ !hasLabel($0, "Web address") }) ?? true else {
                throw ProbeError("the blank Browser edited or focused its address during a title bar drag")
            }
        }
        try requiresBlankUnfocusedAddress()
        try await dragBrowserTitle(app: app, pid: pid, window: window, windowID: id, workspace: workspace,
                                   report: report, until: deadline, whileHeld: requiresBlankUnfocusedAddress)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "the Browser tab drag did not focus the blank address on release"
        ) {
            guard let address = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address"),
                  attribute(address, kAXValueAttribute) as? String == "",
                  let focus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                  CFEqual(address, focus) else { return nil }
            return true
        }
        try MacOSWindowProbe.printJSON(["browserCanvasDragX": 180, "browserCanvasDragY": 120,
                                        "browserDragPreviewObserved": 1, "browserAddressFocusChanges": 1])
    }

    /// The centered fixture leaves the title bar visible. Move the Canvas up
    /// before loading so the whole 400-by-300 Browser stays in view after drag.
    static func panBrowserDragFixture(app: AXUIElement, pid: Int32, window: AXUIElement,
                                      windowID: CGWindowID, until deadline: ContinuousClock.Instant) async throws {
        let tab = try await desktopControl("Browser", role: kAXRadioButtonRole, app: app,
                                          pid: pid, until: deadline, activate: true)
        guard CFEqual(tab.window, window), let before = try browserDragTabBar(in: window, pid: pid),
              let bounds = screenBounds(window), before.minX - bounds.minX > 24,
              let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the compact Browser drag fixture was not centered in its window")
        }
        let pointer = BrowserDragPointer(pid: pid, app: app, window: window, windowID: windowID, bounds: bounds)
        try boundMessaging(pointer.system)
        let point = CGPoint(x: before.minX - 20, y: before.midY)
        try pointer.post(.mouseMoved, at: point)
        defer {
            if CGEvent(source: nil).map({ hypot($0.location.x - point.x, $0.location.y - point.y) < 3 }) == true {
                _ = CGWarpMouseCursorPosition(previous)
            }
        }
        let clock = ContinuousClock()
        try await clock.sleep(for: .milliseconds(60))
        guard pointer.ownsWindow(), let hover = CGEvent(source: nil)?.location,
              hypot(hover.x - point.x, hover.y - point.y) < 2,
              let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: -78, wheel2: 0, wheel3: 0) else {
            throw ProbeError("could not pan the owned Browser drag Canvas before loading")
        }
        event.location = point
        event.flags = []
        event.post(tap: .cghidEventTap)
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                        failure: "the Browser Canvas did not make space for its title bar drag") {
            guard pointer.ownsWindow(), let after = try browserDragTabBar(in: window, pid: pid),
                  abs(after.minY - before.minY + 78) < 2,
                  abs(after.minX - before.minX) < 1 else { return nil }
            return true
        }
    }

    static func dragBrowserTitle(app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
                                 workspace: URL, report: URL, until deadline: ContinuousClock.Instant,
                                 whileHeld: () throws -> Void = {}) async throws {
        let document = try browserFixtureDocument(in: workspace)
        let initial = try BrowserDragDocument.read(document)
        guard initial.rect.x == 120, initial.rect.y == 120, initial.rect.width == 400, initial.rect.height == 300,
              let bounds = screenBounds(window), let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("the Browser drag did not begin from its compact fixture rectangle")
        }
        let pointer = BrowserDragPointer(pid: pid, app: app, window: window, windowID: windowID, bounds: bounds)
        try boundMessaging(pointer.system)
        let tab = try await desktopControl("Browser", role: kAXRadioButtonRole, app: app,
                                          pid: pid, until: deadline, activate: true)
        guard CFEqual(tab.window, window), let before = try browserDragTabBar(in: window, pid: pid),
              let tabBounds = screenBounds(tab.element), before.contains(tabBounds),
              bounds.contains(before), before.width > 390 else {
            throw ProbeError("the Browser title bar did not expose its tab at 100% Canvas zoom")
        }
        let start = CGPoint(x: tabBounds.midX, y: tabBounds.midY)
        let preview = CGPoint(x: start.x + 20, y: start.y + 10)
        let end = CGPoint(x: start.x + 180, y: start.y + 120)
        guard bounds.contains(end), bounds.contains(before.offsetBy(dx: 180, dy: 120)) else {
            throw ProbeError("the Browser title bar drag destination was outside the owned window")
        }
        let clock = ContinuousClock()
        var location = start
        var held = false
        defer {
            if CGEvent(source: nil).map({ hypot($0.location.x - location.x, $0.location.y - location.y) < 3 }) == true {
                if held { try? pointer.post(.leftMouseUp, at: location) }
                _ = CGWarpMouseCursorPosition(previous)
            }
        }
        func move(from origin: CGPoint, to target: CGPoint, steps: Int) async throws {
            for step in 1...steps {
                try await clock.sleep(for: .milliseconds(25))
                let fraction = CGFloat(step) / CGFloat(steps)
                location = CGPoint(x: origin.x + (target.x - origin.x) * fraction,
                                   y: origin.y + (target.y - origin.y) * fraction)
                try pointer.post(.leftMouseDragged, at: location)
            }
        }
        func expectTitle(dx: CGFloat, dy: CGFloat) async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "the Browser title bar did not move by \(dx), \(dy) points") {
                guard pointer.ownsWindow(), let after = try browserDragTabBar(in: window, pid: pid),
                      abs(after.minX - before.minX - dx) < 1,
                      abs(after.minY - before.minY - dy) < 1 else { return nil }
                return true
            }
        }
        try pointer.post(.mouseMoved, at: location)
        try await clock.sleep(for: .milliseconds(60))
        try pointer.post(.leftMouseDown, at: location)
        held = true
        try await move(from: start, to: preview, steps: 4)
        try await expectTitle(dx: 20, dy: 10)
        let provisional = try BrowserDragDocument.read(document)
        guard provisional.rect == initial.rect else {
            throw ProbeError("the Browser Canvas published its move before the pointer was released")
        }
        try whileHeld()
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("browser-title-preview.png"),
            emitSummary: false, until: min(deadline, clock.now.advanced(by: .seconds(4))), desktop: true,
            expectedLabels: [], windowID: windowID, prepareSample: { pointer.ownsWindow() })
        try await move(from: preview, to: end, steps: 16)
        try whileHeld()
        try pointer.post(.leftMouseUp, at: location)
        held = false
        try await expectTitle(dx: 180, dy: 120)
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                        failure: "the Browser title drag was not durably committed") {
            let saved = try BrowserDragDocument.read(document)
            guard saved.sequence > initial.sequence, saved.rect.x == initial.rect.x + 180,
                  saved.rect.y == initial.rect.y + 120, saved.rect.width == initial.rect.width,
                  saved.rect.height == initial.rect.height else { return nil }
            return true
        }
        trace("confirmed the held Browser drag preview and exact persisted Canvas movement")
    }
}
