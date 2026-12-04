import AppKit
import ApplicationServices
import Darwin
import Foundation

struct NativeCanvasGesture: Encodable {
    let activeMs: Double
    let recoveryMs: Double
    let dispatchedWheels: Int
    let changingWindowFrames: Int
    let p95PresentedGapMs: Double
    let maximumPresentedGapMs: Double
    let physicalFootprintStart: UInt64
    let physicalFootprintEnd: UInt64
    let desktopCPUMs: Double
    var netCanvasDeltaY: Double = 0
}

@MainActor
enum CanvasTerminalGestures {
    struct Failure: Error, CustomStringConvertible {
        let description: String
    }

    static func pan(pid: pid_t, window: CGRect, point: CGPoint) async throws -> NativeCanvasGesture {
        let clock = ContinuousClock()
        guard window.contains(point), let previous = CGEvent(source: nil)?.location else {
            throw Failure(description: "invalid pointer position in the signed Canvas")
        }
        let system = AXUIElementCreateSystemWide()
        var hit: AXUIElement?
        var hitPID: pid_t = 0
        guard AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
              let hit, AXUIElementGetPid(hit, &hitPID) == .success, hitPID == pid,
              CGWarpMouseCursorPosition(point) == .success else {
            throw Failure(description: "the gesture point was outside the owned native Canvas")
        }
        defer { _ = CGWarpMouseCursorPosition(previous) }
        guard let capture = try await CanvasPresentation.prepare(pid: pid, windowBounds: window, frameLimit: 700) else {
            throw Failure(description: "the native gesture could not open its own WindowServer capture")
        }
        try await capture.start()
        let deadline = clock.now.advanced(by: .seconds(3))
        while !capture.hasBaseline && clock.now < deadline {
            try await clock.sleep(for: .milliseconds(10))
        }
        guard capture.hasBaseline else {
            throw Failure(description: "no live Canvas terminal stripe painted before the profile")
        }
        let startUsage = try usage(pid)
        let start = clock.now
        capture.markInput()
        for index in 0..<250 {
            try await clock.sleep(until: start.advanced(by: .milliseconds(16 * index)))
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                      wheel1: index % 16 < 8 ? -3 : 3, wheel2: 0, wheel3: 0) else {
                throw Failure(description: "the native pan lost its owned foreground window")
            }
            wheel.location = point
            wheel.flags = []
            wheel.post(tap: .cghidEventTap)
        }
        try await clock.sleep(until: start.advanced(by: .seconds(4)))
        let active = clock.now
        let activeMs = milliseconds(start.duration(to: active))
        let endUsage = try usage(pid)
        try await clock.sleep(until: active.advanced(by: .seconds(1)))
        let recoveryMs = milliseconds(active.duration(to: clock.now))
        let frames = try await capture.changedFrameTimes().filter { $0 <= activeMs }
        let gaps = zip(frames, frames.dropFirst()).map { $1 - $0 }.sorted()
        guard gaps.count > 2, let maximum = gaps.last, endUsage.cpu >= startUsage.cpu else {
            throw Failure(description: "the native gesture did not produce a measurable moving frame sequence")
        }
        return NativeCanvasGesture(
            activeMs: activeMs, recoveryMs: recoveryMs, dispatchedWheels: 250,
            changingWindowFrames: frames.count, p95PresentedGapMs: gaps[Int(Double(gaps.count - 1) * 0.95)],
            maximumPresentedGapMs: maximum, physicalFootprintStart: startUsage.footprint,
            physicalFootprintEnd: endUsage.footprint, desktopCPUMs: Double(endUsage.cpu - startUsage.cpu) / 1e6
        )
    }

    private static func usage(_ pid: pid_t) throws -> (cpu: UInt64, footprint: UInt64) {
        var result = rusage_info_v4()
        let status = withUnsafeMutablePointer(to: &result) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) }
        }
        guard status == 0, result.ri_phys_footprint > 0 else {
            throw Failure(description: "could not sample resources for the owned desktop process")
        }
        return (result.ri_user_time + result.ri_system_time, result.ri_phys_footprint)
    }

    private static func milliseconds(_ duration: Duration) -> Double {
        Double(duration.components.seconds) * 1000 + Double(duration.components.attoseconds) / 1e15
    }
}
