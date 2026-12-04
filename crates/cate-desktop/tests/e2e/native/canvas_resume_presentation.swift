import AppKit
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import ScreenCaptureKit
import Vision

/// Keeps only a crop of each native window-server update around the Canvas marker.
final class CanvasPresentation: NSObject, SCStreamOutput, @unchecked Sendable {
    private struct Frame {
        let image: CGImage
        let displayTime: UInt64
    }

    private let stream: SCStream
    private let region: CGRect
    private let scale: CGFloat
    private let lock = NSLock()
    private var frames: [Frame] = []
    private var inputTime: UInt64?

    @MainActor
    static func prepare(pid: pid_t, windowBounds: CGRect, anchor: CGRect) async throws -> CanvasPresentation? {
        let visible = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        let matches = visible.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 }
        guard matches.count == 1, let window = matches.first, window.frame.size == windowBounds.size else {
            return nil
        }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let scale = CGFloat(filter.pointPixelScale)
        let config = SCStreamConfiguration()
        config.width = Int(window.frame.width * scale)
        config.height = Int(window.frame.height * scale)
        config.minimumFrameInterval = CMTime(value: 1, timescale: 120)
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        let local = anchor.offsetBy(dx: -windowBounds.minX, dy: -windowBounds.minY)
        let region = local.insetBy(dx: -6, dy: -74).intersection(CGRect(origin: .zero, size: windowBounds.size))
        let presentation = CanvasPresentation(stream: SCStream(filter: filter, configuration: config, delegate: nil),
                                              region: region, scale: scale)
        try presentation.stream.addStreamOutput(presentation, type: .screen,
                                                sampleHandlerQueue: DispatchQueue(label: "cate.canvas-presentation"))
        return presentation
    }

    private init(stream: SCStream, region: CGRect, scale: CGFloat) {
        self.stream = stream
        self.region = region
        self.scale = scale
    }

    func start() async throws { try await stream.startCapture() }

    func markInput() {
        lock.withLock { inputTime = mach_absolute_time() }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]],
              let info = attachments.first, info[.status] as? Int == SCFrameStatus.complete.rawValue,
              let displayed = (info[.displayTime] as? NSNumber)?.uint64Value,
              lock.withLock({ inputTime.map { displayed >= $0 && frames.count < 24 } == true }),
              let source = CMSampleBufferGetImageBuffer(sample),
              let crop = crop(source) else { return }
        lock.withLock { frames.append(Frame(image: crop, displayTime: displayed)) }
    }

    func finish(expectedAnchor: CGRect, in window: CGRect) async throws -> Double? {
        try await stream.stopCapture()
        let (input, captured) = lock.withLock { (inputTime, frames) }
        guard let input else { return nil }
        let expectedY = expectedAnchor.midY - window.minY
        for frame in captured.sorted(by: { $0.displayTime < $1.displayTime }) {
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = false
            try VNImageRequestHandler(cgImage: frame.image).perform([request])
            let moved = (request.results ?? []).contains { observation in
                let normalized = observation.topCandidates(1).first?.string
                    .filter { $0.isLetter }.lowercased()
                let y = region.minY + (1 - observation.boundingBox.midY) * region.height
                return normalized == "leftfixturepanel" && abs(y - expectedY) < 8
            }
            if moved {
                var timebase = mach_timebase_info_data_t()
                mach_timebase_info(&timebase)
                return Double(frame.displayTime - input) * Double(timebase.numer) / Double(timebase.denom) / 1e6
            }
        }
        return nil
    }

    private func crop(_ source: CVPixelBuffer) -> CGImage? {
        let x = Int(region.minX * scale)
        let y = Int(region.minY * scale)
        let width = Int(region.width * scale)
        let height = Int(region.height * scale)
        let rowLength = width * 4
        guard width > 0, height > 0, x >= 0, y >= 0,
              x + width <= CVPixelBufferGetWidth(source), y + height <= CVPixelBufferGetHeight(source),
              CVPixelBufferLockBaseAddress(source, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(source, .readOnly) }
        guard let address = CVPixelBufferGetBaseAddress(source) else { return nil }
        let stride = CVPixelBufferGetBytesPerRow(source)
        var data = Data(capacity: rowLength * height)
        for row in 0..<height {
            let pixels = address.advanced(by: (y + row) * stride + x * 4).assumingMemoryBound(to: UInt8.self)
            data.append(pixels, count: rowLength)
        }
        guard let provider = CGDataProvider(data: data as CFData) else { return nil }
        let bitmap = CGBitmapInfo.byteOrder32Little.union(CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue))
        return CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: rowLength,
                       space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: bitmap, provider: provider,
                       decode: nil, shouldInterpolate: false, intent: .defaultIntent)
    }
}
