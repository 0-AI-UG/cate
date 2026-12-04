import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit

struct Capture: Encodable {
    let tintedFrames: Int
    let defaultFrames: Int
    let tintedPixels: Int
    let defaultPixels: Int
    let tintedHighlightPixels: Int
    let defaultAccentPixels: Int
    let accessibleLabels: Int
    let accessibilityTrusted: Bool
}

@main
enum ShimmerCapture {
    @MainActor
    static func main() async throws {
        _ = NSApplication.shared
        let pid = Int32(CommandLine.arguments[1])!
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(4))
        var target: SCWindow?
        repeat {
            let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            target = content.windows.first {
                $0.owningApplication?.processID == pid && $0.title == "Cate Shimmer Fixture"
            }
            if target == nil {
                try await clock.sleep(for: .milliseconds(100))
            }
        } while target == nil && clock.now < deadline
        guard let target else { throw CocoaError(.fileNoSuchFile) }
        let filter = SCContentFilter(desktopIndependentWindow: target)
        let config = SCStreamConfiguration()
        config.width = Int(target.frame.width)
        config.height = Int(target.frame.height)
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        var tinted = Set<Data>()
        var defaults = Set<Data>()
        var maxRed = 0
        var maxGray = 0
        var maxHighlight = 0
        var maxDefaultAccent = 0
        var maxLabels = 0
        for _ in 0..<12 {
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
            try sample(image, bounds: CGRect(x: 20, y: 30, width: 110, height: 75)) { rgba in
                tinted.insert(rgba)
                maxRed = max(maxRed, colorCount(in: rgba) { $0 > 100 && $0 > $1 + 60 })
                maxHighlight = max(maxHighlight, colorCount(in: rgba) { $0 > 100 && $0 > $1 + 30 && $1 > 12 })
            }
            try sample(image, bounds: CGRect(x: 20, y: 105, width: 110, height: 85)) { rgba in
                defaults.insert(rgba)
                maxGray = max(maxGray, colorCount(in: rgba) { $0 > 70 && abs($0 - $1) < 10 })
                maxDefaultAccent = max(maxDefaultAccent, colorCount(in: rgba) { abs($0 - $1) > 20 })
            }
            maxLabels = max(maxLabels, labelCount(pid))
            try await clock.sleep(for: .milliseconds(100))
        }
        let capture = Capture(
            tintedFrames: tinted.count, defaultFrames: defaults.count, tintedPixels: maxRed,
            defaultPixels: maxGray, tintedHighlightPixels: maxHighlight,
            defaultAccentPixels: maxDefaultAccent, accessibleLabels: maxLabels,
            accessibilityTrusted: AXIsProcessTrusted()
        )
        print(String(decoding: try JSONEncoder().encode(capture), as: UTF8.self))
    }

    static func labelCount(_ pid: Int32) -> Int {
        func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
            var value: CFTypeRef?
            guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else {
                return nil
            }
            return value
        }
        let application = AXUIElementCreateApplication(pid)
        var pending = attribute(application, kAXWindowsAttribute) as? [AXUIElement] ?? []
        var visited = Set<AXUIElement>()
        var count = 0
        while let element = pending.popLast(), visited.count < 64 {
            guard visited.insert(element).inserted else { continue }
            let names = [kAXTitleAttribute, kAXValueAttribute, kAXDescriptionAttribute]
            if names.contains(where: { attribute(element, $0) as? String == "claude" }) {
                count += 1
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return count
    }

    static func sample(_ image: CGImage, bounds: CGRect, inspect: (Data) -> Void) throws {
        guard let crop = image.cropping(to: bounds) else { throw CocoaError(.fileReadCorruptFile) }
        let width = crop.width
        let height = crop.height
        guard let bitmap = CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ), let rgba = bitmap.data else { throw CocoaError(.fileReadCorruptFile) }
        bitmap.draw(crop, in: CGRect(x: 0, y: 0, width: width, height: height))
        inspect(Data(bytes: rgba, count: width * height * 4))
    }

    static func colorCount(in rgba: Data, predicate: (Int, Int) -> Bool) -> Int {
        stride(from: 0, to: rgba.count, by: 4).filter {
            predicate(Int(rgba[$0]), Int(rgba[$0 + 1]))
        }.count
    }
}
