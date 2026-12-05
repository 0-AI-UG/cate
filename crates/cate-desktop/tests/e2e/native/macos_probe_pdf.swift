import AppKit
import ApplicationServices
import Carbon
import CoreGraphics
import CoreText
import CryptoKit
import Foundation

@available(macOS 14.0, *)
extension MacOSProbeInput {
    @MainActor
    static func verifyPDF(pid: Int32, report: URL, file: URL, seedDigest: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(39))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let environment = ProcessInfo.processInfo.environment
        let checkWheelRevisit = environment["CATE_NATIVE_PDF_WHEEL_REVISIT"] == "1"
        let checkGlyphs = environment["CATE_NATIVE_PDF_GLYPHS"] == "1"
        let checkFind = environment["CATE_NATIVE_PDF_FIND"] == "1"
        let checkToolbar = environment["CATE_NATIVE_PDF_TOOLBAR"] == "1"
        let checkPassword = environment["CATE_NATIVE_PDF_PASSWORD"] == "1"
        let checkInternalLink = environment["CATE_NATIVE_PDF_INTERNAL_LINK"] == "1"
        let checkCopy = environment["CATE_NATIVE_PDF_COPY"] == "1"
        let checkExternalLink = environment["CATE_NATIVE_PDF_EXTERNAL_LINK"] == "1"
        guard !checkFind || (checkGlyphs && environment["CATE_NATIVE_LARGE_PDF_FIXTURE"] != nil) else {
            throw ProbeError("PDF Find requires the ABA/BAB fixture and the embedded glyph check")
        }
        guard !(checkToolbar || checkPassword) || environment["CATE_NATIVE_LARGE_PDF_FIXTURE"] == nil else {
            throw ProbeError("PDF toolbar and password verification require the default solid-page fixture")
        }
        let dedicatedChecks = [checkInternalLink, checkCopy, checkExternalLink].count(where: { $0 })
        guard dedicatedChecks == 0 || (dedicatedChecks == 1 && !checkToolbar && !checkPassword && !checkGlyphs &&
                                       environment["CATE_NATIVE_LARGE_PDF_FIXTURE"] == nil) else {
            throw ProbeError("verify PDF link or copy interaction on its own with the small seeded document")
        }

        let filename = file.lastPathComponent
        let fixture = try Data(contentsOf: file)
        let digest = SHA256.hash(data: fixture).map { String(format: "%02x", $0) }.joined()
        guard digest == seedDigest else {
            throw ProbeError("the signed app changed the seeded PDF before preview")
        }

        func pressSidebarFiles(_ label: String) async throws {
            let sidebar = try await desktopControl("Open Workspace…", role: kAXButtonRole,
                                                   app: app, pid: pid, until: deadline, activate: true)
            let button: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(6))),
                failure: "the workspace sidebar did not expose one \(label) control"
            ) {
                try DisplayState().requireInputSession()
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, sidebar.window),
                      let header = screenBounds(sidebar.element), let bounds = screenBounds(window),
                      ownedWindowIDs(pid: pid).count == 1 else { return nil }
                var pending = [window]
                var visited: [AXUIElement] = []
                var matches: [AXUIElement] = []
                while let element = pending.popLast() {
                    guard owns(element, pid: pid), !visited.contains(where: { CFEqual($0, element) })
                    else { continue }
                    guard visited.count < 1024, pending.count < 1024 else {
                        throw ProbeError("the PDF sidebar search exceeded its Accessibility node budget")
                    }
                    visited.append(element)
                    if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
                       hasLabel(element, label), attribute(element, kAXEnabledAttribute) as? Bool == true,
                       let row = screenBounds(element), bounds.contains(row),
                       row.minY >= header.maxY, row.maxX <= header.maxX + 16 {
                        matches.append(element)
                    }
                    pending.append(contentsOf: elements(element, kAXChildrenAttribute))
                }
                return matches.count == 1 ? matches.first : nil
            }
            try press(button, until: deadline, name: label)
        }

        do {
            try await pressSidebarFiles("Show Files")
        } catch {
            tracePDFOpenState("Files sidebar", app: app, pid: pid)
            throw error
        }
        do {
            let row = try await desktopControl("Open a copy of \(filename) in the default app",
                                                role: kAXButtonRole, app: app, pid: pid, until: deadline)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1, let windowID = windows.first, let bounds = screenBounds(row.element) else {
                throw ProbeError("the listed PDF row was outside its owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: row.window,
                                                  windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: row.window, windowID: windowID,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             mouseButton: .right, deadline: deadline)
            let preview = try await desktopControl("Preview PDF", role: kAXMenuItemRole, app: app,
                                                    pid: pid, until: deadline)
            guard CFEqual(preview.window, row.window) else {
                throw ProbeError("the PDF preview menu changed its owned window")
            }
            try press(preview.element, until: deadline, name: "Preview PDF")
        }
        let surface: (window: AXUIElement, element: AXUIElement)
        do {
            surface = try await desktopControl("PDF document", role: kAXGroupRole, app: app, pid: pid,
                                               until: deadline, activate: true, maximumWait: .seconds(18))
        } catch {
            tracePDFOpenState("PDF preview", app: app, pid: pid)
            let windows = ownedWindowIDs(pid: pid)
            if windows.count == 1, let windowID = windows.first {
                try? await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("pdf-open-failed.png"), emitSummary: false,
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    desktop: true, expectedLabels: [], windowID: windowID, pixelWitness: { _, _ in true }
                )
            }
            throw error
        }
        let path = try await desktopControl(filename, role: kAXStaticTextRole, app: app, pid: pid,
                                            until: deadline, expectedValue: filename)
        let windows = ownedWindowIDs(pid: pid)
        guard CFEqual(surface.window, path.window), windows.count == 1, let windowID = windows.first,
              let outer = screenBounds(surface.window), let region = screenBounds(surface.element),
              region.width > 80, region.height > 80, outer.contains(region) else {
            throw ProbeError("the PDF did not expose a visible surface in its owned Files window")
        }
        let local = region.offsetBy(dx: -outer.minX, dy: -outer.minY)
        var nextActivation = clock.now
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                        failure: "the owned PDF preview did not become frontmost") {
            try DisplayState().requireInputSession()
            guard ownedWindowIDs(pid: pid) == [windowID], owns(surface.window, pid: pid) else { return nil }
            if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
               focusedWindow(app, pid: pid).map({ CFEqual($0, surface.window) }) == true {
                return true
            }
            if clock.now >= nextActivation {
                _ = NSRunningApplication(processIdentifier: pid)?.activate()
                _ = AXUIElementPerformAction(surface.window, kAXRaiseAction as CFString)
                nextActivation = clock.now.advanced(by: .milliseconds(500))
            }
            return nil
        }

        var captureScale: CGFloat = 1
        var firstPageWidth = 0
        var passwordLabel: [Bool]?
        var linkTarget: CGPoint?
        var copyRange: (CGPoint, CGPoint)?
        func sample(_ name: String, first: Bool, last: Bool, previous: Bool = false,
                    acceptFirstWidth: ((Int) -> Bool)? = nil, passwordPrompt: Bool = false,
                    timeout: Duration) async throws {
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(name), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: timeout)),
                desktop: true, expectedLabels: [], windowID: windowID,
                pixelWitness: { image, window in
                    try DisplayState().requireInputSession()
                    let foreground = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
                    let sameWindow = ownedWindowIDs(pid: pid) == [windowID]
                    let focused = focusedWindow(app, pid: pid).map({ CFEqual($0, surface.window) }) == true
                    guard foreground, sameWindow, focused,
                          window.size == outer.size else {
                        throw ProbeError("the owned Files window changed during PDF sampling: "
                                         + "foreground=\(foreground), same window=\(sameWindow), "
                                         + "focused=\(focused), expected size=\(outer.size), sampled size=\(window.size)")
                    }
                    let current = local.offsetBy(dx: window.minX, dy: window.minY)
                    let colors = try pdfColors(in: image, window: window, region: current,
                                               checkGlyphs: checkGlyphs, checkToolbar: checkToolbar,
                                               passwordPrompt: passwordPrompt,
                                               findLink: (checkInternalLink || checkExternalLink) && first,
                                               findCopyRange: checkCopy && first)
                    let hasExpectedPage = previous ? colors.previous : (colors.first == first && colors.last == last)
                    guard hasExpectedPage,
                          !(first || last || previous) || colors.toolbarGlyph,
                          acceptFirstWidth?(colors.firstWidth) != false else {
                        return false
                    }
                    if passwordPrompt {
                        guard let currentLabel = colors.passwordLabel else { return false }
                        if let passwordLabel,
                           zip(currentLabel, passwordLabel).count(where: { $0.0 != $0.1 }) < 16 {
                            return false
                        }
                        passwordLabel = currentLabel
                    }
                    if (checkInternalLink || checkExternalLink) && first {
                        guard let point = colors.linkTarget, current.contains(point) else { return false }
                        linkTarget = point
                    }
                    if checkCopy && first {
                        guard let range = colors.copyRange, current.contains(range.0), current.contains(range.1),
                              range.1.x - range.0.x >= 40, abs(range.1.y - range.0.y) <= 8 else { return false }
                        copyRange = range
                    }
                    captureScale = CGFloat(image.width) / window.width
                    firstPageWidth = colors.firstWidth
                    // The fixture repeats three separate letter outlines. Missing-glyph
                    // boxes touch across the row and project onto one band instead.
                    return !checkGlyphs || ((!first || colors.firstBands == 3) && (!last || colors.lastBands == 3))
                }
            )
        }

        if checkPassword {
            try await sample("pdf-password-prompt.png", first: false, last: false,
                             passwordPrompt: true, timeout: .seconds(12))
            trace("native PDF displayed the password prompt with the pages locked")
        } else {
            try await sample("pdf-first.png", first: true, last: false, timeout: .seconds(checkFind ? 17 : 12))
            trace("native Files preview rendered the first PDF page and the sidebar toolbar glyph")
        }

        func currentPDFDocument() -> AXUIElement? {
            guard ownedWindowIDs(pid: pid) == [windowID],
                  let window = focusedWindow(app, pid: pid), CFEqual(window, surface.window),
                  let document = try? unique(in: window, pid: pid, role: kAXGroupRole, label: "PDF document"),
                  screenBounds(document) == region else { return nil }
            return document
        }
        func stillOwnsPDF() -> Bool {
            currentPDFDocument() != nil
        }
        func clickPDF(_ point: CGPoint) async throws {
            try await postPDFClick(point, pid: pid, windowID: windowID, region: region,
                                   until: deadline, stillOwned: stillOwnsPDF)
        }
        func documentIsFocused() -> Bool {
            guard let document = currentPDFDocument() else { return false }
            if attribute(document, kAXFocusedAttribute) as? Bool == true { return true }
            return ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
                .map { CFEqual($0, document) } == true
        }
        func accessibilityReportsWindowOnly() -> Bool {
            guard stillOwnsPDF(),
                  let global = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid),
                  CFEqual(global, surface.window),
                  let preview = try? unique(in: surface.window, pid: pid, role: kAXGroupRole, label: "PDF preview")
            else { return false }
            return attribute(preview, kAXFocusedAttribute) as? Bool != true
        }
        func traceFocus(_ step: String) {
            let document = currentPDFDocument().flatMap { attribute($0, kAXFocusedAttribute) as? Bool }
            let preview = try? unique(in: surface.window, pid: pid, role: kAXGroupRole, label: "PDF preview")
            let anchor = preview.flatMap { attribute($0, kAXFocusedAttribute) as? Bool }
            let local = "preview=\(anchor.map(String.init) ?? "unavailable"), "
                + "document=\(document.map(String.init) ?? "unavailable")"
            guard let focus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid) else {
                trace("\(step) PDF focus: \(local), no owned global Accessibility element")
                return
            }
            let role = attribute(focus, kAXRoleAttribute) as? String ?? "unavailable"
            let label = attribute(focus, kAXTitleAttribute) as? String
                ?? attribute(focus, kAXDescriptionAttribute) as? String ?? "unavailable"
            trace("\(step) PDF focus: \(local), global role=\(role), label=\(label)")
        }

        func scrollPDF(toStart: Bool) async throws {
            guard let document = currentPDFDocument() else {
                throw ProbeError("the owned PDF surface changed before scrolling")
            }
            try await postPDFWheel(app: app, pid: pid, surface: (surface.window, document), windowID: windowID,
                                   region: region, toStart: toStart,
                                   until: min(deadline, clock.now.advanced(by: .seconds(3))))
        }
        func returnToFiles() async throws {
            try await pressSidebarFiles("Browse Files")
            let returned = try await desktopControl("Open a copy of \(filename) in the default app",
                                                    role: kAXButtonRole, app: app, pid: pid, until: deadline)
            guard CFEqual(returned.window, surface.window),
                  try unique(in: returned.window, pid: pid, role: kAXGroupRole, label: "PDF document") == nil,
                  try Data(contentsOf: file) == fixture else {
                throw ProbeError("Browse Files did not retire the preview and preserve the original PDF")
            }
            try await sample("pdf-closed.png", first: false, last: false, timeout: .seconds(4))
        }
        if checkWheelRevisit {
            try await scrollPDF(toStart: false)
            try await sample("pdf-wheel-last.png", first: false, last: true, timeout: .seconds(10))
            trace("native wheel input moved the original PDF page out of view")
            try await scrollPDF(toStart: true)
            try await sample("pdf-wheel-return.png", first: true, last: false, timeout: .seconds(10))
            trace("native wheel input restored the original PDF page pixels in the same view")
            try await returnToFiles()
            try MacOSWindowProbe.printJSON(["passed": true, "pdfWheelRevisit": true, "returnedToFiles": true])
            return
        }

        guard !documentIsFocused() else {
            throw ProbeError("the PDF document received focus before Tab")
        }
        traceFocus("Before Tab")
        try postPDFKeys([(CGKeyCode(kVK_Tab), nil)], pid: pid, stillOwned: stillOwnsPDF)
        var exactAXFocus = true
        do {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(3))),
                                            failure: "Tab did not enter the PDF document") {
                documentIsFocused() ? true : nil
            }
        } catch {
            traceFocus("After Tab")
            guard checkFind, accessibilityReportsWindowOnly() else { throw error }
            // macOS sometimes exposes only the window despite GPUI focusing
            // the document. Require the exact PDF's End pixels as the witness.
            exactAXFocus = false
        }
        func documentAcceptsKeys() -> Bool {
            documentIsFocused() || (!exactAXFocus && accessibilityReportsWindowOnly())
        }
        if checkPassword {
            func submitPassword(_ value: String) throws {
                let keys: [(CGKeyCode, UInt16?)] = try value.map {
                    (try layoutKeyCode(for: $0), String($0).utf16.first)
                }
                try postPDFKeys(keys + [(CGKeyCode(kVK_Return), nil)], pid: pid,
                                stillOwned: documentAcceptsKeys)
            }
            try submitPassword("wrong")
            try await sample("pdf-password-rejected.png", first: false, last: false,
                             passwordPrompt: true, timeout: .seconds(6))
            try submitPassword(pdfFixturePassword)
            try await sample("pdf-first.png", first: true, last: false, timeout: .seconds(8))
            trace("native PDF rejected the wrong password and rendered the first page after the fixture password")
        }
        try postPDFKeys([(CGKeyCode(kVK_End), nil)], pid: pid, stillOwned: documentAcceptsKeys)
        try await sample("pdf-keyboard-last.png", first: false, last: true, timeout: .seconds(6))
        trace("Tab focused the owned PDF document and End displayed its last page")

        if checkToolbar {
            guard region.width * captureScale > 690 else {
                throw ProbeError("the PDF viewport is too narrow for the page navigation toolbar")
            }
            // PDF.js hides both page arrows at 690 px. In its wide layout,
            // the two glyphs follow the sidebar, spacer, and Find button.
            let toolbarY = region.minY + 16 / captureScale
            try await clickPDF(CGPoint(x: region.minX + 82 / captureScale, y: toolbarY))
            try await sample("pdf-toolbar-previous.png", first: false, last: false, previous: true,
                             timeout: .seconds(5))
            try await clickPDF(CGPoint(x: region.minX + 101 / captureScale, y: toolbarY))
            try await sample("pdf-toolbar-next.png", first: false, last: true, timeout: .seconds(5))
            trace("native PDF toolbar moved from the last page to its previous page and back")
        }

        try await scrollPDF(toStart: true)
        try await sample("pdf-scrolled.png", first: true, last: false, timeout: .seconds(10))
        trace("native wheel input scrolled the owned PDF back to its first page")

        if checkInternalLink {
            guard let target = linkTarget else {
                throw ProbeError("the first PDF page did not expose the fixture's internal link marker")
            }
            try await clickPDF(target)
            try await sample("pdf-internal-link-last.png", first: false, last: true, timeout: .seconds(6))
            trace("the in-document PDF link displayed the last page in the same owned preview")
        }

        if checkCopy {
            guard let range = copyRange else {
                throw ProbeError("the first PDF page did not expose both text selection markers")
            }
            try await verifyPDFCopy(range, pid: pid, windowID: windowID, region: region,
                                    until: deadline, stillOwned: stillOwnsPDF)
            trace("the owned PDF text selection copied exactly the fixture line to the pasteboard")
        }

        if checkExternalLink {
            guard let target = linkTarget else {
                throw ProbeError("the first PDF page did not expose the fixture's external link marker")
            }
            try await clickPDF(target)
            try await verifyPDFExternalLink(app: app, window: surface.window, pid: pid, until: deadline)
            guard try Data(contentsOf: file) == fixture else {
                throw ProbeError("the external PDF link changed the original document")
            }
            trace("the owned PDF annotation opened the native link prompt and then the exact loopback address in Cate")
            try MacOSWindowProbe.printJSON([
                "passed": true, "pdfPixels": true, "pdfKeyboardAXFocus": exactAXFocus,
                "pdfExternalLink": true,
            ])
            return
        }

        if checkToolbar {
            let initialWidth = firstPageWidth
            let toolbarY = region.minY + 16 / captureScale
            try await clickPDF(CGPoint(x: region.midX + 9 / captureScale, y: toolbarY))
            try await sample("pdf-toolbar-zoom-in.png", first: true, last: false,
                             acceptFirstWidth: { $0 * 100 >= initialWidth * 108 }, timeout: .seconds(5))
            let zoomedWidth = firstPageWidth
            try await clickPDF(CGPoint(x: region.midX - 9 / captureScale, y: toolbarY))
            try await sample("pdf-toolbar-zoom-out.png", first: true, last: false,
                             acceptFirstWidth: { $0 * 100 <= zoomedWidth * 92 }, timeout: .seconds(5))
            trace("native PDF toolbar zoom changed the first page width from \(initialWidth) "
                  + "to \(zoomedWidth) and back to \(firstPageWidth) pixels")
        }

        if checkFind {
            try postPDFKeys([(CGKeyCode(kVK_End), nil)], pid: pid, stillOwned: documentAcceptsKeys)
            try await sample("pdf-find-start.png", first: false, last: true, timeout: .seconds(6))

            // The pinned viewer paints CSS pixels into the surface at its backing scale.
            // Its left toolbar spacer collapses at 690px.
            let findButtonX: CGFloat = region.width * captureScale <= 690 ? 34 : 64
            let toolbar = CGPoint(x: region.minX + findButtonX / captureScale,
                                  y: region.minY + 16 / captureScale)
            let field = CGPoint(x: region.minX + 135 / captureScale, y: region.minY + 51 / captureScale)
            for point in [toolbar, field] {
                try await clickPDF(point)
            }

            // The fixture draws A and B but maps them to Ω and π for search.
            let omega: (CGKeyCode, UInt16?) = (try layoutKeyCode(for: "a"), 0x03A9)
            let pi: (CGKeyCode, UInt16?) = (try layoutKeyCode(for: "b"), 0x03C0)
            let delete: (CGKeyCode, UInt16?) = (CGKeyCode(kVK_Delete), nil)
            try postPDFKeys([omega, pi, omega], pid: pid, stillOwned: stillOwnsPDF)
            try await sample("pdf-find-aba.png", first: true, last: false, timeout: .seconds(6))
            try postPDFKeys([delete, delete, delete, pi, omega, pi], pid: pid, stillOwned: stillOwnsPDF)
            try await sample("pdf-find-bab.png", first: false, last: true, timeout: .seconds(6))
            trace("native PDF Find followed ΩπΩ to the first page and πΩπ to the last page")
        }

        try await returnToFiles()
        var result = [
            "passed": true, "pdfPixels": true, "pdfToolbarGlyph": true,
            "pdfKeyboardFocus": true, "pdfKeyboardNavigation": true,
            "pdfKeyboardAXFocus": exactAXFocus,
            "pdfWheelScroll": true, "returnedToFiles": true,
        ]
        if checkGlyphs { result["pdfEmbeddedGlyphs"] = true }
        if checkFind { result["pdfFind"] = true }
        if checkPassword { result["pdfPassword"] = true }
        if checkInternalLink { result["pdfInternalLink"] = true }
        if checkCopy { result["pdfCopy"] = true }
        if checkToolbar {
            result["pdfToolbarPageNavigation"] = true
            result["pdfToolbarZoom"] = true
        }
        try MacOSWindowProbe.printJSON(result)
    }

    private static let pdfFirst = [218, 47, 105]
    private static let pdfPrevious = [138, 80, 164]
    private static let pdfLast = [29, 181, 153]
    private static let pdfInternalLinkColor = [243, 181, 31]
    private static let pdfCopyMarkerColors = [[30, 190, 242], [248, 229, 46]]
    private static let pdfCopyText = "CATE SELECTION"
    private static let pdfExternalLinkAddress = "http://127.0.0.1:9/native-pdf-link"
    private static let pdfFixturePassword = "catepdf"

    static func writePDFSeed() throws {
        let environment = ProcessInfo.processInfo.environment
        let protected = environment["CATE_NATIVE_PDF_PASSWORD"] == "1"
        let internalLink = environment["CATE_NATIVE_PDF_INTERNAL_LINK"] == "1"
        let externalLink = environment["CATE_NATIVE_PDF_EXTERNAL_LINK"] == "1"
        let selection = environment["CATE_NATIVE_PDF_COPY"] == "1"
        try FileHandle.standardOutput.write(contentsOf: pdfFixture(
            protected: protected, internalLink: internalLink, externalLink: externalLink, selection: selection))
    }

    @MainActor
    private static func postPDFClick(_ location: CGPoint, pid: Int32, windowID: CGWindowID,
                                     region: CGRect, until deadline: ContinuousClock.Instant,
                                     stillOwned: @MainActor () -> Bool) async throws {
        try DisplayState().requireInputSession()
        let clock = ContinuousClock()
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var hit: AXUIElement?
        guard clock.now < deadline, stillOwned(), CGPreflightPostEventAccess(), region.contains(location),
              AXUIElementCopyElementAtPosition(system, Float(location.x), Float(location.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true,
              let pointer = CGEvent(source: nil)?.location,
              CGWarpMouseCursorPosition(location) == .success else {
            throw ProbeError("the PDF surface did not expose a safe click target")
        }
        let target = CGRect(x: location.x - 2, y: location.y - 2, width: 4, height: 4)
        defer {
            if CGEvent(source: nil).map({ target.contains($0.location) }) == true {
                _ = CGWarpMouseCursorPosition(pointer)
            }
        }
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            guard stillOwned(), CGEvent(source: nil).map({ target.contains($0.location) }) == true,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("the owned PDF surface changed before the click")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
            event.post(tap: .cghidEventTap)
        }
        try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(200))))
    }

    @MainActor
    private static func postPDFKeys(_ keys: [(CGKeyCode, UInt16?)], pid: Int32, flags: CGEventFlags = [],
                                    stillOwned: @MainActor () -> Bool) throws {
        for (code, character) in keys {
            try DisplayState().requireInputSession()
            guard stillOwned(), CGPreflightPostEventAccess(),
                  let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
                  let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
                throw ProbeError("the owned PDF surface or focus changed before posting a key")
            }
            down.flags = flags
            up.flags = flags
            if var character {
                down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
            }
            down.postToPid(pid)
            up.postToPid(pid)
        }
    }

    @MainActor
    private static func verifyPDFCopy(_ range: (CGPoint, CGPoint), pid: Int32, windowID: CGWindowID,
                                      region: CGRect, until deadline: ContinuousClock.Instant,
                                      stillOwned: @MainActor () -> Bool) async throws {
        let clock = ContinuousClock()
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        try DisplayState().requireInputSession()
        guard CGPreflightPostEventAccess(), let previous = CGEvent(source: nil)?.location else {
            throw ProbeError("physical input is unavailable for the PDF text selection")
        }
        func send(_ type: CGEventType, at point: CGPoint) throws {
            var hit: AXUIElement?
            try DisplayState().requireInputSession()
            guard clock.now < deadline, stillOwned(), region.contains(point),
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  CGWarpMouseCursorPosition(point) == .success,
                  let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                      mouseButton: .left) else {
                throw ProbeError("the PDF selection gesture left its owned viewport")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(windowID))
            event.post(tap: .cghidEventTap)
        }
        var location = range.0
        var pressed = false
        defer {
            if CGEvent(source: nil).map({ hypot($0.location.x - location.x, $0.location.y - location.y) < 3 }) == true {
                if pressed { try? send(.leftMouseUp, at: location) }
                _ = CGWarpMouseCursorPosition(previous)
            }
        }
        try send(.mouseMoved, at: location)
        try await clock.sleep(for: .milliseconds(50))
        try send(.leftMouseDown, at: location)
        pressed = true
        for step in 1...8 {
            try await clock.sleep(for: .milliseconds(20))
            let progress = CGFloat(step) / 8
            let point = CGPoint(x: range.0.x + (range.1.x - range.0.x) * progress,
                                y: range.0.y + (range.1.y - range.0.y) * progress)
            try send(.leftMouseDragged, at: point)
            location = point
        }
        try send(.leftMouseUp, at: location)
        pressed = false
        try await clock.sleep(for: .milliseconds(200))

        let pasteboard = NSPasteboard.general
        let saved = try ProbeClipboardSnapshot(pasteboard)
        try postPDFKeys([(try layoutKeyCode(for: "c"), nil)], pid: pid, flags: .maskCommand, stillOwned: stillOwned)
        let (change, copied): (Int, String) = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(5))),
            failure: "Command-C did not copy from the owned PDF document"
        ) {
            let change = pasteboard.changeCount
            guard change != saved.changeCount, let copied = pasteboard.string(forType: .string),
                  pasteboard.changeCount == change else { return nil }
            return (change, copied)
        }
        let trimmed = copied.trimmingCharacters(in: .whitespacesAndNewlines)
        let isFixtureText = !trimmed.isEmpty && pdfCopyText.contains(trimmed)
        if isFixtureText { try saved.restore(pasteboard, after: change) }
        guard copied == pdfCopyText else {
            throw ProbeError("the PDF selection did not copy the full fixture line")
        }
    }

    @MainActor
    private static func verifyPDFExternalLink(app: AXUIElement, window: AXUIElement, pid: Int32,
                                              until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        func promptButton() throws -> AXUIElement? {
            let children = elements(window, kAXChildrenAttribute)
            let sheets = elements(window, "AXSheets")
                + children.filter { attribute($0, kAXRoleAttribute) as? String == kAXSheetRole }
            for sheet in sheets where owns(sheet, pid: pid) {
                guard try unique(in: sheet, pid: pid, role: kAXStaticTextRole, label: "Open link") != nil,
                      try unique(in: sheet, pid: pid, role: kAXButtonRole, label: "In System Browser") != nil,
                      try unique(in: sheet, pid: pid, role: kAXButtonRole, label: "Cancel") != nil else { continue }
                if let button = try unique(in: sheet, pid: pid, role: kAXButtonRole, label: "In Cate") {
                    return button
                }
            }
            return nil
        }
        let button: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the external PDF annotation did not ask where to open"
        ) { try promptButton() }
        try press(button, until: deadline, name: "In Cate")
        enum BrowserOpening {
            case picker(AXUIElement)
            case opened
        }
        let placementLabel = "Create new browser at position 1"
        let opening: BrowserOpening = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "In Cate did not offer Browser placement or open the exact loopback address"
        ) {
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true else { return nil }
            if let spot = try unique(in: window, pid: pid, role: kAXButtonRole, label: placementLabel) {
                return .picker(spot)
            }
            if try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address",
                          expectedValue: pdfExternalLinkAddress) != nil {
                return .opened
            }
            return nil
        }
        if case .picker(let spot) = opening {
            try press(spot, until: deadline, name: placementLabel)
        }
        let browser = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                               until: deadline, expectedValue: pdfExternalLinkAddress)
        guard CFEqual(browser.window, window),
              try unique(in: window, pid: pid, role: kAXGroupRole, label: "PDF document") == nil else {
            throw ProbeError("In Cate did not close the PDF preview and open the link in the original window")
        }
    }

    private static func drawPDFSelectionFixture(in context: CGContext, page: CGRect) {
        let font = CTFontCreateWithName("Menlo" as CFString, 28, nil)
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
        ]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: pdfCopyText, attributes: attributes))
        let lineWidth = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
        let advance = lineWidth / CGFloat(pdfCopyText.count)
        let baseline = CGPoint(x: page.midX - lineWidth / 2, y: 545)
        let targets = [baseline.x + advance / 4, baseline.x + lineWidth - advance / 4]
        for (x, color) in zip(targets, pdfCopyMarkerColors) {
            context.setFillColor(red: CGFloat(color[0]) / 255, green: CGFloat(color[1]) / 255,
                                 blue: CGFloat(color[2]) / 255, alpha: 1)
            context.fill(CGRect(x: x - 5, y: baseline.y + 3, width: 10, height: 13))
        }
        context.textPosition = baseline
        CTLineDraw(line, context)
    }

    @MainActor
    private static func tracePDFOpenState(_ phase: String, app: AXUIElement, pid: Int32) {
        let windows = elements(app, kAXWindowsAttribute).filter { owns($0, pid: pid) }
        let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
        trace("\(phase) timeout: frontmost=\(frontmost), owned windows=\(ownedWindowIDs(pid: pid).count), "
              + "Accessibility windows=\(windows.count)")
        guard windows.count == 1, let window = windows.first else {
            return
        }
        var pending = [window]
        var labels: [String] = []
        for _ in 0..<128 {
            guard let element = pending.popLast() else { break }
            guard owns(element, pid: pid) else { continue }
            for name in [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute] {
                guard let text = attribute(element, name) as? String, !text.isEmpty else { continue }
                if text.hasPrefix("Could not preview the PDF.") ||
                    text.hasPrefix("Connecting to the workspace runtime") {
                    trace("\(phase) status: \(text)")
                }
                let label = String(text.prefix(120))
                if labels.count < 16 && !labels.contains(label) {
                    labels.append(label)
                }
            }
            pending.append(contentsOf: elements(element, kAXChildrenAttribute).prefix(128 - pending.count).reversed())
        }
        trace("\(phase) owned Accessibility labels: \(labels)")
    }

    private static func pdfFixture(protected: Bool, internalLink: Bool, externalLink: Bool,
                                   selection: Bool) throws -> Data {
        let data = NSMutableData()
        var page = CGRect(x: 0, y: 0, width: 540, height: 720)
        let encryption: [String: Any] = [
            kCGPDFContextOwnerPassword as String: "catepdfowner",
            kCGPDFContextUserPassword as String: pdfFixturePassword,
            kCGPDFContextEncryptionKeyLength as String: 128,
        ]
        guard let consumer = CGDataConsumer(data: data as CFMutableData),
              let context = CGContext(consumer: consumer, mediaBox: &page,
                                      protected ? encryption as CFDictionary : nil) else {
            throw ProbeError("could not create the private PDF fixture")
        }
        let destination = "last-page" as CFString
        let colors = [pdfFirst, [96, 103, 126], pdfPrevious, pdfLast]
        for (index, color) in colors.enumerated() {
            context.beginPDFPage(nil)
            context.setFillColor(red: CGFloat(color[0]) / 255, green: CGFloat(color[1]) / 255,
                                 blue: CGFloat(color[2]) / 255, alpha: 1)
            context.fill(page.insetBy(dx: 24, dy: 24))
            if (internalLink || externalLink) && index == 0 {
                let marker = CGRect(x: 180, y: 500, width: 180, height: 90)
                context.setFillColor(red: CGFloat(pdfInternalLinkColor[0]) / 255,
                                     green: CGFloat(pdfInternalLinkColor[1]) / 255,
                                     blue: CGFloat(pdfInternalLinkColor[2]) / 255, alpha: 1)
                context.fill(marker)
                if externalLink {
                    guard let url = URL(string: pdfExternalLinkAddress) else {
                        throw ProbeError("the loopback PDF annotation fixture URL is invalid")
                    }
                    context.setURL(url as CFURL, for: marker)
                } else {
                    context.setDestination(destination, for: marker)
                }
            }
            if selection && index == 0 { drawPDFSelectionFixture(in: context, page: page) }
            if internalLink && index == colors.count - 1 {
                context.addDestination(destination, at: CGPoint(x: 0, y: page.maxY))
            }
            context.endPDFPage()
        }
        context.closePDF()
        let fixture = data as Data
        if protected {
            guard let provider = CGDataProvider(data: fixture as CFData),
                  let document = CGPDFDocument(provider), document.isEncrypted, !document.isUnlocked else {
                throw ProbeError("the private password fixture was not encrypted and locked")
            }
        }
        return fixture
    }

    private static func pdfColors(in image: CGImage, window: CGRect, region: CGRect,
                                  checkGlyphs: Bool, checkToolbar: Bool, passwordPrompt: Bool,
                                  findLink: Bool, findCopyRange: Bool) throws
        -> (first: Bool, last: Bool, previous: Bool, toolbarGlyph: Bool,
            firstBands: Int, lastBands: Int, firstWidth: Int, passwordLabel: [Bool]?,
            linkTarget: CGPoint?, copyRange: (CGPoint, CGPoint)?) {
        guard window.contains(region), (8...2048).contains(image.width), (8...2048).contains(image.height),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: image.width, height: image.height,
                                      bitsPerComponent: 8, bytesPerRow: image.width * 4, space: space,
                                      bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                          CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = context.data else {
            throw ProbeError("could not sample the native PDF surface")
        }
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        let xScale = CGFloat(image.width) / window.width
        let yScale = CGFloat(image.height) / window.height
        let startX = max(0, Int((region.minX - window.minX) * xScale))
        let startY = max(0, Int((region.minY - window.minY) * yScale))
        let endX = min(image.width, Int((region.maxX - window.minX) * xScale))
        let endY = min(image.height, Int((region.maxY - window.minY) * yScale))
        var first = 0
        var last = 0
        var previous = 0
        var firstWidth = 0
        let middleY = (startY + endY) / 2
        let middleHeight = (endY - startY) / 6
        var firstColumns = Set<Int>()
        var lastColumns = Set<Int>()
        var linkSamples = 0
        var linkX = 0
        var linkY = 0
        var copyMarkers = Array(repeating: (samples: 0, x: 0, y: 0), count: pdfCopyMarkerColors.count)
        for y in stride(from: startY, to: endY, by: 4) {
            var firstInRow = 0
            for x in stride(from: startX, to: endX, by: 4) {
                let offset = 4 * (y * image.width + x)
                guard bytes[offset + 3] >= 250 else { continue }
                if (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - pdfFirst[$0]) <= 12 }) {
                    first += 1
                    firstInRow += 1
                    if checkGlyphs { firstColumns.insert(x) }
                }
                if (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - pdfLast[$0]) <= 12 }) {
                    last += 1
                    if checkGlyphs { lastColumns.insert(x) }
                }
                if checkToolbar, abs(y - middleY) <= middleHeight,
                   (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - pdfPrevious[$0]) <= 12 }) {
                    previous += 1
                }
                if findLink, (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - pdfInternalLinkColor[$0]) <= 12 }) {
                    linkSamples += 1
                    linkX += x
                    linkY += y
                }
                if findCopyRange {
                    for (index, color) in pdfCopyMarkerColors.enumerated()
                        where (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - color[$0]) <= 12 }) {
                        copyMarkers[index].samples += 1
                        copyMarkers[index].x += x
                        copyMarkers[index].y += y
                    }
                }
            }
            firstWidth = max(firstWidth, firstInRow * 4)
        }
        // PDF.js centers its 16px sidebar glyph in the first toolbar button.
        // The outline, divider and clear right interior distinguish it from a filled mask box.
        func luma(_ x: Int, _ y: Int) -> Int {
            let offset = 4 * (y * image.width + x)
            return (Int(bytes[offset]) + Int(bytes[offset + 1]) + Int(bytes[offset + 2])) / 3
        }
        var toolbarGlyph = false
        if endX > startX + 29 && endY > startY + 26 {
            for x in (startX + 7)...(startX + 11) {
                for y in (startY + 6)...(startY + 12) {
                    let background = luma(startX + 2, y + 7)
                    if abs(luma(x + 10, y + 2) - background) > 48,
                       abs(luma(x + 7, y + 7) - background) > 48,
                       abs(luma(x + 10, y + 13) - background) > 48,
                       abs(luma(x + 11, y + 7) - background) < 24 {
                        toolbarGlyph = true
                    }
                }
            }
        }
        let firstBands = firstColumns.count(where: { !firstColumns.contains($0 - 4) })
        let lastBands = lastColumns.count(where: { !lastColumns.contains($0 - 4) })
        var passwordLabel: [Bool]?
        if passwordPrompt {
            let middleX = (startX + endX) / 2
            let buttonLeft = middleX + Int(8 * xScale)
            let buttonRight = min(endX, middleX + Int(60 * xScale))
            let buttonTop = middleY + Int(7 * yScale)
            let buttonBottom = min(endY, middleY + Int(35 * yScale))
            var blue = 0
            for y in stride(from: buttonTop, to: buttonBottom, by: 2) {
                for x in stride(from: buttonLeft, to: buttonRight, by: 2) {
                    let offset = 4 * (y * image.width + x)
                    let (r, g, b) = (Int(bytes[offset]), Int(bytes[offset + 1]), Int(bytes[offset + 2]))
                    if b > 180, b - r > 120, g - r > 45 { blue += 1 }
                }
            }
            // The centered password dialog places its primary button under
            // the field. Read the label separately, above the blinking caret.
            if blue >= 24 {
                let background = luma(middleX, max(startY, middleY - Int(26 * yScale)))
                let labelLeft = max(startX, middleX - Int(85 * xScale))
                let labelRight = min(endX, middleX + Int(85 * xScale))
                let labelTop = max(startY, middleY - Int(35 * yScale))
                let labelBottom = middleY - Int(10 * yScale)
                var label: [Bool] = []
                for y in stride(from: labelTop, to: labelBottom, by: 2) {
                    for x in stride(from: labelLeft, to: labelRight, by: 2) {
                        label.append(abs(luma(x, y) - background) >= 90)
                    }
                }
                if label.count(where: { $0 }) >= 10 { passwordLabel = label }
            }
        }
        func sampledPoint(_ x: Int, _ y: Int, count: Int) -> CGPoint {
            CGPoint(x: window.minX + CGFloat(x) / CGFloat(count) / xScale,
                    y: window.minY + CGFloat(y) / CGFloat(count) / yScale)
        }
        let linkTarget = linkSamples >= 100 ? sampledPoint(linkX, linkY, count: linkSamples) : nil
        let copyPoints = copyMarkers.compactMap { marker in
            marker.samples >= 3 ? sampledPoint(marker.x, marker.y, count: marker.samples) : nil
        }
        let copyRange = copyPoints.count == 2 ? (copyPoints[0], copyPoints[1]) : nil
        return (first >= 100, last >= 100, previous >= 100, toolbarGlyph,
                firstBands, lastBands, firstWidth, passwordLabel, linkTarget, copyRange)
    }

    @MainActor
    private static func postPDFWheel(app: AXUIElement, pid: Int32,
                                     surface: (window: AXUIElement, element: AXUIElement),
                                     windowID: CGWindowID, region: CGRect, toStart: Bool,
                                     until deadline: ContinuousClock.Instant) async throws {
        let location = CGPoint(x: region.midX, y: region.midY)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        let clock = ContinuousClock()
        var nextActivation = clock.now
        let pointer: CGPoint = try await waitFor(until: deadline,
                                                failure: "the PDF surface did not expose a safe native wheel target") {
            try DisplayState().requireInputSession()
            guard CGPreflightPostEventAccess(), ownedWindowIDs(pid: pid) == [windowID],
                  screenBounds(surface.element) == region else {
                return nil
            }
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  focusedWindow(app, pid: pid).map({ CFEqual($0, surface.window) }) == true else {
                if clock.now >= nextActivation {
                    _ = NSRunningApplication(processIdentifier: pid)?.activate()
                    _ = AXUIElementPerformAction(surface.window, kAXRaiseAction as CFString)
                    nextActivation = clock.now.advanced(by: .milliseconds(500))
                }
                return nil
            }
            var hit: AXUIElement?
            guard AXUIElementCopyElementAtPosition(system, Float(location.x), Float(location.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true else {
                return nil
            }
            return CGEvent(source: nil)?.location
        }
        let pixels = Int32(min(8_000, (region.height * 6).rounded(.up)))
        var hit: AXUIElement?
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
              focusedWindow(app, pid: pid).map({ CFEqual($0, surface.window) }) == true,
              ownedWindowIDs(pid: pid) == [windowID], screenBounds(surface.element) == region,
              AXUIElementCopyElementAtPosition(system, Float(location.x), Float(location.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true,
              let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                  wheel1: toStart ? pixels : -pixels, wheel2: 0, wheel3: 0),
              CGWarpMouseCursorPosition(location) == .success else {
            throw ProbeError("the owned PDF surface changed before scrolling")
        }
        let target = CGRect(x: location.x - 2, y: location.y - 2, width: 4, height: 4)
        defer {
            if CGEvent(source: nil).map({ target.contains($0.location) }) == true {
                _ = CGWarpMouseCursorPosition(pointer)
            }
        }
        event.location = location
        event.flags = []
        event.post(tap: .cghidEventTap)
        try await ContinuousClock().sleep(for: .milliseconds(120))
    }
}
