import ApplicationServices
import Carbon
import CoreGraphics
import Darwin
import Foundation

private struct BrowserTabCloseDocument: Decodable {
    struct Tab: Codable, Equatable {
        let id: UInt64
        let url: String
        let navigation: UInt64
        let pinned: Bool
        let title: String?
    }

    struct Tabs: Codable, Equatable {
        let tabs: [Tab]
        let activeTab: UInt64
        let lastTab: UInt64
    }

    struct Document: Decodable {
        struct Panel: Decodable {
            struct Fields: Decodable {
                let browser: Tabs?
                let url: String?
            }

            let kind: String
            let fields: Fields
        }

        let panels: [String: Panel]
    }

    let format: UInt64
    let sequence: UInt64
    let document: Document
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func browserFixtureDocument(in workspace: URL) throws -> URL {
        struct Registration: Decodable { let root: [UInt8] }
        let manager = FileManager.default
        let keys: Set<URLResourceKey> = [.isDirectoryKey, .isSymbolicLinkKey]
        let workspaceKind = try workspace.resourceValues(forKeys: keys)
        guard workspaceKind.isDirectory == true, workspaceKind.isSymbolicLink != true else {
            throw ProbeError("the Browser witness requires its private workspace")
        }
        // The engine records native realpath bytes, including the canonical
        // /private/tmp prefix that Foundation can normalize back to /tmp.
        let workspaceBytes: [UInt8]? = workspace.withUnsafeFileSystemRepresentation { path in
            guard let path, let canonical = realpath(path, nil) else { return nil }
            defer { free(canonical) }
            return Array(UnsafeRawBufferPointer(start: canonical, count: strlen(canonical)))
        }
        guard let workspaceBytes else {
            throw ProbeError("the Browser witness could not resolve its private workspace path")
        }
        let registry = workspace.deletingLastPathComponent().appendingPathComponent("d/workspaces", isDirectory: true)
        let registrations = try manager.contentsOfDirectory(at: registry, includingPropertiesForKeys: Array(keys))
            .filter { directory in
                let kind = try directory.resourceValues(forKeys: keys)
                guard kind.isDirectory == true, kind.isSymbolicLink != true,
                      let bytes = try? Data(contentsOf: directory.appendingPathComponent("workspace-root.json")),
                      let record = try? JSONDecoder().decode(Registration.self, from: bytes) else { return false }
                return record.root == workspaceBytes
            }
        guard registrations.count == 1, let directory = registrations.first else {
            throw ProbeError("the Browser witness did not find its exact private workspace registration")
        }
        return directory.appendingPathComponent("document.json")
    }

    static func verifyBrowserTabClose(pid: Int32, workspace: URL) async throws {
        let clock = ContinuousClock()
        let overflowMode = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_TAB_OVERFLOW"]
        // The opt-in tab mode exercises the legacy drag starting on a tab button.
        let dragFromTab = overflowMode == "tab"
        let verifyPresses = overflowMode == "presses"
        let verifyOverflow = overflowMode == "1" || dragFromTab || verifyPresses
        let deadline = clock.now.advanced(by: .seconds(verifyOverflow ? 36 : 26))
        let document = try browserFixtureDocument(in: workspace)
        let app = AXUIElementCreateApplication(pid)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(app)
        try boundMessaging(system)
        let newTab = "Open New Tab"
        let closeTab = "Close New Tab"
        let addressLabel = "Web address"
        let blankURL = "cate://newtab"
        let start = try await desktopControl("Browser start page", role: kAXGroupRole, app: app,
                                             pid: pid, until: deadline, activate: true)
        let window = start.window
        guard let windowID = ownedWindowIDs(pid: pid).first, ownedWindowIDs(pid: pid) == [windowID] else {
            throw ProbeError("the Browser tab witness requires one on-screen owned window")
        }
        func hasOwnedWindow() -> Bool {
            ownedWindowIDs(pid: pid) == [windowID]
                && focusedWindow(app, pid: pid).map { CFEqual(window, $0) } == true
        }
        func physicalClick(_ target: AXUIElement, exactHit: Bool = true,
                           button: CGMouseButton = .left, wobble: CGFloat = 0) async throws {
            try DisplayState().requireInputSession()
            guard CGPreflightPostEventAccess(), hasOwnedWindow(), let bounds = screenBounds(target),
                  !bounds.isEmpty, screenBounds(window)?.contains(bounds) == true,
                  let previous = CGEvent(source: nil)?.location else {
                throw ProbeError("the physical tab click requires an owned visible control")
            }
            var point = CGPoint(x: bounds.midX, y: bounds.midY)
            func nearTarget() -> Bool {
                guard let pointer = CGEvent(source: nil)?.location else { return false }
                return hypot(pointer.x - point.x, pointer.y - point.y) < 2
            }
            func ownsTargetHit() -> Bool {
                var hit: AXUIElement?
                guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                      let hit, owns(hit, pid: pid) else { return false }
                if !exactHit { return true }
                var element = hit
                for _ in 0..<4 {
                    if CFEqual(element, target) { return true }
                    guard let parent = ownedElement(element, kAXParentAttribute, pid: pid) else { return false }
                    element = parent
                }
                return false
            }
            func post(_ type: CGEventType) throws {
                try DisplayState().requireInputSession()
                guard hasOwnedWindow(), nearTarget(), screenBounds(target) == bounds, ownsTargetHit(),
                      let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                          mouseCursorPosition: point, mouseButton: button) else {
                    throw ProbeError("the owned target changed before the physical tab click")
                }
                event.flags = []
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
                event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
                event.post(tap: .cghidEventTap)
            }
            guard CGWarpMouseCursorPosition(point) == .success else {
                throw ProbeError("the system pointer could not reach the Browser tab target")
            }
            defer {
                if nearTarget() { _ = CGWarpMouseCursorPosition(previous) }
            }
            try post(.mouseMoved)
            try await clock.sleep(for: .milliseconds(70))
            let events: (CGEventType, CGEventType)
            switch button {
            case .left: events = (.leftMouseDown, .leftMouseUp)
            case .right: events = (.rightMouseDown, .rightMouseUp)
            default: events = (.otherMouseDown, .otherMouseUp)
            }
            try post(events.0)
            if wobble != 0 {
                point.x += wobble
                try post(.leftMouseDragged)
            }
            try post(events.1)
            // AppKit hit-tests the real pointer while processing the events.
            try await clock.sleep(for: .milliseconds(90))
        }

        func tabControls(_ count: Int?, label: String) async throws -> [AXUIElement] {
            try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                              failure: "the owned Browser did not expose the expected controls named \(label)") {
                guard hasOwnedWindow(), let bounds = screenBounds(window),
                      let strip = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser tabs")
                else { return nil }
                var pending = [strip]
                var visited: [AXUIElement] = []
                var buttons: [(element: AXUIElement, x: CGFloat)] = []
                while let element = pending.popLast() {
                    guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) }) else { continue }
                    guard visited.count < 128, pending.count < 128 else {
                        throw ProbeError("the Browser tab Accessibility tree exceeded its node budget")
                    }
                    visited.append(element)
                    if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                       hasLabel(element, label), attribute(element, kAXEnabledAttribute) as? Bool == true,
                       let button = screenBounds(element), !button.isEmpty, bounds.contains(button) {
                        buttons.append((element, button.midX))
                    }
                    let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
                    guard children.count <= 128 - pending.count else {
                        throw ProbeError("the Browser tab Accessibility tree exceeded its node budget")
                    }
                    pending.append(contentsOf: children)
                }
                guard count.map({ buttons.count == $0 }) ?? !buttons.isEmpty else { return nil }
                return buttons.sorted { $0.x < $1.x }.map(\.element)
            }
        }
        func closeControls(_ count: Int) async throws -> [AXUIElement] {
            try await tabControls(count, label: closeTab)
        }
        func readDocument() throws -> BrowserTabCloseDocument {
            let value = try JSONDecoder().decode(BrowserTabCloseDocument.self, from: Data(contentsOf: document))
            guard value.format == 1 else { throw ProbeError("unknown fixture document format") }
            return value
        }
        typealias Tab = BrowserTabCloseDocument.Tab
        typealias Tabs = BrowserTabCloseDocument.Tabs
        func blank(_ id: UInt64) -> Tab {
            Tab(id: id, url: blankURL, navigation: 0, pinned: false, title: nil)
        }
        let initial = try readDocument()
        let panels = initial.document.panels.filter { $0.value.kind == "browser" }
        let first = blank(1)
        guard panels.count == 1, let (panelID, panel) = panels.first,
              panel.fields.url == nil || panel.fields.url == blankURL,
              panel.fields.browser == nil || panel.fields.browser == Tabs(tabs: [first], activeTab: 1, lastTab: 1) else {
            throw ProbeError("the Browser tab witness requires one seeded blank tab")
        }
        func observe(_ tabs: [Tab], active: UInt64, mutations: UInt64, last: UInt64,
                     after action: String) async throws -> Tabs {
            try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                              failure: "the workspace did not confirm the exact tabs after \(action)") {
                let value = try readDocument()
                guard value.sequence <= initial.sequence + mutations else {
                    throw ProbeError("the workspace published an extra mutation after \(action)")
                }
                guard value.sequence == initial.sequence + mutations,
                      let observed = value.document.panels[panelID]?.fields.browser,
                      observed == Tabs(tabs: tabs, activeTab: active, lastTab: last) else { return nil }
                return observed
            }
        }
        func requireBlankAddress() async throws {
            let visible = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                  until: deadline, expectedValue: "")
            guard CFEqual(window, visible.window), attribute(visible.element, kAXValueAttribute) as? String == "" else {
                throw ProbeError("the displayed Browser address was not empty")
            }
        }
        try await requireBlankAddress()
        _ = try await tabControls(1, label: "New Tab")
        _ = try await tabControls(1, label: newTab)
        _ = try await closeControls(1)
        try await physicalClick(start.element, exactHit: false)
        let second = blank(2)
        let third = blank(3)
        try await pressDesktopControl(newTab, app: app, pid: pid, until: deadline)
        _ = try await observe([first, second], active: 2, mutations: 1, last: 2, after: "opening the second tab")
        try await pressDesktopControl(newTab, app: app, pid: pid, until: deadline)
        let opened = try await observe([first, second, third], active: 3, mutations: 2, last: 3,
                                      after: "opening the third tab")
        try await physicalClick(try await closeControls(3)[2])
        let afterActive = try await observe([first, second], active: 2, mutations: 3, last: 3,
                                           after: "one click on the active tab close button")
        _ = try await closeControls(2)
        try await requireBlankAddress()
        trace("one physical click closed the active Browser tab")

        try await physicalClick(try await closeControls(2)[0])
        let afterInactive = try await observe([second], active: 2, mutations: 4, last: 3,
                                             after: "one click on the inactive tab close button")
        _ = try await closeControls(1)
        try await requireBlankAddress()
        let regular = try await tabControls(1, label: "New Tab")[0]
        let pinned = Tab(id: second.id, url: blankURL, navigation: 0, pinned: true, title: nil)
        guard let regularWidth = screenBounds(regular)?.width else {
            throw ProbeError("the regular Browser tab did not expose its width")
        }
        try await physicalClick(regular, button: .right)
        _ = try await observe([pinned], active: 2, mutations: 5, last: 3, after: "right-clicking to pin")
        let chip = try await tabControls(1, label: "New Tab, pinned")[0]
        guard let pinnedWidth = screenBounds(chip)?.width, pinnedWidth > 0,
              pinnedWidth < regularWidth else {
            throw ProbeError("the pinned Browser tab did not contract to an icon chip")
        }
        try await physicalClick(chip, button: .right)
        _ = try await observe([second], active: 2, mutations: 6, last: 3, after: "right-clicking to unpin")
        try await pressDesktopControl(newTab, app: app, pid: pid, until: deadline)
        _ = try await observe([second, blank(4)], active: 4, mutations: 7, last: 4,
                              after: "opening a tab for middle-click close")
        try await physicalClick(try await tabControls(2, label: "New Tab")[1], button: .center)
        _ = try await observe([second], active: 2, mutations: 8, last: 4, after: "middle-clicking to close")
        _ = try await closeControls(1)
        let editable = try await desktopControl(addressLabel, role: kAXTextFieldRole, app: app, pid: pid,
                                                until: deadline, expectedValue: "")
        guard CFEqual(window, editable.window), attribute(editable.element, kAXValueAttribute) as? String == "" else {
            throw ProbeError("the surviving blank tab's editable address was not empty")
        }
        // The address bar is always an input; focus it as a click would.
        guard AXUIElementSetAttributeValue(editable.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                == .success else {
            throw ProbeError("the surviving blank tab's address did not accept focus")
        }
        try await replaceDesktopText(addressLabel, role: kAXTextFieldRole, from: "", to: "draft.example",
                                     app: app, pid: pid, until: deadline)
        func requireDraftSelection(_ selection: String, failure: String) async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(3))),
                                            failure: failure) {
                guard let focused = focusedWindow(app, pid: pid), CFEqual(focused, window),
                      let field = try unique(in: focused, pid: pid, role: kAXTextFieldRole, label: addressLabel),
                      attribute(field, kAXValueAttribute) as? String == "draft.example",
                      (attribute(field, kAXSelectedTextAttribute) as? String ?? "") == selection else { return nil }
                return true
            }
        }
        try await pressShortcut(CGKeyCode(kVK_RightArrow), flags: [], app: app, pid: pid, until: deadline)
        try await requireDraftSelection("", failure: "the Browser address draft was already selected")
        try await pressShortcut(layoutKeyCode(for: "l"), app: app, pid: pid, until: deadline)
        try await requireDraftSelection("draft.example", failure: "Command-L did not select the existing Browser address draft")
        try await pressShortcut(CGKeyCode(kVK_Escape), flags: [], app: app, pid: pid, until: deadline)
        try await requireBlankAddress()
        _ = try await observe([second], active: 2, mutations: 8, last: 4, after: "cancelling the address draft")
        trace("one physical click closed the inactive Browser tab and preserved the remaining blank address")

        func verifyOverflowStrip() async throws -> Int? {
            let menu = try await desktopControl("Browser menu", role: kAXButtonRole, app: app,
                                                pid: pid, until: deadline)
            var overflowTabs = [second]
            for id in UInt64(5)...10 {
                try await physicalClick(menu.element)
                let item = try await desktopControl("New Tab", role: kAXMenuItemRole, app: app,
                                                    pid: pid, until: deadline)
                guard CFEqual(item.window, window) else {
                    throw ProbeError("the Browser menu opened outside its owned window")
                }
                try press(item.element, until: deadline, name: "New Tab")
                overflowTabs.append(blank(id))
                _ = try await observe(overflowTabs, active: id, mutations: id + 4, last: id,
                                      after: "opening overflow tab \(id)")
            }
            let stripControl = try await desktopControl("Browser tabs", role: kAXGroupRole, app: app,
                                                         pid: pid, until: deadline)
            guard CFEqual(stripControl.window, window), let strip = screenBounds(stripControl.element),
                  let windowBounds = screenBounds(window), windowBounds.contains(strip),
                  let previousPointer = CGEvent(source: nil)?.location else {
                throw ProbeError("the overflowing Browser strip was outside its owned window")
            }
            let closeButtons = try await tabControls(nil, label: closeTab)
            let tabButtons = try await tabControls(nil, label: "New Tab")
            if verifyPresses {
                guard tabButtons.count >= 2, let tab = screenBounds(tabButtons[1]), strip.contains(tab),
                      let first = closeButtons.first, let close = screenBounds(first), strip.contains(close)
                else {
                    throw ProbeError("the overflowing Browser strip did not expose its first close and second tab")
                }
                try await physicalClick(tabButtons[1], wobble: 1)
                guard screenBounds(tabButtons[1]) == tab else {
                    throw ProbeError("a one-point tab press moved the overflowing Browser strip")
                }
                // Selection is local. The selected chip's own close icon closes it.
                let closeSelected = try await tabControls(nil, label: closeTab)[1]
                guard screenBounds(closeSelected).map({ strip.contains($0) }) == true else {
                    throw ProbeError("the displayed tab's close icon was outside the overflowing strip")
                }
                try press(closeSelected, until: deadline, name: closeTab)
                let selected = overflowTabs.remove(at: 1)
                _ = try await observe(overflowTabs, active: 10, mutations: 15, last: 10,
                                      after: "selecting overflow tab \(selected.id) after a one-point wobble")
                trace("a one-point wobble left the overflowing strip still and selected its second tab")

                let firstClose = try await tabControls(nil, label: closeTab)[0]
                guard screenBounds(firstClose).map({ strip.contains($0) }) == true else {
                    throw ProbeError("the first remaining Close button was outside the overflowing strip")
                }
                try await physicalClick(firstClose)
                let closed = overflowTabs.removeFirst()
                _ = try await observe(overflowTabs, active: 10, mutations: 16, last: 10,
                                      after: "clicking overflow tab \(closed.id)'s Close button")
                trace("the overflowing strip delivered one physical click to its first tab's Close button")
                return nil
            }
            guard let index = closeButtons.firstIndex(where: { button in
                screenBounds(button).map { strip.contains($0) && $0.minX > strip.minX + 52 } == true
            }), index < overflowTabs.count - 1,
                  closeButtons.prefix(index).allSatisfy({ button in
                    screenBounds(button).map { strip.contains($0) } == true
                  }),
                  let before = screenBounds(closeButtons[index]) else {
                throw ProbeError("the Browser strip did not expose a tab with room to scroll")
            }
            let moving = closeButtons[index]
            let distance: CGFloat = 44
            guard let nextTab = tabButtons.first(where: { button in
                screenBounds(button).map { strip.contains($0) && $0.minX > strip.minX + distance + 16 } == true
            }), let tabBounds = screenBounds(nextTab) else {
                throw ProbeError("the Browser strip did not expose a gap beyond the Canvas resize edge")
            }
            // The neighboring tabs have a 4-point gap. Start inside that gap,
            // away from the Canvas node's outer resize handles, in the default overflow mode.
            let startPoint = CGPoint(x: dragFromTab ? tabBounds.midX : tabBounds.minX - 2,
                                     y: dragFromTab ? tabBounds.midY : strip.midY)
            let endPoint = CGPoint(x: startPoint.x - distance, y: strip.maxY + 10)
            guard strip.contains(startPoint), windowBounds.contains(endPoint), !strip.contains(endPoint) else {
                throw ProbeError("the overflow drag could not leave the strip inside the owned window")
            }
            func ownsDragStart() -> Bool {
                var raw: AXUIElement?
                guard AXUIElementCopyElementAtPosition(system, Float(startPoint.x), Float(startPoint.y), &raw) == .success,
                      var hit = raw, owns(hit, pid: pid) else { return false }
                let expected = dragFromTab ? nextTab : stripControl.element
                for _ in 0..<4 {
                    if CFEqual(hit, expected) { return true }
                    guard (dragFromTab || attribute(hit, kAXRoleAttribute) as? String != kAXButtonRole),
                          let parent = ownedElement(hit, kAXParentAttribute, pid: pid) else { return false }
                    hit = parent
                }
                return false
            }
            func dragEvent(_ type: CGEventType, at location: CGPoint) throws {
                try DisplayState().requireInputSession()
                guard hasOwnedWindow(), screenBounds(window) == windowBounds,
                      CGPreflightPostEventAccess(),
                      let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                          mouseCursorPosition: location, mouseButton: .left) else {
                    throw ProbeError("the Browser overflow drag lost its owned window")
                }
                event.flags = []
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
                event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
                event.post(tap: .cghidEventTap)
            }
            var pointer = startPoint
            var held = false
            defer {
                if CGEvent(source: nil).map({ hypot($0.location.x - pointer.x, $0.location.y - pointer.y) < 3 }) == true {
                    if held { try? dragEvent(.leftMouseUp, at: pointer) }
                    _ = CGWarpMouseCursorPosition(previousPointer)
                }
            }
            guard ownsDragStart(), CGWarpMouseCursorPosition(startPoint) == .success else {
                throw ProbeError("the overflow drag did not start on its owned Browser control")
            }
            try dragEvent(.mouseMoved, at: startPoint)
            try await clock.sleep(for: .milliseconds(60))
            try dragEvent(.leftMouseDown, at: startPoint)
            held = true
            for step in 1...6 {
                try await clock.sleep(for: .milliseconds(28))
                pointer = CGPoint(x: startPoint.x - distance * CGFloat(step) / 6, y: startPoint.y)
                try dragEvent(.leftMouseDragged, at: pointer)
            }
            func movedOnlyTabs() -> Bool {
                guard hasOwnedWindow(), screenBounds(stripControl.element) == strip,
                      let after = screenBounds(moving), after.size == before.size else { return false }
                return abs(after.minX - before.minX + distance) < 2 && abs(after.minY - before.minY) < 1
            }
            pointer = endPoint
            try dragEvent(.leftMouseDragged, at: pointer)
            do {
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(3))),
                                                failure: "the held drag did not scroll the tabs inside their stationary strip") {
                    movedOnlyTabs() ? true : nil
                }
            } catch {
                trace("overflow drag from \(startPoint) to \(endPoint): " +
                      "strip before=\(strip), after=\(String(describing: screenBounds(stripControl.element))); " +
                      "tab before=\(before), after=\(String(describing: screenBounds(moving)))")
                throw error
            }
            try dragEvent(.leftMouseUp, at: endPoint)
            held = false
            pointer = CGPoint(x: endPoint.x - 12, y: endPoint.y)
            guard windowBounds.contains(pointer) else {
                throw ProbeError("the overflow release did not leave room for a final pointer move")
            }
            try dragEvent(.mouseMoved, at: pointer)
            try await clock.sleep(for: .milliseconds(100))
            guard movedOnlyTabs() else {
                throw ProbeError("the overflow strip moved again after the pointer was released")
            }
            _ = try await observe(overflowTabs, active: 10, mutations: 14, last: 10,
                                  after: "dragging the overflow strip")
            try await requireBlankAddress()
            trace("the overflowing Browser tabs moved 44 points while their strip and document stayed fixed")

            // Press the second blank tab's Close icon immediately after releasing the drag.
            guard closeButtons.count >= 2,
                  screenBounds(closeButtons[1]).map({ strip.contains($0) }) == true else {
                throw ProbeError("the second blank tab's Close icon was outside its strip after the drag")
            }
            let closedTab = overflowTabs.remove(at: 1)
            try await physicalClick(closeButtons[1])
            _ = try await observe(overflowTabs, active: 10, mutations: 15, last: 10,
                                  after: "the first close press on overflow tab \(closedTab.id)")
            trace("the first physical close press after the overflow drag closed only tab \(closedTab.id)")
            return Int(distance)
        }
        let overflowDragPoints: Int? = verifyOverflow ? try await verifyOverflowStrip() : nil

        struct Receipt: Encodable {
            let opened: Tabs
            let afterActive: Tabs
            let afterInactive: Tabs
            let physicalCloseClicks: Int
            let pinnedTabContracts: Bool
            let middleClickCloses: Bool
            let commandLSelectsDraft: Bool
            let survivingAddress: String
            let overflowDragPoints: Int?
            let firstCloseAfterOverflowDrag: Bool
            let overflowingStripPresses: Bool?
        }
        try MacOSWindowProbe.printJSON(Receipt(opened: opened, afterActive: afterActive, afterInactive: afterInactive,
                                               physicalCloseClicks: 2, pinnedTabContracts: true,
                                               middleClickCloses: true, commandLSelectsDraft: true,
                                               survivingAddress: "", overflowDragPoints: overflowDragPoints,
                                               firstCloseAfterOverflowDrag: overflowDragPoints != nil,
                                               overflowingStripPresses: verifyPresses ? true : nil))
    }
}
