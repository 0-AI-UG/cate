import AppKit
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import ScreenCaptureKit

/// Samples the isolated PTYs' true-color stripes on a single native window.
final class CanvasPresentation: NSObject, SCStreamOutput, @unchecked Sendable {
    private struct Marker: Equatable {
        let x: Int
        let y: Int
        let width: Int
    }

    private struct Frame {
        let stripes: [Marker]
        let displayTime: UInt64
    }

    private let stream: SCStream
    private let frameLimit: Int
    private let lock = NSLock()
    private var baseline: [Marker] = []
    private var frames: [Frame] = []
    private var inputTime: UInt64?

    @MainActor
    static func prepare(pid: pid_t, windowBounds: CGRect, frameLimit: Int = 16) async throws -> CanvasPresentation? {
        let visible = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        let matches = visible.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }
        guard matches.count == 1, let window = matches.first, window.frame.size == windowBounds.size else {
            return nil
        }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let config = SCStreamConfiguration()
        config.width = Int(window.frame.width)
        config.height = Int(window.frame.height)
        config.minimumFrameInterval = CMTime(value: 1, timescale: 120)
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        let presentation = CanvasPresentation(stream: SCStream(filter: filter, configuration: config, delegate: nil),
                                              frameLimit: frameLimit)
        try presentation.stream.addStreamOutput(presentation, type: .screen,
                                                sampleHandlerQueue: DispatchQueue(label: "cate.canvas-presentation"))
        return presentation
    }

    private init(stream: SCStream, frameLimit: Int) {
        self.stream = stream
        self.frameLimit = frameLimit
    }

    @MainActor
    static func browserPainted(pid: pid_t, window: CGRect, page: CGRect) async throws
        -> (painted: Bool, observed: String) {
        let visible = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        let matches = visible.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }
        guard matches.count == 1, let owned = matches.first, owned.frame.size == window.size else {
            return (false, "no matching owned window in the capture")
        }
        let filter = SCContentFilter(desktopIndependentWindow: owned)
        let scale = CGFloat(filter.pointPixelScale)
        let config = SCStreamConfiguration()
        config.width = Int(window.width * scale)
        config.height = Int(window.height * scale)
        config.ignoreShadowsSingleWindow = true
        config.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        let local = page.offsetBy(dx: -window.minX, dy: -window.minY)
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let bitmap = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                                     bytesPerRow: image.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let raw = bitmap.data else { return (false, "could not sample the owned image") }
        bitmap.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let pixels = raw.assumingMemoryBound(to: UInt8.self)
        func color(x: CGFloat, y: CGFloat) -> [Int] {
            let column = Int((local.minX + local.width * x) / window.width * CGFloat(image.width))
            let row = Int((local.minY + local.height * y) / window.height * CGFloat(image.height))
            let offset = 4 * (row * image.width + column)
            return (0..<3).map { Int(pixels[offset + $0]) }
        }
        // A partly covered pane may not expose both halves. Match the exact
        // synthetic color at several points in the remaining visible band.
        let yellow = [221, 183, 35]
        let dimmed = [172, 143, 27]
        var markerMatches = 0
        for y in [0.08, 0.12, 0.18] {
            for x in [0.55, 0.60, 0.65, 0.70, 0.75, 0.80] {
                let sample = color(x: x, y: y)
                if [yellow, dimmed].contains(where: { target in
                    zip(sample, target).allSatisfy { abs($0.0 - $0.1) <= 4 }
                }) {
                    markerMatches += 1
                }
            }
        }
        return (markerMatches >= 6, "matched \(markerMatches) of 18 samples for the exact Browser color")
    }

    func start() async throws { try await stream.startCapture() }
    func stop() async throws { try await stream.stopCapture() }
    var hasBaseline: Bool { lock.withLock { !baseline.isEmpty } }

    func markInput() {
        lock.withLock { inputTime = mach_absolute_time() }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]],
              let info = attachments.first, info[.status] as? Int == SCFrameStatus.complete.rawValue,
              let displayed = (info[.displayTime] as? NSNumber)?.uint64Value,
              let source = CMSampleBufferGetImageBuffer(sample),
              lock.withLock({ frames.count < frameLimit }) else { return }
        let stripes = Self.stripes(in: source)
        guard !stripes.isEmpty else { return }
        lock.withLock {
            if let inputTime, displayed >= inputTime {
                frames.append(Frame(stripes: stripes, displayTime: displayed))
            } else if inputTime == nil {
                baseline = stripes
            }
        }
    }

    func finish(deltaY: Double) async throws -> Double? {
        try await stop()
        let (input, captured, before) = lock.withLock { (inputTime, frames, baseline) }
        guard let input else { return nil }
        for frame in captured.sorted(by: { $0.displayTime < $1.displayTime }) {
            let moved = before.contains { marker in
                frame.stripes.contains { abs($0.x - marker.x) <= 2 && abs($0.width - marker.width) <= 4 &&
                    abs(Double($0.y - marker.y) - deltaY) <= 3 }
            }
            if moved {
                return Self.milliseconds(ticks: frame.displayTime - input)
            }
        }
        let summary = "Canvas presentation baseline stripes=\(before.count), post-input frames with stripes=\(captured.count), expected offset=\(deltaY)\n"
        FileHandle.standardError.write(Data(summary.utf8))
        return nil
    }

    func changedFrameTimes() async throws -> [Double] {
        try await stop()
        let (input, captured, before) = lock.withLock { (inputTime, frames, baseline) }
        guard let input else { return [] }
        var previous = before
        var changes: [Double] = []
        for frame in captured.sorted(by: { $0.displayTime < $1.displayTime }) where frame.stripes != previous {
            changes.append(Self.milliseconds(ticks: frame.displayTime - input))
            previous = frame.stripes
        }
        return changes
    }

    private static func milliseconds(ticks: UInt64) -> Double {
        var timebase = mach_timebase_info_data_t()
        mach_timebase_info(&timebase)
        return Double(ticks) * Double(timebase.numer) / Double(timebase.denom) / 1e6
    }

    private static func stripes(in source: CVPixelBuffer) -> [Marker] {
        let width = CVPixelBufferGetWidth(source)
        let height = CVPixelBufferGetHeight(source)
        guard height > 80, width > 60, CVPixelBufferLockBaseAddress(source, .readOnly) == kCVReturnSuccess else { return [] }
        defer { CVPixelBufferUnlockBaseAddress(source, .readOnly) }
        guard let address = CVPixelBufferGetBaseAddress(source) else { return [] }
        let stride = CVPixelBufferGetBytesPerRow(source)
        var markers: [Marker] = []
        for y in Swift.stride(from: 40, to: height - 20, by: 2) {
            let row = address.advanced(by: y * stride).assumingMemoryBound(to: UInt8.self)
            var start: Int?
            for x in Swift.stride(from: 0, to: width, by: 2) {
                let offset = x * 4
                let blue = Int(row[offset])
                let green = Int(row[offset + 1])
                let red = Int(row[offset + 2])
                if red > 100 && green < 110 && red - green > 70 && blue - green > 24 && red - blue > 35 {
                    if start == nil { start = x }
                } else if let left = start {
                    if x - left >= 24 { markers.append(Marker(x: left, y: y, width: x - left)) }
                    start = nil
                }
            }
        }
        return markers
    }
}
