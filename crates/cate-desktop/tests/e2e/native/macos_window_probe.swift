import CoreGraphics
import ApplicationServices
import Foundation
import ImageIO
import ScreenCaptureKit
import Vision
import UniformTypeIdentifiers

struct ProbeError: LocalizedError {
    let errorDescription: String?

    init(_ message: String) {
        errorDescription = message
    }
}

struct DisplayState: Encodable {
    let active: Bool
    let asleep: Bool
    let onConsole: Bool
    let loginDone: Bool
    let screenRecordingAllowed: Bool
    let accessibilityAllowed: Bool
    let screenLocked: Bool?

    init() {
        let display = CGMainDisplayID()
        let session = CGSessionCopyCurrentDictionary() as? [String: Any] ?? [:]
        active = CGDisplayIsActive(display) != 0
        asleep = CGDisplayIsAsleep(display) != 0
        onConsole = session[kCGSessionOnConsoleKey as String] as? Bool ?? false
        loginDone = session[kCGSessionLoginDoneKey as String] as? Bool ?? false
        screenRecordingAllowed = CGPreflightScreenCaptureAccess()
        accessibilityAllowed = AXIsProcessTrusted()
        screenLocked = session["CGSSessionScreenIsLocked"] as? Bool
    }

    func requireCaptureSession() throws {
        guard active && !asleep && onConsole && loginDone else {
            throw ProbeError("the macOS console requires an awake display and a logged-in session")
        }
        guard screenRecordingAllowed else {
            throw ProbeError("Screen Recording permission for this runner is required")
        }
    }

    func requireInputSession() throws {
        try requireCaptureSession()
        if screenLocked == true {
            throw ProbeError("native input requires an unlocked macOS console session")
        }
        guard accessibilityAllowed else {
            throw ProbeError("Accessibility permission for this runner is required")
        }
    }
}

struct Capture: Encodable {
    let pid: Int32
    let window: UInt32
    let width: Int
    let height: Int
    let matchingInteriorSamples: Int
    let desktopLabels: [String]?
}

#if !CATE_WATCH_DRAFT && !CATE_UPDATE_WELCOME
@main
#endif
struct MacOSWindowProbe {
    @MainActor
    static func main() async {
        do {
            let args = Array(CommandLine.arguments.dropFirst())
            if args.count == 5, args[0] == "file-drop-source",
               let x = Double(args[3]), let y = Double(args[4]), x.isFinite, y.isFinite {
                try FileDropSourceView.run(source: URL(fileURLWithPath: args[1]),
                                           report: URL(fileURLWithPath: args[2], isDirectory: true),
                                           center: CGPoint(x: x, y: y))
                return
            }
            if args == ["check-sampler"] {
                try checkSampler()
                try printJSON(["passed": true])
                return
            }
            if args == ["seed-desktop-pdf"] {
                guard #available(macOS 14.0, *) else {
                    throw ProbeError("native PDF verification requires macOS 14 or newer")
                }
                try MacOSProbeInput.writePDFSeed()
                return
            }
            let display = DisplayState()
            if args == ["preflight"] || args == ["preflight-input"] || args == ["preflight-desktop"] {
                try printJSON(display)
                if args[0] == "preflight-input" {
                    try display.requireInputSession()
                } else {
                    try display.requireCaptureSession()
                    if args[0] == "preflight-desktop", display.screenLocked == true {
                        throw ProbeError("the desktop smoke test requires an unlocked macOS console")
                    }
                }
                return
            }
            if args.count == 6, args[0] == "desktop-editor-clients",
               let pid = Int32(args[1]), pid > 0, let guest = Int32(args[4]), guest > 0, guest != pid {
                try display.requireInputSession()
                guard #available(macOS 14.0, *) else {
                    throw ProbeError("native editor clients require macOS 14 or newer")
                }
                try await MacOSProbeInput.verifyEditorClients(
                    pid: pid, guestPID: guest, workspace: URL(fileURLWithPath: args[3], isDirectory: true),
                    bind: args[5])
                return
            }
            if args.count == 6, args[0] == "desktop-runtime-mismatch",
               let pid = Int32(args[1]), pid > 0 {
                try display.requireInputSession()
                guard #available(macOS 14.0, *) else {
                    throw ProbeError("the native runtime mismatch requires macOS 14 or newer")
                }
                try await MacOSProbeInput.verifyRuntimeMismatch(
                    pid: pid, report: URL(fileURLWithPath: args[2]), runtimeCompatibility: args[3],
                    appCompatibility: args[4], appRelease: args[5])
                return
            }
            if args.count == 4, args[0] == "desktop-markdown-preview",
               let pid = Int32(args[1]), pid > 0, ["plain", "list", "quote", "link"].contains(args[3]) {
                try display.requireInputSession()
                guard #available(macOS 14.0, *) else {
                    throw ProbeError("native Markdown preview requires macOS 14 or newer")
                }
                try await MacOSProbeInput.verifyCanvasMarkdown(
                    pid: pid, report: URL(fileURLWithPath: args[2]), container: args[3])
                return
            }
            let browserModes = ["desktop-browser-panel", "desktop-browser-panel-dev", "desktop-browser-wheel-routing",
                                "desktop-browser-title-drag", "desktop-browser-address-drag", "desktop-browser-tab-close",
                                "desktop-browser-concurrent"]
            let workspaceModes = ["desktop-files-search-groups", "desktop-files", "desktop-save-path-dialog", "desktop-editor-close-choices", "desktop-file-drop", "desktop-canvas-drop", "desktop-browser-library", "desktop-repository", "desktop-power",
                                  "desktop-repository-history", "desktop-worktree-integration", "desktop-canvas-worktrees",
                                  "desktop-workspace-history", "desktop-remote-picker", "desktop-terminal-fit",
                                  "desktop-terminal-link", "desktop-shell"] + browserModes
            let extendedWorkspaceModes = ["desktop-review", "desktop-editor-conflict", "desktop-pdf", "desktop-app-shell"]
            if let mode = args.first, args.count == (extendedWorkspaceModes.contains(mode) ? 5 : workspaceModes.contains(mode) ? 4 : 3),
               ["input", "desktop-input", "desktop-terminal", "desktop-terminal-mouse", "desktop-terminal-keyboard", "desktop-terminal-link",
                "desktop-terminal-fit", "desktop-terminal-continue", "desktop-agent-resume",
                "desktop-agent-resume-restart", "desktop-pi-resume-restart",
                "desktop-repository", "desktop-repository-history", "desktop-worktree-integration", "desktop-canvas-worktrees", "desktop-files-search-groups", "desktop-files", "desktop-save-path-dialog", "desktop-editor-close-choices", "desktop-pdf", "desktop-file-drop", "desktop-canvas-drop", "desktop-editor-conflict", "desktop-browser-library", "desktop-engine-recovery",
                "desktop-power", "desktop-review", "desktop-relations", "desktop-dock", "desktop-skill-sources", "desktop-warnings",
                "desktop-workspace-history", "desktop-runtime-lifecycle", "desktop-remote-picker",
                "desktop-shell", "desktop-app-shell"].contains(mode) ||
               browserModes.contains(mode),
               let pid = Int32(args[1]), pid > 0 {
                try display.requireInputSession()
                guard #available(macOS 14.0, *) else {
                    throw ProbeError("window capture requires macOS 14 or newer")
                }
                let report = URL(fileURLWithPath: args[2])
                if args[0] == "desktop-input" {
                    try await MacOSProbeInput.verifyDesktop(pid: pid, report: report)
                } else if args[0] == "desktop-terminal-continue" {
                    try await MacOSProbeInput.verifyTerminalContinuation(pid: pid, report: report)
                } else if ["desktop-terminal", "desktop-terminal-mouse", "desktop-terminal-keyboard",
                           "desktop-terminal-fit", "desktop-terminal-link"].contains(args[0]) {
                    let mode: MacOSProbeInput.TerminalProbe = switch args[0] {
                    case "desktop-terminal-mouse": .mouse
                    case "desktop-terminal-keyboard": .keyboard
                    case "desktop-terminal-fit": .fit(URL(fileURLWithPath: args[3], isDirectory: true))
                    case "desktop-terminal-link": .link(URL(fileURLWithPath: args[3], isDirectory: true))
                    default: .shell
                    }
                    try await MacOSProbeInput.verifyTerminal(pid: pid, report: report, mode: mode)
                } else if ["desktop-agent-resume", "desktop-agent-resume-restart", "desktop-pi-resume-restart"].contains(args[0]) {
                    if args[0] == "desktop-agent-resume",
                       let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_RELATION_CONTEXT_CHIP"] {
                        try await MacOSProbeInput.verifyRelationContextChip(pid: pid, report: report, mode: mode)
                    } else if args[0] == "desktop-agent-resume",
                       ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_NOTIFICATION_FOCUS"] == "1" {
                        try await MacOSProbeInput.verifyNotificationFocus(pid: pid, report: report)
                    } else if args[0] == "desktop-agent-resume",
                       ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_AGENT_TAB_ACTIVITY"] == "1" {
                        try await MacOSProbeInput.verifyAgentTabActivity(pid: pid, report: report)
                    } else {
                        try await MacOSProbeInput.verifyAgentResume(pid: pid, report: report,
                                                                   restarted: args[0] != "desktop-agent-resume",
                                                                   pi: args[0] == "desktop-pi-resume-restart")
                    }
                } else if args[0] == "desktop-workspace-history" {
                    try await MacOSProbeInput.verifyWorkspaceHistory(pid: pid, report: report,
                        workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-runtime-lifecycle" {
                    try await MacOSProbeInput.verifyRuntimeLifecycle(pid: pid, report: report)
                } else if args[0] == "desktop-remote-picker" {
                    try await MacOSProbeInput.verifyRemotePicker(pid: pid, report: report,
                        workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-repository-history" {
                    try await MacOSProbeInput.verifyRepositoryHistory(pid: pid, report: report)
                } else if args[0] == "desktop-repository" {
                    try await MacOSProbeInput.verifyRepository(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-worktree-integration" {
                    try await MacOSProbeInput.verifyWorktreeIntegration(
                        pid: pid, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-canvas-worktrees" {
                    try await MacOSProbeInput.verifyCanvasWorktrees(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-files-search-groups" {
                    try await MacOSProbeInput.verifyFilesSearchGroups(
                        pid: pid, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-save-path-dialog" {
                    try await MacOSProbeInput.verifySavePathDialog(
                        pid: pid, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-editor-close-choices" {
                    try await MacOSProbeInput.verifyEditorCloseChoices(
                        pid: pid, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-files" {
                    let workspace = URL(fileURLWithPath: args[3], isDirectory: true)
                    try await MacOSProbeInput.verifyMarkdownDefault(pid: pid, report: report)
                    try await MacOSProbeInput.verifyDirectoryPagination(
                        pid: pid, report: report, workspace: workspace)
                    try await MacOSProbeInput.verifyFiles(
                        pid: pid, report: report, workspace: workspace)
                    try await MacOSProbeInput.verifyFileDrop(
                        pid: pid, report: report, workspace: workspace)
                } else if args[0] == "desktop-file-drop" {
                    let deadline = ContinuousClock().now.advanced(by: .seconds(12))
                    let app = AXUIElementCreateApplication(pid)
                    try MacOSProbeInput.boundMessaging(app)
                    try await MacOSProbeInput.pressDesktopControl(
                        "Show Files", app: app, pid: pid, until: deadline, activate: true)
                    try await MacOSProbeInput.verifyFileDrop(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-canvas-drop" {
                    try await MacOSProbeInput.verifyCanvasFileDrop(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-pdf" {
                    try await MacOSProbeInput.verifyPDF(
                        pid: pid, report: report, file: URL(fileURLWithPath: args[3]), seedDigest: args[4])
                } else if args[0] == "desktop-editor-conflict" {
                    try await MacOSProbeInput.verifyEditorConflicts(pid: pid, report: report,
                        workspace: URL(fileURLWithPath: args[3], isDirectory: true),
                        peerHarness: URL(fileURLWithPath: args[4]))
                } else if args[0] == "desktop-browser-library" {
                    try await MacOSProbeInput.verifyBrowserLibrary(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if mode == "desktop-browser-address-drag" {
                    try await MacOSProbeInput.verifyBrowserAddressDrag(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if mode == "desktop-browser-tab-close" {
                    try await MacOSProbeInput.verifyBrowserTabClose(
                        pid: pid, workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if mode == "desktop-browser-concurrent" {
                    try await MacOSProbeInput.verifyConcurrentBrowserPanels(pid: pid, report: report)
                } else if browserModes.contains(mode) {
                    try await MacOSProbeInput.verifyBrowserPanel(
                        pid: pid, report: report, workspace: URL(fileURLWithPath: args[3], isDirectory: true),
                        usePhysicalInput: mode != "desktop-browser-panel",
                        verifyEditorWheelRouting: mode == "desktop-browser-wheel-routing",
                        verifyTitleDrag: mode == "desktop-browser-title-drag")
                } else if args[0] == "desktop-engine-recovery" {
                    try await MacOSProbeInput.verifyEngineRecovery(pid: pid, report: report)
                } else if args[0] == "desktop-power" {
                    guard let enginePID = Int32(args[3]), enginePID > 0 else {
                        throw ProbeError("the power probe requires its fixture engine PID")
                    }
                    try await MacOSProbeInput.verifyWorkspacePower(pid: pid, enginePID: enginePID, report: report)
                } else if args[0] == "desktop-skill-sources" {
                    try await exerciseSkillSources(pid: pid, report: report,
                        until: ContinuousClock().now.advanced(by: .seconds(30)))
                } else if args[0] == "desktop-review" {
                    try await MacOSProbeInput.verifyReview(pid: pid, source: args[3],
                        workspace: URL(fileURLWithPath: args[4], isDirectory: true), report: report)
                } else if args[0] == "desktop-relations" {
                    try await MacOSProbeInput.verifyRelations(pid: pid)
                } else if args[0] == "desktop-dock" {
                    try await MacOSProbeInput.verifyDock(pid: pid, report: report)
                } else if args[0] == "desktop-shell" {
                    try await MacOSProbeInput.verifyShell(pid: pid, report: report,
                        workspace: URL(fileURLWithPath: args[3], isDirectory: true))
                } else if args[0] == "desktop-app-shell" {
                    try await MacOSProbeInput.verifyAppShell(pid: pid, report: report,
                        workspace: URL(fileURLWithPath: args[3], isDirectory: true),
                        data: URL(fileURLWithPath: args[4], isDirectory: true))
                } else if args[0] == "desktop-warnings" {
                    let deadline = ContinuousClock().now.advanced(by: .seconds(18))
                    let app = AXUIElementCreateApplication(pid)
                    try MacOSProbeInput.boundMessaging(app)
                    let warning = try await MacOSProbeInput.desktopControl(
                        "Cate preserved the damaged workspace document for recovery. Layout saving is paused.",
                        role: kAXStaticTextRole, app: app, pid: pid, until: deadline)
                    // The empty window's chooser stays read-only.
                    guard let openTerminal = try MacOSProbeInput.unique(
                        in: warning.window, pid: pid, role: kAXButtonRole, label: "Terminal"),
                        MacOSProbeInput.attribute(openTerminal, kAXEnabledAttribute) as? Bool == false else {
                        throw ProbeError("the quarantined workspace did not disable layout edits")
                    }
                    try await capture(pid: pid, to: report.appendingPathComponent("document-quarantined.png"),
                                      until: deadline, desktop: true, expectedLabels: [])
                } else {
                    try await MacOSProbeInput.verify(pid: pid, report: report)
                }
                return
            }
            guard args.count == 3, ["capture", "desktop-capture", "desktop-workspace"].contains(args[0]),
                  let pid = Int32(args[1]), pid > 0 else {
                throw ProbeError("expected preflight, capture <pid> <png>, or input <pid> <report>")
            }
            try display.requireCaptureSession()
            guard #available(macOS 14.0, *) else {
                throw ProbeError("window capture requires macOS 14 or newer")
            }
            try await capture(pid: pid, to: URL(fileURLWithPath: args[2]),
                              desktop: args[0] != "capture", workspace: args[0] == "desktop-workspace")
        } catch {
            FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
            exit(EXIT_FAILURE)
        }
    }

    @available(macOS 14.0, *)
    static func capture(pid: Int32, to path: URL, emitSummary: Bool = true,
                        until deadline: ContinuousClock.Instant? = nil, desktop: Bool = false,
                        workspace: Bool = false, expectedLabels: [String]? = nil,
                        matchWords: Bool = false, textRegion: CGRect? = nil,
                        windowID: CGWindowID? = nil, absentLabels: [String] = [],
                        prepareSample: (() throws -> Bool)? = nil,
                        pixelWitness: ((CGImage, CGRect) throws -> Bool)? = nil) async throws {
        let clock = ContinuousClock()
        let deadline = deadline ?? clock.now.advanced(by: .seconds(8))
        let expected = expectedLabels ?? (workspace
            ? ["Fixture Canvas", "Left Fixture Panel", "Right Fixture Panel"]
            : ["An infinite canvas for your terminals, editors and browsers."])
        var lastCapture: (CGImage, Capture)?
        var lastCaptureError: Error?
        while clock.now < deadline {
            if try prepareSample?() == false {
                try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(100))), tolerance: .zero)
                continue
            }
            let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            guard clock.now < deadline else { break }
            let owned = content.windows.filter { window in
                window.owningApplication?.processID == pid && window.windowLayer == 0 &&
                    (windowID == nil || windowID == window.windowID) &&
                    window.isOnScreen && window.frame.width > 0 && window.frame.height > 0
            }
            if owned.count > 1 {
                throw ProbeError("the fixture has more than one on-screen main window")
            }
            if let window = owned.first, windowID != nil || !desktop || window.title?.hasSuffix("Cate") == true {
                let filter = SCContentFilter(desktopIndependentWindow: window)
                let config = SCStreamConfiguration()
                let size = captureSize(for: window.frame.size, pointPixelScale: CGFloat(filter.pointPixelScale))
                config.width = size.width
                config.height = size.height
                config.showsCursor = false
                if pixelWitness != nil {
                    config.ignoreShadowsSingleWindow = true
                }
                let image: CGImage
                do {
                    image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
                } catch {
                    lastCaptureError = error
                    try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(100))),
                                          tolerance: .zero)
                    continue
                }
                guard clock.now < deadline else { break }
                let samples = desktop ? 0 : try matchingSamples(in: image)
                let labels = desktop ? try desktopLabels(in: image, expected: expected + absentLabels, matchWords: matchWords,
                                                         textRegion: textRegion) : nil
                let capture = Capture(pid: pid, window: window.windowID, width: image.width,
                                      height: image.height, matchingInteriorSamples: samples,
                                      desktopLabels: labels)
                let witnessed = try pixelWitness?(image, window.frame) ?? true
                if (samples >= 4 || labels == expected) && witnessed {
                    try savePNG(image, to: path)
                    if emitSummary { try printJSON(capture) }
                    return
                }
                lastCapture = (image, capture)
            }
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(100))), tolerance: .zero)
        }
        if let (image, capture) = lastCapture {
            try savePNG(image, to: path)
            if emitSummary { try printJSON(capture) }
            if pixelWitness != nil {
                throw ProbeError("the owned Cate window did not show the expected Browser Canvas pixels")
            }
            throw ProbeError(desktop ? "the Cate desktop capture did not match expected text \(expected), excluding \(absentLabels)" :
                             "the captured window lacks the expected Cate probe background")
        }
        if let lastCaptureError {
            let failure = lastCaptureError as NSError
            throw ProbeError("the owned window capture failed for \(path.lastPathComponent) " +
                             "(\(failure.domain) code \(failure.code)): \(failure.localizedDescription)")
        }
        throw ProbeError("the owned probe never presented an on-screen main window")
    }

    static func matchingSamples(in image: CGImage) throws -> Int {
        try interiorColors(in: image).filter { color in
            abs(Int((color >> 24) & 255) - 24) <= 8 &&
                abs(Int((color >> 16) & 255) - 33) <= 8 &&
                abs(Int((color >> 8) & 255) - 47) <= 8 && (color & 255) >= 250
        }.count
    }

    static func desktopLabels(in image: CGImage, expected: [String], matchWords: Bool,
                              textRegion: CGRect?) throws -> [String] {
        guard !expected.isEmpty else { return [] }
        let fast = try recognizedLabels(in: image, expected: expected, matchWords: matchWords,
                                        textRegion: textRegion, level: .fast)
        // Fast recognition misreads monospaced terminal glyphs; confirm a miss
        // with accurate recognition before reporting the label as absent.
        guard fast.count < expected.count else { return fast }
        return try recognizedLabels(in: image, expected: expected, matchWords: matchWords,
                                    textRegion: textRegion, level: .accurate)
    }

    private static func recognizedLabels(in image: CGImage, expected: [String], matchWords: Bool,
                                         textRegion: CGRect?, level: VNRequestTextRecognitionLevel) throws -> [String] {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = level
        request.usesLanguageCorrection = false
        if let textRegion { request.regionOfInterest = textRegion }
        try VNImageRequestHandler(cgImage: image).perform([request])
        let lines = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
        let observed = Set(matchWords ? lines.flatMap { $0.split(whereSeparator: \.isWhitespace).map(String.init) } : lines)
        // Sidebar and tab icons are read as a separate leading or trailing
        // token, so a whole label may also be followed or preceded by one.
        return expected.filter { label in
            observed.contains(label) || (!matchWords && lines.contains { line in
                line.hasSuffix(" " + label) || line.hasPrefix(label + " ")
            })
        }
    }

    static func interiorColors(in image: CGImage) throws -> [UInt32] {
        guard (8...2048).contains(image.width), (8...2048).contains(image.height),
              let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                                      bytesPerRow: image.width * 4, space: colorSpace,
                                      bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                          CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = context.data else {
            throw ProbeError("invalid window image dimensions or color buffer")
        }
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        var colors: [UInt32] = []
        for row in 2...6 {
            for column in 2...6 {
                let offset = image.width * 4 * (image.height * row / 8) + 4 * (image.width * column / 8)
                let rgb = UInt32(bytes[offset]) << 24 | UInt32(bytes[offset + 1]) << 16 |
                    UInt32(bytes[offset + 2]) << 8
                colors.append(rgb | UInt32(bytes[offset + 3]))
            }
        }
        return colors
    }

    private static func captureSize(for size: CGSize, pointPixelScale: CGFloat) -> (width: Int, height: Int) {
        // Scale both axes together so pixel witnesses can use window-relative coordinates.
        let scale = min(pointPixelScale, 2048 / max(size.width, size.height))
        return (min(2048, Int((size.width * scale).rounded(.up))),
                min(2048, Int((size.height * scale).rounded(.up))))
    }

    static func checkSampler() throws {
        let wide = captureSize(for: CGSize(width: 1600, height: 900), pointPixelScale: 2)
        let uncapped = captureSize(for: CGSize(width: 820, height: 592), pointPixelScale: 2)
        guard wide.width == 2048, wide.height == 1152, uncapped.width == 1640, uncapped.height == 1184 else {
            throw ProbeError("the window capture size changed the aspect ratio")
        }
        for (red, green, blue, expected): (UInt8, UInt8, UInt8, Int) in [(24, 33, 47, 25), (0, 0, 0, 0)] {
            let pixels = Data((0..<64).flatMap { _ in [red, green, blue, 255] })
            guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
                  let provider = CGDataProvider(data: pixels as CFData),
                  let image = CGImage(width: 8, height: 8, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: 32,
                                      space: colorSpace, bitmapInfo: [.byteOrder32Big, CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue)],
                                      provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent),
                  try matchingSamples(in: image) == expected else {
                throw ProbeError("the sRGB pixel sampler did not classify the fixture correctly")
            }
        }
    }

    static func savePNG(_ image: CGImage, to path: URL) throws {
        guard let writer = CGImageDestinationCreateWithURL(path as CFURL, UTType.png.identifier as CFString, 1, nil) else {
            throw ProbeError("could not create the window PNG")
        }
        CGImageDestinationAddImage(writer, image, nil)
        guard CGImageDestinationFinalize(writer) else {
            throw ProbeError("could not write the window PNG")
        }
    }

    static func printJSON(_ value: some Encodable) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let bytes = try encoder.encode(value)
        FileHandle.standardOutput.write(bytes + Data([10]))
    }
}

@available(macOS 14.0, *)
extension MacOSProbeInput {
    static func verifyAgentTabActivity(pid: Int32, report: URL) async throws {
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let deadline = ContinuousClock().now.advanced(by: .seconds(30))
        let title = "Fixture Terminal"
        let initial = try await desktopControl(title, role: kAXRadioButtonRole, app: app, pid: pid,
                                               until: deadline, activate: true, maximumWait: .seconds(14))
        guard try unique(in: initial.element, pid: pid, role: kAXGroupRole, label: "Working") == nil else {
            throw ProbeError("the exited fixture terminal exposed a working status")
        }

        try await pressDesktopControl("Resume agent", app: app, pid: pid, until: deadline)
        func mountedTab(isWorking: Bool) throws -> AXUIElement? {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, initial.window),
                  let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: title)
            else { return nil }
            let activity = try unique(in: tab, pid: pid, role: kAXGroupRole, label: "Working")
            return (activity != nil) == isWorking ? tab : nil
        }

        _ = try await waitFor(until: deadline, failure: "the resumed agent's tab did not expose Working") {
            try mountedTab(isWorking: true)
        }
        try Data().write(to: report.appendingPathComponent("codex-turn-observed"), options: .atomic)

        _ = try await waitFor(until: deadline, failure: "the titled tab did not clear Working after the turn ended") {
            try mountedTab(isWorking: false)
        }
    }
}
