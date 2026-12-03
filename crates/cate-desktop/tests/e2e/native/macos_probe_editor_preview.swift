import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers
import Vision

private struct MarkdownScrollbarDrag: Encodable {
    let zoomPercent: Int
    let codeWidthPoints: CGFloat
    let thumbMovementPoints: CGFloat
}

private struct CanvasMarkdownReceipt: Encodable {
    let markdownContainer: String
    let markdownCopyBytes: Int
    let markdownPhysicalCopyClicks: Int
    let markdownScrollbarDrags: [MarkdownScrollbarDrag]
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyCanvasMarkdown(pid: Int32, report: URL, container: String) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(45))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await pressDesktopControl("Open File", app: app, pid: pid, until: deadline, activate: true)
        let preview = try await desktopControl("Close Preview", role: kAXButtonRole, app: app, pid: pid,
                                                 until: deadline)
        let window = preview.window
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1, let windowID = windows.first else {
            throw ProbeError("the Canvas Markdown fixture requires one visible owned window")
        }
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)

        func isForeground() -> Bool {
            ownedWindowIDs(pid: pid) == windows &&
                focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true
        }
        func control(_ label: String, role: String) async throws -> AXUIElement {
            let found = try await desktopControl(label, role: role, app: app, pid: pid,
                                                 until: min(deadline, clock.now.advanced(by: .seconds(5))))
            guard CFEqual(found.window, window) else {
                throw ProbeError("\(label) did not belong to the owned Canvas Markdown window")
            }
            return found.element
        }
        func pointer(from start: CGPoint, to end: CGPoint? = nil, in target: CGRect,
                     wheelLines: Int32? = nil) async throws {
            guard let previous = CGEvent(source: nil)?.location, target.contains(start),
                  end.map(target.contains) != false else {
                throw ProbeError("the Markdown pointer input target was outside its control")
            }
            func owned(_ point: CGPoint) -> Bool {
                var hit: AXUIElement?
                return isForeground() && screenBounds(window)?.contains(target) == true &&
                    AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success &&
                    hit.map { owns($0, pid: pid) } == true
            }
            func send(_ type: CGEventType, at point: CGPoint) throws {
                try DisplayState().requireInputSession()
                guard owned(point), CGWarpMouseCursorPosition(point) == .success,
                      let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point,
                                          mouseButton: .left) else {
                    throw ProbeError("could not send physical Markdown input to its owned target")
                }
                event.flags = []
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.post(tap: .cghidEventTap)
            }
            var location = start
            var pressed = false
            defer {
                if CGEvent(source: nil).map({ hypot($0.location.x - location.x, $0.location.y - location.y) < 3 }) == true {
                    if pressed {
                        try? send(.leftMouseUp, at: location)
                    }
                    _ = CGWarpMouseCursorPosition(previous)
                }
            }
            try send(.mouseMoved, at: start)
            try await clock.sleep(for: .milliseconds(80))
            if let wheelLines {
                try DisplayState().requireInputSession()
                guard owned(start),
                      let event = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1,
                                          wheel1: wheelLines, wheel2: 0, wheel3: 0) else {
                    throw ProbeError("could not reveal the fenced code in the owned preview")
                }
                event.flags = []
                event.location = start
                event.post(tap: .cghidEventTap)
                try await clock.sleep(for: .milliseconds(220))
                return
            }
            try send(.leftMouseDown, at: start)
            pressed = true
            if let end {
                for step in 1...10 {
                    try await clock.sleep(for: .milliseconds(25))
                    let progress = CGFloat(step) / 10
                    location = CGPoint(x: start.x + (end.x - start.x) * progress,
                                       y: start.y + (end.y - start.y) * progress)
                    try send(.leftMouseDragged, at: location)
                }
            } else {
                try await clock.sleep(for: .milliseconds(60))
            }
            try send(.leftMouseUp, at: location)
            pressed = false
        }

        // Like legacy Cate, a typed zoom keeps the view's centre, so a node
        // right of centre grows past the window edge. Pan the Canvas with a
        // trackpad scroll over empty Canvas left of the node until the code
        // block is inside the window, as a person would.
        func revealCodeBlock() async throws {
            let pane = try await control("Canvas Files", role: kAXGroupRole)
            let code = try await control("Markdown code block", role: kAXGroupRole)
            guard let paneBounds = screenBounds(pane), let block = screenBounds(code),
                  let area = screenBounds(window) else {
                throw ProbeError("the zoomed Canvas Markdown block exposed no bounds")
            }
            let dx = max(0, block.maxX - (area.maxX - 24)).rounded(.up)
            let dy = max(0, block.maxY - (area.maxY - 80)).rounded(.up)
            guard dx > 0 || dy > 0 else { return }
            let point = CGPoint(x: paneBounds.minX - 24,
                                y: min(max(paneBounds.midY, area.minY + 120), area.maxY - 120))
            var hit: AXUIElement?
            guard let previous = CGEvent(source: nil)?.location, area.contains(point), isForeground(),
                  AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                  hit.map({ owns($0, pid: pid) }) == true,
                  CGWarpMouseCursorPosition(point) == .success,
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                     mouseCursorPosition: point, mouseButton: .left),
                  let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2,
                                      wheel1: -Int32(dy), wheel2: -Int32(dx), wheel3: 0) else {
                throw ProbeError("could not pan the owned Canvas toward the zoomed code block")
            }
            defer {
                if CGEvent(source: nil).map({ hypot($0.location.x - point.x, $0.location.y - point.y) < 3 }) == true {
                    _ = CGWarpMouseCursorPosition(previous)
                }
            }
            try DisplayState().requireInputSession()
            move.post(tap: .cghidEventTap)
            try await clock.sleep(for: .milliseconds(80))
            wheel.flags = []
            wheel.location = point
            wheel.post(tap: .cghidEventTap)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                            failure: "panning the Canvas did not bring the code block inside the window") {
                guard let moved = screenBounds(code), let area = screenBounds(window),
                      area.contains(moved) else { return nil }
                return true
            }
        }

        func zoom(to percent: String) async throws {
            let fieldLabel = "Canvas zoom percent"
            try await pressDesktopControl("Set Canvas Zoom", app: app, pid: pid, until: deadline)
            let field = try await control(fieldLabel, role: kAXTextFieldRole)
            guard let current = attribute(field, kAXValueAttribute) as? String else {
                throw ProbeError("the Canvas zoom field did not expose its current value")
            }
            if current != percent {
                try await replaceDesktopText(fieldLabel, role: kAXTextFieldRole, from: current, to: percent,
                                             app: app, pid: pid, until: deadline)
            }
            try await pressDesktopControl("Apply Zoom", app: app, pid: pid, until: deadline)
            // Applied zoom eases to its target (`animate_zoom`), so read
            // again until it settles.
            var shown: String?
            for _ in 0..<10 {
                try await pressDesktopControl("Set Canvas Zoom", app: app, pid: pid, until: deadline)
                let actual = try await control(fieldLabel, role: kAXTextFieldRole)
                shown = attribute(actual, kAXValueAttribute) as? String
                try await pressDesktopControl("Cancel Zoom", app: app, pid: pid, until: deadline)
                if shown == percent { return }
                try await Task.sleep(for: .milliseconds(300))
            }
            throw ProbeError("the Canvas showed \(shown ?? "no") zoom, not the applied \(percent)%")
        }

        func sample(_ filename: String, track: CGRect, codeArea: CGRect,
                    accepts: @escaping (CGRect, String) -> Bool) async throws -> CGRect {
            var accepted: CGRect?
            do {
                try await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent(filename), emitSummary: false,
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    desktop: true, expectedLabels: [], windowID: windowID,
                    prepareSample: { isForeground() }
                ) { image, bounds in
                    guard isForeground(), let thumb = try markdownThumb(in: image, window: bounds, track: track),
                          let code = try markdownCode(in: image, window: bounds, code: codeArea),
                          accepts(thumb, code) else { return false }
                    accepted = thumb
                    return true
                }
            } catch {
                throw ProbeError("could not verify the Markdown thumb and code for \(filename): \(error.localizedDescription)")
            }
            guard let accepted else { throw ProbeError("missing captured Markdown thumb") }
            return accepted
        }

        // Click the relative link where the preview draws it and expect its
        // target file in the same pane.
        func clickMarkdownLink() async throws {
            var linkPoint: CGPoint?
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("markdown-link.png"), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(6))), desktop: true,
                expectedLabels: ["CATELINKOPEN"], windowID: windowID, prepareSample: { isForeground() }
            ) { image, bounds in
                let request = VNRecognizeTextRequest()
                request.recognitionLevel = .accurate
                request.usesLanguageCorrection = false
                try VNImageRequestHandler(cgImage: image).perform([request])
                let found = (request.results ?? []).filter {
                    $0.topCandidates(1).first?.string.contains("CATELINKOPEN") == true
                }
                guard found.count == 1, let box = found.first?.boundingBox else { return false }
                linkPoint = CGPoint(x: bounds.minX + bounds.width * box.midX,
                                    y: bounds.minY + bounds.height * (1 - box.midY))
                return true
            }
            guard let linkPoint else {
                throw ProbeError("the Markdown link was not located in the owned preview")
            }
            try await pointer(from: linkPoint, in: CGRect(x: linkPoint.x - 3, y: linkPoint.y - 3,
                                                          width: 6, height: 6))
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent("markdown-link-opened.png"), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: .seconds(6))), desktop: true,
                expectedLabels: ["CATELINKEDFILE"], windowID: windowID, absentLabels: ["CATELINKOPEN"],
                prepareSample: { isForeground() })
            try MacOSWindowProbe.printJSON(["markdownLinkClicked": true, "linkedFileShown": true])
        }
        if container == "link" {
            try await clickMarkdownLink()
            return
        }

        let expected = "cate panel list " + String(repeating: "long-command-argument ", count: 30) + "\n"
        let copy = try await control("Copy code", role: kAXButtonRole)
        guard let copyBounds = screenBounds(copy), copyBounds.width > 0, copyBounds.height > 0 else {
            throw ProbeError("the Canvas Markdown preview did not expose its Copy control")
        }
        let pasteboard = NSPasteboard.general
        let previous = try ProbeClipboardSnapshot(pasteboard)
        try await pointer(from: CGPoint(x: copyBounds.midX, y: copyBounds.midY), in: copyBounds)
        let copied: (String, Int) = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "the physical \(container) Copy click did not update the native clipboard"
        ) {
            let count = pasteboard.changeCount
            guard count != previous.changeCount, let value = pasteboard.string(forType: .string),
                  pasteboard.changeCount == count else { return nil }
            return (value, count)
        }
        try previous.restore(pasteboard, after: copied.1)
        guard copied.0.utf8.elementsEqual(expected.utf8) else {
            throw ProbeError("the \(container) fence did not copy exact original bytes")
        }

        var reportSteps: [MarkdownScrollbarDrag] = []
        for percent in [100, 65, 180] {
            try await zoom(to: String(percent))
            let name = "markdown-\(container)-\(percent)"
            if percent == 65 {
                let pane = try await control("Canvas Files", role: kAXGroupRole)
                let previewButton = try await control("Close Preview", role: kAXButtonRole)
                guard let bounds = screenBounds(pane), let chrome = screenBounds(previewButton),
                      bounds.maxY > chrome.maxY + 24 else {
                    throw ProbeError("the narrow Canvas Editor did not expose its preview body")
                }
                // The native panel reflows at narrow zoom. Reveal the fence
                // below its wrapped heading within the right preview pane.
                let point = CGPoint(x: bounds.midX + bounds.width / 4,
                                    y: min(chrome.maxY + 44, bounds.maxY - 8))
                let target = CGRect(x: point.x - 2, y: point.y - 2, width: 4, height: 4)
                try await pointer(from: point, in: target, wheelLines: -6)
                guard screenBounds(pane) == bounds else {
                    throw ProbeError("revealing the fenced code panned the Canvas")
                }
            }
            if percent > 100 {
                try await revealCodeBlock()
            }
            let code: AXUIElement
            do {
                code = try await control("Markdown code block", role: kAXGroupRole)
            } catch {
                try? await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent("\(name)-unavailable.png"), emitSummary: false,
                    until: min(deadline, clock.now.advanced(by: .seconds(3))),
                    desktop: true, expectedLabels: [], windowID: windowID, prepareSample: { isForeground() })
                throw error
            }
            let scrollbar = try await control("Markdown code horizontal scrollbar", role: kAXGroupRole)
            let codeCopy = try await control("Copy code", role: kAXButtonRole)
            guard let block = screenBounds(code), let track = screenBounds(scrollbar),
                  let action = screenBounds(codeCopy), track.minY > action.maxY,
                  block.insetBy(dx: -2, dy: -2).contains(track),
                  screenBounds(window)?.contains(block) == true else {
                throw ProbeError("the \(container) code and scrollbar were not visible at \(percent)%")
            }
            if let baseline = reportSteps.first?.codeWidthPoints {
                let widthChange = (block.width - baseline) * (percent < 100 ? -1 : 1)
                guard widthChange > 10 else {
                    throw ProbeError("the rendered Markdown block did not follow \(percent)% Canvas zoom")
                }
            }
            let codeArea = CGRect(x: block.minX, y: action.maxY, width: block.width,
                                  height: track.minY - action.maxY)
            func atStart(_ thumb: CGRect) -> Bool { thumb.minX - track.minX < 10 }
            let retained = try await sample("\(name)-initial.png", track: track, codeArea: codeArea) { _, _ in true }
            if !atStart(retained) {
                try await pointer(from: CGPoint(x: retained.midX, y: retained.midY),
                                  to: CGPoint(x: track.minX + 2, y: retained.midY), in: track)
            }
            let start = try await sample("\(name)-start.png", track: track, codeArea: codeArea) {
                atStart($0) && $1.contains("cate")
            }
            let drag = min(70, (track.maxX - start.maxX) / 2)
            guard drag > 12 else { throw ProbeError("the code scrollbar had no usable drag range") }
            try await pointer(from: CGPoint(x: start.midX, y: start.midY),
                              to: CGPoint(x: start.midX + drag, y: start.midY), in: track)
            let end = try await sample("\(name)-end.png", track: track, codeArea: codeArea) {
                $0.minX - start.minX > 8 && !$1.contains("cate") && $1.count >= 4
            }
            guard screenBounds(code) == block, screenBounds(scrollbar) == track else {
                throw ProbeError("dragging the Markdown thumb moved its Canvas node")
            }
            trace("dragged the \(container) Markdown thumb at \(percent)% and scrolled visible code")
            reportSteps.append(MarkdownScrollbarDrag(zoomPercent: percent, codeWidthPoints: block.width,
                                                     thumbMovementPoints: end.minX - start.minX))
        }
        try MacOSWindowProbe.printJSON(CanvasMarkdownReceipt(
            markdownContainer: container, markdownCopyBytes: copied.0.utf8.count,
            markdownPhysicalCopyClicks: 1, markdownScrollbarDrags: reportSteps))
    }

    private static func markdownThumb(in image: CGImage, window: CGRect, track: CGRect) throws -> CGRect? {
        guard window.contains(track), (8...2048).contains(image.width), (8...2048).contains(image.height),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: image.width, height: image.height,
                                       bitsPerComponent: 8, bytesPerRow: image.width * 4, space: space,
                                       bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                           CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = context.data else {
            throw ProbeError("the captured Markdown scrollbar has invalid pixel bounds")
        }
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        let sx = CGFloat(image.width) / window.width
        let sy = CGFloat(image.height) / window.height
        let xmin = Int(ceil((track.minX - window.minX + 1) * sx))
        let xmax = Int(floor((track.maxX - window.minX - 1) * sx))
        let ymin = Int(ceil((track.minY - window.minY) * sy))
        let ymax = Int(floor((track.maxY - window.minY) * sy)) - 1
        let minWidth = Int(ceil(12 * sx))
        guard xmin >= 0, ymin >= 0, xmax < image.width, ymax < image.height,
              xmax - xmin > minWidth, ymin <= ymax else { return nil }

        func intensity(_ x: Int, _ y: Int) -> Int {
            let index = (y * image.width + x) * 4
            return Int(bytes[index]) + Int(bytes[index + 1]) + Int(bytes[index + 2])
        }
        var best: (start: Int, length: Int, row: Int)?
        for y in ymin...ymax {
            // The right end of the track stays clear in the bounded drags below.
            let background = (intensity(xmax, y) + intensity(xmax - 2, y) + intensity(xmax - 4, y)) / 3
            var start: Int?
            for x in xmin...xmax {
                if abs(intensity(x, y) - background) >= 32 {
                    start = start ?? x
                } else if let left = start {
                    let length = x - left
                    if length >= minWidth, length < (xmax - xmin) * 3 / 4,
                       length > (best?.length ?? 0) {
                        best = (left, length, y)
                    }
                    start = nil
                }
            }
        }
        return best.map {
            CGRect(x: window.minX + CGFloat($0.start) / sx,
                   y: window.minY + CGFloat($0.row) / sy,
                   width: CGFloat($0.length) / sx, height: 1 / sy)
        }
    }

    private static func markdownCode(in image: CGImage, window: CGRect, code: CGRect) throws -> String? {
        guard !code.isEmpty, window.contains(code) else { return nil }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        request.regionOfInterest = CGRect(x: (code.minX - window.minX) / window.width,
                                          y: (window.maxY - code.maxY) / window.height,
                                          width: code.width / window.width, height: code.height / window.height)
        try VNImageRequestHandler(cgImage: image).perform([request])
        return (request.results ?? []).compactMap { $0.topCandidates(1).first?.string.lowercased() }
            .joined(separator: " ")
    }

    static func verifyMarkdownDefault(pid: Int32, report: URL) async throws {
        let deadline = ContinuousClock().now.advanced(by: .seconds(12))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        try await pressDesktopControl("Show Files", app: app, pid: pid, until: deadline, activate: true)
        try await pressDesktopControl("fixture-folder", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("fixture-preview.md", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Close Preview", role: kAXButtonRole, app: app,
                                     pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent("markdown-default.png"), until: deadline,
            desktop: true, expectedLabels: ["CATEPREVIEWTITLE"],
            textRegion: CGRect(x: 0.5, y: 0.0, width: 0.5, height: 1.0)
        )
        try await pressDesktopControl("Close Preview", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Preview", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        trace("verified the saved Markdown preview appeared by default and closed locally")
        try await pressDesktopControl("Browse Files", app: app, pid: pid, until: deadline)
        try await pressDesktopControl("Show Canvas", app: app, pid: pid, until: deadline)
    }
}

private enum MarkdownRaster: String {
    case original = "markdown-local-image.png"
    case edited = "markdown-image-edited.png"
    case replaced = "markdown-image-replaced.png"
    case jpeg = "markdown-jpeg.png"
    case webp = "markdown-webp.png"

    var rgb: (red: Int, green: Int, blue: Int) {
        switch self {
        case .original: return (22, 186, 119)
        case .edited: return (207, 37, 176)
        case .replaced: return (245, 117, 22)
        case .jpeg: return (44, 178, 235)
        case .webp: return (157, 209, 48)
        }
    }

    func bytes() throws -> Data {
        // Three static 96 x 48 PNGs with the same encoded file length.
        let encoded: String
        switch self {
        case .original:
            encoded = "iVBORw0KGgoAAAANSUhEUgAAAGAAAAAwCAIAAABhdOiYAAAAZElEQVR4nO3QMQ0AIADAMFRgFW+owwGc7GgyAUvH3EuXxveDeIAAAQIEKBwgQIAAAQoHCBAgQIDCAQIECBCgcIAAAQIEKBwgQIAAAQoHCBAgQIDCAQIECBCgcIAAAQIEKBygRwe2Ef9LeyzEpwAAAABJRU5ErkJggg=="
        case .edited:
            encoded = "iVBORw0KGgoAAAANSUhEUgAAAGAAAAAwCAIAAABhdOiYAAAAZElEQVR4nO3QMQ0AIADAMMzgHydYwgGc7GgyAUvHnkuXxveDeIAAAQIEKBwgQIAAAQoHCBAgQIDCAQIECBCgcIAAAQIEKBwgQIAAAQoHCBAgQIDCAQIECBCgcIAAAQIEKBygRwcIwom0vwNTxAAAAABJRU5ErkJggg=="
        case .replaced:
            encoded = "iVBORw0KGgoAAAANSUhEUgAAAGAAAAAwCAIAAABhdOiYAAAAZElEQVR4nO3QMQ0AIADAMFTgFOn8OICTHU0mYOnYa+rS+H4QDxAgQIAAhQMECBAgQOEAAQIECFA4QIAAAQIUDhAgQIAAhQMECBAgQOEAAQIECFA4QIAAAQIUDhAgQIAAhQP06ADEjgGWvmnh5QAAAABJRU5ErkJggg=="
        case .webp:
            // Lossless WebP of a solid 96 × 48 sRGB raster.
            encoded = "UklGRiQAAABXRUJQVlA4TBcAAAAvX8ALAAfQ6HYWpv8BICH8ny9F9D/1AQA="
        case .jpeg:
            guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
                  let context = CGContext(data: nil, width: 96, height: 48, bitsPerComponent: 8,
                                          bytesPerRow: 96 * 4, space: colorSpace,
                                          bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else {
                throw ProbeError("could not create the Markdown JPEG fixture")
            }
            let color = rgb
            context.setFillColor(red: CGFloat(color.red) / 255, green: CGFloat(color.green) / 255,
                                 blue: CGFloat(color.blue) / 255, alpha: 1)
            context.fill(CGRect(x: 0, y: 0, width: 96, height: 48))
            let output = NSMutableData()
            guard let image = context.makeImage(),
                  let destination = CGImageDestinationCreateWithData(output, UTType.jpeg.identifier as CFString, 1, nil) else {
                throw ProbeError("could not encode the Markdown JPEG fixture")
            }
            CGImageDestinationAddImage(destination, image, nil)
            guard CGImageDestinationFinalize(destination) else {
                throw ProbeError("could not finalize the Markdown JPEG fixture")
            }
            return output as Data
        }
        guard let data = Data(base64Encoded: encoded) else {
            throw ProbeError("the signed Markdown image fixture is invalid")
        }
        return data
    }
}

struct ProbeClipboardSnapshot {
    let changeCount: Int
    private let items: [NSPasteboardItem]

    init(_ pasteboard: NSPasteboard) throws {
        changeCount = pasteboard.changeCount
        let currentItems = pasteboard.pasteboardItems ?? []
        if currentItems.isEmpty && pasteboard.types?.isEmpty == false {
            throw ProbeError("could not read the previous clipboard contents")
        }
        items = try currentItems.map { item in
            let copy = NSPasteboardItem()
            for type in item.types {
                guard let data = item.data(forType: type), copy.setData(data, forType: type) else {
                    throw ProbeError("could not preserve the previous clipboard contents")
                }
            }
            return copy
        }
        guard pasteboard.changeCount == changeCount else {
            throw ProbeError("the clipboard changed while taking its snapshot")
        }
    }

    func restore(_ pasteboard: NSPasteboard, after fixtureChange: Int) throws {
        guard pasteboard.changeCount == fixtureChange else { return }
        pasteboard.clearContents()
        guard items.isEmpty || pasteboard.writeObjects(items) else {
            throw ProbeError("could not restore the previous clipboard contents")
        }
    }
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func writeMarkdownRasterFixture(to file: URL) throws {
        try MarkdownRaster.original.bytes().write(to: file, options: .withoutOverwriting)
    }

    static func writeMarkdownJPEGFixture(to file: URL) throws {
        try MarkdownRaster.jpeg.bytes().write(to: file, options: .withoutOverwriting)
    }

    static func writeMarkdownWebPFixture(to file: URL) throws {
        try MarkdownRaster.webp.bytes().write(to: file, options: .withoutOverwriting)
    }

    static func verifyMarkdownRaster(pid: Int32, report: URL, until deadline: ContinuousClock.Instant) async throws {
        try await verifyRaster(.original, pid: pid, report: report, until: deadline)
        try await verifyRaster(.jpeg, pid: pid, report: report, until: deadline)
        try await verifyRaster(.webp, pid: pid, report: report, until: deadline)
    }

    static func verifyMarkdownCopyAndScroll(draft: String, pid: Int32, report: URL,
                                           until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let app = AXUIElementCreateApplication(pid)
        let code = "  let café = 42;  \n\n\tconsole.log(café)\n"
        let top = "PREVIEW START"
        let bottom = "PREVIEW END"
        let body = String(repeating: "Scrollable preview content.\n\n", count: 64)
        let markdown = "# \(top)\n\n~~~js\n\(code)~~~\n\n\(body)# \(bottom)\n"
        let region = CGRect(x: 0.5, y: 0, width: 0.5, height: 1)
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: draft, to: markdown,
                                     app: app, pid: pid, until: deadline)
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("markdown-scroll-start.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                          desktop: true, expectedLabels: [top], textRegion: region, absentLabels: [bottom])
        let copy = try await desktopControl("Copy code", role: kAXButtonRole, app: app, pid: pid, until: deadline)
        let pasteboard = NSPasteboard.general
        let previous = try ProbeClipboardSnapshot(pasteboard)
        try press(copy.element, until: deadline, name: "Copy code")
        let copied: (text: String, changeCount: Int) = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "Copy code did not write text to the native clipboard"
        ) {
            let changeCount = pasteboard.changeCount
            guard changeCount != previous.changeCount, let text = pasteboard.string(forType: .string),
                  pasteboard.changeCount == changeCount else { return nil }
            return (text, changeCount)
        }
        guard copied.text.utf8.elementsEqual(code.utf8) else {
            throw ProbeError("Copy code changed the fenced code bytes")
        }
        try previous.restore(pasteboard, after: copied.changeCount)
        trace("Copy code preserved the exact fenced code bytes in the native clipboard")

        try DisplayState().requireInputSession()
        let editor = try await desktopControl("File contents", role: kAXTextAreaRole, app: app, pid: pid,
                                              until: deadline, expectedValue: markdown)
        let windows = ownedWindowIDs(pid: pid)
        guard windows.count == 1,
              CFEqual(editor.window, copy.window), let area = screenBounds(editor.window),
              let editorArea = screenBounds(editor.element), editorArea.midX < area.midX,
              let buttonArea = screenBounds(copy.element),
              area.contains(CGPoint(x: buttonArea.midX, y: buttonArea.midY)), buttonArea.midX > area.midX else {
            throw ProbeError("the Copy code control was outside the owned preview")
        }
        // Aim at the preview body below the fenced code block. A discrete wheel uses GPUI's
        // line-scroll path without beginning a trackpad gesture or applying overscroll physics.
        let location = CGPoint(x: area.midX + area.width / 4, y: editorArea.minY + editorArea.height * 0.7)
        guard area.contains(location), location.y > buttonArea.maxY else {
            throw ProbeError("the owned preview did not expose a safe wheel target below the code block")
        }
        guard let pointer = CGEvent(source: nil)?.location else {
            throw ProbeError("could not read the pointer before scrolling the owned preview")
        }
        let target = CGRect(x: location.x - 2, y: location.y - 2, width: 4, height: 4)
        func pointerAtTarget() -> Bool {
            CGEvent(source: nil).map { target.contains($0.location) } == true
        }
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        func ownedWheelTarget() -> Bool {
            var hit: AXUIElement?
            return pointerAtTarget()
                && AXUIElementCopyElementAtPosition(system, Float(location.x), Float(location.y), &hit) == .success
                && hit.map { owns($0, pid: pid) } == true
        }
        do {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, copy.window),
                  ownedWindowIDs(pid: pid) == windows, CGWarpMouseCursorPosition(location) == .success else {
                throw ProbeError("could not place the pointer over the owned preview")
            }
            defer {
                if pointerAtTarget() { _ = CGWarpMouseCursorPosition(pointer) }
            }
            guard ownedWheelTarget(),
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                     mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("the physical wheel target was outside the owned preview window")
            }
            move.post(tap: .cghidEventTap)
            for _ in 0..<8 {
                guard clock.now < deadline,
                      let window = focusedWindow(app, pid: pid), CFEqual(window, copy.window),
                      ownedWindowIDs(pid: pid) == windows, screenBounds(window) == area,
                      screenBounds(editor.element) == editorArea, ownedWheelTarget(),
                      let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1,
                                          wheel1: -24, wheel2: 0, wheel3: 0) else {
                    throw ProbeError("could not send a scroll event to the owned preview")
                }
                wheel.flags = []
                wheel.location = location
                wheel.post(tap: .cghidEventTap)
                try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(60))))
            }
        }
        try await MacOSWindowProbe.capture(pid: pid, to: report.appendingPathComponent("markdown-scroll-end.png"),
                                          until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                          desktop: true, expectedLabels: [bottom], textRegion: region, absentLabels: [top])
        try await replaceDesktopText("File contents", role: kAXTextAreaRole, from: markdown, to: draft,
                                     app: app, pid: pid, until: deadline)
        trace("native wheel input scrolled the Markdown preview to its end")
    }

    static func verifyMarkdownRasterRefresh(file: URL, pid: Int32, report: URL,
                                            until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let edited = try MarkdownRaster.edited.bytes()
        let attributes = try FileManager.default.attributesOfItem(atPath: file.path)
        guard let originalInode = attributes[.systemFileNumber] as? NSNumber,
              (attributes[.size] as? NSNumber)?.intValue == edited.count else {
            throw ProbeError("the Markdown edit fixture did not start at the expected size and inode")
        }
        do {
            let image = try FileHandle(forWritingTo: file)
            defer { try? image.close() }
            try image.write(contentsOf: edited)
            try image.synchronize()
        }
        let modified = try FileManager.default.attributesOfItem(atPath: file.path)
        guard (modified[.systemFileNumber] as? NSNumber) == originalInode,
              (modified[.size] as? NSNumber)?.intValue == edited.count else {
            throw ProbeError("the Markdown edit fixture changed the image inode or file size")
        }
        try await verifyRaster(.edited, pid: pid, report: report,
                               until: min(deadline, clock.now.advanced(by: .seconds(7))))
        trace("the preview observed new bytes at the same image inode and size")

        try MarkdownRaster.replaced.bytes().write(to: file, options: .atomic)
        let replacement = try FileManager.default.attributesOfItem(atPath: file.path)
        guard let replacementInode = replacement[.systemFileNumber] as? NSNumber,
              replacementInode != originalInode else {
            throw ProbeError("the Markdown replacement fixture did not replace the image inode")
        }
        try await verifyRaster(.replaced, pid: pid, report: report,
                               until: min(deadline, clock.now.advanced(by: .seconds(7))))
        trace("the preview observed the replaced image inode without changing the draft")
    }

    static func verifyStandaloneImages(png: URL, jpeg: URL, webp: URL, pid: Int32, report: URL,
                                       until deadline: ContinuousClock.Instant) async throws {
        let app = AXUIElementCreateApplication(pid)
        let clock = ContinuousClock()

        func open(_ file: URL) async throws {
            try await pressDesktopControl(file.lastPathComponent, app: app, pid: pid, until: deadline)
            let path = "fixture-folder/\(file.lastPathComponent)"
            _ = try await desktopControl(path, role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
            guard let window = focusedWindow(app, pid: pid),
                  try unique(in: window, pid: pid, role: kAXTextAreaRole, label: "File contents") == nil
            else { throw ProbeError("standalone image preview exposed a text editor") }
        }

        try await open(jpeg)
        try await verifyRaster(.jpeg, pid: pid, report: report, filename: "standalone-jpeg.png",
                               until: min(deadline, clock.now.advanced(by: .seconds(7))))
        try await pressDesktopControl("Browse Files", app: app, pid: pid, until: deadline)

        try await open(webp)
        try await verifyRaster(.webp, pid: pid, report: report, filename: "standalone-webp.png",
                               until: min(deadline, clock.now.advanced(by: .seconds(7))))
        try await pressDesktopControl("Browse Files", app: app, pid: pid, until: deadline)

        try await open(png)
        try await verifyRaster(.replaced, pid: pid, report: report, filename: "standalone-png.png",
                               until: min(deadline, clock.now.advanced(by: .seconds(7))))
        // Zoomed sizes are in points (Actual Size shows one image pixel per
        // point); the capture may be downscaled to fit its size limit.
        func verifySize(_ raster: MarkdownRaster, filename: String,
                        width: Int, height: Int) async throws {
            try await verifyRaster(raster, pid: pid, report: report, filename: filename,
                                   dimensions: { measured, scale in
                                       let expected = (Double(width) * scale, Double(height) * scale)
                                       // Sampling every 4th pixel plus the excluded interpolated
                                       // edges of a downscaled capture cost up to 8 pixels.
                                       return abs(Double(measured.width) - expected.0) <= max(8, expected.0 / 30) &&
                                           abs(Double(measured.height) - expected.1) <= max(8, expected.1 / 30)
                                   },
                                   until: min(deadline, clock.now.advanced(by: .seconds(7))))
        }
        try await pressDesktopControl("Actual Size", app: app, pid: pid, until: deadline)
        try await verifySize(.replaced, filename: "standalone-actual-size.png", width: 96, height: 48)
        try await pressDesktopControl("Zoom In", app: app, pid: pid, until: deadline)
        try await verifySize(.replaced, filename: "standalone-zoomed.png", width: 120, height: 60)

        try MarkdownRaster.original.bytes().write(to: png, options: .atomic)
        try await verifySize(.original, filename: "standalone-replaced.png", width: 120, height: 60)
        try await pressDesktopControl("Zoom Out", app: app, pid: pid, until: deadline)
        try await verifySize(.original, filename: "standalone-zoomed-out.png", width: 96, height: 48)
        try await pressDesktopControl("Fit Image", app: app, pid: pid, until: deadline)
        try await verifyRaster(.original, pid: pid, report: report, filename: "standalone-fit.png",
                               dimensions: { measured, _ in
                                   let (width, height) = measured
                                   // Color matching excludes the interpolated edges of a scaled raster.
                                   return width >= 192 && abs(width - 2 * height) <= max(12, width / 50)
                               },
                               until: min(deadline, clock.now.advanced(by: .seconds(7))))

        try await pressDesktopControl("Browse Files", app: app, pid: pid, until: deadline)
        _ = try await desktopControl(png.lastPathComponent, role: kAXButtonRole,
                                     app: app, pid: pid, until: deadline)
        let closed = report.appendingPathComponent("standalone-closed.png")
        try await MacOSWindowProbe.capture(pid: pid, to: closed, emitSummary: false,
                                          until: deadline, desktop: true, expectedLabels: [])
        guard try rasterDimensions(at: closed, raster: .original, rightHalfOnly: false) == nil else {
            throw ProbeError("the closed image preview still displayed its pixels")
        }
    }

    private static func verifyRaster(_ raster: MarkdownRaster, pid: Int32, report: URL,
                                     filename: String? = nil,
                                     dimensions: ((width: Int, height: Int), Double) -> Bool = { _, _ in true },
                                     until deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        let name = filename ?? raster.rawValue
        let path = report.appendingPathComponent(name)
        var lastMeasure = "none"
        while clock.now < deadline {
            do {
                try await MacOSWindowProbe.capture(pid: pid, to: path, emitSummary: false, until: deadline,
                                                  desktop: true, expectedLabels: [])
            } catch where clock.now >= deadline {
                // The deadline ran out mid-capture; report the last measurement.
                break
            }
            if let size = try rasterDimensions(at: path, raster: raster, rightHalfOnly: filename == nil),
               let scale = captureScale(at: path, pid: pid),
               dimensions(size, scale) {
                trace("the preview rendered \(name) at \(size.width) × \(size.height) pixels")
                return
            }
            if let size = try? rasterDimensions(at: path, raster: raster, rightHalfOnly: filename == nil) {
                lastMeasure = "\(size.width) × \(size.height) pixels at \(captureScale(at: path, pid: pid).map { "\($0)" } ?? "no") px/pt"
            }
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(150))))
        }
        throw ProbeError("the owned preview did not render \(name) (last \(lastMeasure))")
    }

    /// Captured pixels per window point.
    private static func captureScale(at path: URL, pid: Int32) -> Double? {
        guard let source = CGImageSourceCreateWithURL(path as CFURL, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
              let window = focusedWindow(AXUIElementCreateApplication(pid), pid: pid),
              let bounds = screenBounds(window) else { return nil }
        return Double(image.width) / Double(bounds.width)
    }

    private static func rasterDimensions(at path: URL, raster: MarkdownRaster, rightHalfOnly: Bool)
        throws -> (width: Int, height: Int)? {
        guard let source = CGImageSourceCreateWithURL(path as CFURL, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
              (8...2048).contains(image.width), (8...2048).contains(image.height),
              let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: image.width, height: image.height,
                                      bitsPerComponent: 8, bytesPerRow: image.width * 4,
                                      space: colorSpace,
                                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue |
                                          CGBitmapInfo.byteOrder32Big.rawValue),
              let data = context.data else {
            throw ProbeError("could not inspect the preview screenshot")
        }
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        let rgb = raster.rgb
        var matches = 0
        var left = image.width
        var right = 0
        var top = image.height
        var bottom = 0
        for y in stride(from: 0, to: image.height, by: 4) {
            for x in stride(from: rightHalfOnly ? image.width / 2 : 0, to: image.width, by: 4) {
                let offset = (y * image.width + x) * 4
                if abs(Int(bytes[offset]) - rgb.red) <= 12,
                   abs(Int(bytes[offset + 1]) - rgb.green) <= 12,
                   abs(Int(bytes[offset + 2]) - rgb.blue) <= 12 {
                    matches += 1
                    left = min(left, x)
                    right = max(right, x)
                    top = min(top, y)
                    bottom = max(bottom, y)
                }
            }
        }
        guard matches >= 48 else { return nil }
        return (right - left + 4, bottom - top + 4)
    }
}
