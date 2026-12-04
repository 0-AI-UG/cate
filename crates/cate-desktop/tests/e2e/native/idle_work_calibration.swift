import AppKit
import QuartzCore

@MainActor
private final class CountedView: NSView {
    private(set) var draws = 0

    override func draw(_ dirtyRect: NSRect) {
        draws += 1
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
    }
}

@main
@MainActor
private enum IdleWorkCalibration {
    static func main() {
        DispatchQueue.global().asyncAfter(deadline: .now() + 15) {
            FileHandle.standardError.write(Data("native idle calibration timed out\n".utf8))
            exit(1)
        }
        let application = NSApplication.shared
        application.setActivationPolicy(.regular)
        let bounds = NSRect(x: 0, y: 0, width: 300, height: 190)
        let window = NSWindow(contentRect: bounds, styleMask: [.titled, .closable],
                              backing: .buffered, defer: false)
        let view = CountedView(frame: bounds)
        view.wantsLayer = true
        window.contentView = view
        window.title = "Cate Idle Work Calibration"
        window.center()
        window.makeKeyAndOrderFront(nil)
        application.activate()

        Task { @MainActor in
            do {
                try await measure(window: window, view: view)
                exit(0)
            } catch {
                FileHandle.standardError.write(Data("\(error)\n".utf8))
                exit(1)
            }
        }
        application.run()
    }

    private static func measure(window: NSWindow, view: CountedView) async throws {
        let clock = ContinuousClock()
        window.orderFrontRegardless()
        view.needsDisplay = true
        view.displayIfNeeded()
        let visibleDeadline = clock.now.advanced(by: .seconds(3))
        while clock.now < visibleDeadline && !window.occlusionState.contains(.visible) {
            try await Task.sleep(for: .milliseconds(50))
        }
        guard window.isVisible, window.occlusionState.contains(.visible), view.draws > 0, let parent = view.layer else {
            throw Failure("the native calibration window did not paint while visible (draws \(view.draws))")
        }
        try await Task.sleep(for: .milliseconds(150))
        let idleStart = view.draws
        try await Task.sleep(for: .seconds(2))
        let idle = view.draws - idleStart

        let moving = CALayer()
        moving.backgroundColor = NSColor.systemBlue.cgColor
        moving.frame = CGRect(x: 60, y: 65, width: 20, height: 20)
        parent.addSublayer(moving)
        let travel = CABasicAnimation(keyPath: "position.x")
        travel.fromValue = 70
        travel.toValue = 220
        travel.duration = 0.6
        travel.autoreverses = true
        travel.repeatCount = .infinity
        moving.add(travel, forKey: "travel")
        try await Task.sleep(for: .milliseconds(150))
        let compositorStart = view.draws
        var positions: [CGFloat] = []
        let compositorEnd = clock.now.advanced(by: .seconds(2))
        while clock.now < compositorEnd {
            if let position = moving.presentation()?.position.x {
                positions.append(position)
            }
            try await Task.sleep(for: .milliseconds(70))
        }
        let compositor = view.draws - compositorStart
        moving.removeAllAnimations()
        moving.removeFromSuperlayer()
        guard let low = positions.min(), let high = positions.max(), window.occlusionState.contains(.visible) else {
            throw Failure("the compositor layer did not present in the owned visible window")
        }

        try await Task.sleep(for: .milliseconds(150))
        let invalidationStart = view.draws
        let invalidationEnd = clock.now.advanced(by: .seconds(2))
        while clock.now < invalidationEnd {
            view.needsDisplay = true
            try await Task.sleep(for: .milliseconds(16))
        }
        guard window.occlusionState.contains(.visible) else {
            throw Failure("the owned calibration window became occluded during the invalidation control")
        }
        let evidence: [String: Any] = [
            "idleDraws": idle, "compositorDraws": compositor, "compositorTravel": high - low,
            "cpuDraws": view.draws - invalidationStart, "compositorSamples": positions.count
        ]
        let data = try JSONSerialization.data(withJSONObject: evidence, options: [.sortedKeys])
        print(String(decoding: data, as: UTF8.self))
    }

    private struct Failure: Error, CustomStringConvertible {
        let description: String
        init(_ description: String) { self.description = description }
    }
}
