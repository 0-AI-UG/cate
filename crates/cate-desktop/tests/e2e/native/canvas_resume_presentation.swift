import AppKit
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import ScreenCaptureKit

/// Samples the isolated PTYs' true-color stripes on a single native window.
final class CanvasPresentation: NSObject, SCStreamOutput, @unchecked Sendable {
    private struct Marker {
        let x: Int
        let y: Int
        let width: Int
    }

    private struct Frame {
        let stripes: [Marker]
        let displayTime: UInt64
    }

    private let stream: SCStream
    private let lock = NSLock()
    private var baseline: [Marker] = []
    private var frames: [Frame] = []
    private var inputTime: UInt64?

    @MainActor
    static func prepare(pid: pid_t, windowBounds: CGRect) async throws -> CanvasPresentation? {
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
        let presentation = CanvasPresentation(stream: SCStream(filter: filter, configuration: config, delegate: nil))
        try presentation.stream.addStreamOutput(presentation, type: .screen,
                                                sampleHandlerQueue: DispatchQueue(label: "cate.canvas-presentation"))
        return presentation
    }

    private init(stream: SCStream) { self.stream = stream }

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
              lock.withLock({ frames.count < 16 }) else { return }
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
                var timebase = mach_timebase_info_data_t()
                mach_timebase_info(&timebase)
                return Double(frame.displayTime - input) * Double(timebase.numer) / Double(timebase.denom) / 1e6
            }
        }
        let summary = "Canvas presentation baseline stripes=\(before.count), post-input frames with stripes=\(captured.count), expected offset=\(deltaY)\n"
        FileHandle.standardError.write(Data(summary.utf8))
        return nil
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
