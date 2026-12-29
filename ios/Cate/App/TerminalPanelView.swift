// A terminal panel, live: SwiftTerm draws the screen the core streams
// (`terminal.*` in the core API) and sends keystrokes back. As every view, it
// draws the PTY's grid whole, with the font fitted to the screen, and pinching
// zooms in. It says which grid fits this screen; while another screen holds the
// PTY at another, a cover takes the panel, shows its screen small and takes it
// here. Until the size is known nothing of the terminal shows, and a wait
// that takes longer shows a spinner, as on the desktop. What the program wrote last
// rests above the keys (TerminalInputBar), which float on the terminal's own
// background: text on its way past them, or up under the header, fades out
// first (TerminalFades).
// TerminalTouch handles touches. Its background matches other panels
// and its text, cursor and ANSI colors come from the theme's terminal palette.

import SwiftTerm
import SwiftUI
import UIKit

struct TerminalPanelView: View {
    let workspaceId: String
    let panel: Panel
    @Environment(CoreHost.self) private var core
    @State private var controller = TerminalController()

    var body: some View {
        Content(workspaceId: workspaceId, panelId: panel.id, doing: doing, controller: controller)
            .panelTitle(panel.title)
    }

    /// The terminal, or the cover while another screen holds it.
    struct Content: View {
        let workspaceId: String
        let panelId: String
        let doing: String?
        let controller: TerminalController
        var host: (any TerminalHost)?

        var body: some View {
            TerminalSurface(workspaceId: workspaceId, panelId: panelId, controller: controller, host: host)
                .overlay {
                    ZStack {
                        if let holder = controller.heldBy {
                            // Gone at once: the terminal goes back with it.
                            TerminalHeld(holder: holder, doing: doing, controller: controller)
                                .transition(.asymmetric(insertion: .opacity, removal: .identity))
                        }
                    }
                    .animation(.easeOut(duration: 0.2), value: controller.heldBy)
                }
        }
    }

    /// What the panel's agent is doing, while one runs.
    private var doing: String? {
        guard let agent = core.workspace(workspaceId)?.agents.first(where: { $0.panelId == panel.id }), agent.present else { return nil }
        let state: String? = switch agent.phase {
        case "running": "is working"
        case "blocked": "is waiting for your answer"
        case "attention": "finished its turn"
        case "finished": "finished"
        case "unknown": "is running"
        default: nil
        }
        return state.map { "\(agent.agentName ?? "The agent") \($0)" }
    }
}

/// Over a terminal another screen holds at its own size: a solid cover with
/// who has it, what its agent is doing, and taking it here. The terminal keeps
/// running and its screen shows small, as it is there.
private struct TerminalHeld: View {
    @Environment(\.palette) private var palette
    let holder: TerminalHolder
    let doing: String?
    let controller: TerminalController

    var body: some View {
        VStack(spacing: 24) {
            screen.layoutPriority(-1)
            VStack(spacing: 6) {
                Label("In use on \(holder.name)", systemImage: holder.isPhone ? "iphone" : "laptopcomputer")
                    .font(.headline)
                if let doing { Text(doing).font(.subheadline).foregroundStyle(.secondary) }
            }
            .multilineTextAlignment(.center)
            Button(action: controller.take) {
                Text("Use here")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(palette.canvas)
                    .padding(.horizontal, 28)
                    .frame(height: 48)
                    .background(palette.textPrimary, in: Capsule())
            }
            .buttonStyle(.plain)
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.surface.ignoresSafeArea())
    }

    private var screen: some View {
        TerminalPreview(controller: controller)
            .padding(.horizontal, 16)
            .padding(.vertical, 18)
            .background(palette.canvas, in: RoundedRectangle(cornerRadius: 20))
            .overlay(RoundedRectangle(cornerRadius: 20).stroke(palette.border))
            .shadow(color: .black.opacity(0.35), radius: 20, y: 12)
    }
}

/// The live terminal, lent by its viewport while the cover is up.
private struct TerminalPreview: UIViewRepresentable {
    let controller: TerminalController

    func makeUIView(context: Context) -> TerminalMiniature {
        let miniature = TerminalMiniature()
        controller.viewport?.lend(to: miniature)
        return miniature
    }

    func updateUIView(_ miniature: TerminalMiniature, context: Context) {}

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: TerminalMiniature, context: Context) -> CGSize? {
        uiView.size(fitting: proposal.replacingUnspecifiedDimensions())
    }

    static func dismantleUIView(_ miniature: TerminalMiniature, coordinator: ()) {
        miniature.giveBack()
    }
}

/// Holds a viewport's terminal, scaled down whole.
final class TerminalMiniature: UIView {
    fileprivate weak var viewport: TerminalViewport?
    fileprivate var terminal: CateTerminalView? { viewport?.terminal }

    func size(fitting space: CGSize) -> CGSize {
        guard let size = terminal?.bounds.size, size.width > 0, size.height > 0 else { return .zero }
        let scale = min(1, space.width / size.width, space.height / size.height)
        return CGSize(width: size.width * scale, height: size.height * scale)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard let terminal, terminal.superview === self, terminal.bounds.width > 0, terminal.bounds.height > 0 else { return }
        let scale = min(bounds.width / terminal.bounds.width, bounds.height / terminal.bounds.height)
        terminal.transform = CGAffineTransform(scaleX: scale, y: scale)
        terminal.center = CGPoint(x: bounds.midX, y: bounds.midY)
    }

    func giveBack() { viewport?.reclaim(from: self) }
}

/// The terminal and its input bar.
struct TerminalSurface: View {
    let workspaceId: String
    let panelId: String
    let controller: TerminalController
    /// Where the PTY is; the core unless given.
    var host: (any TerminalHost)?
    @Environment(\.panelOnScreen) private var onScreen
    @Environment(\.scenePhase) private var scene

    var body: some View {
        GeometryReader { proxy in
            // The terminal reaches behind the header, the keys and the
            // keyboard, and keeps its size as they come and go.
            TerminalScreen(workspaceId: workspaceId, panelId: panelId, controller: controller, host: host, onScreen: onScreen && scene == .active, header: proxy.safeAreaInsets.top, covered: proxy.safeAreaInsets.bottom + TerminalFades.gap)
                .overlay { TerminalFades(header: proxy.safeAreaInsets.top, keys: proxy.safeAreaInsets.bottom, more: controller.more) }
                .ignoresSafeArea(edges: .vertical)
        }
        .overlay {
            ZStack {
                if !controller.settled { TerminalWaiting(starting: controller.starting).transition(.opacity) }
            }
            .animation(.easeOut(duration: 0.15), value: controller.settled)
            .allowsHitTesting(false)
        }
        .overlay(alignment: .top) {
            if let message = controller.message, !controller.starting {
                Text(message)
                    .font(.callout)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(.regularMaterial, in: Capsule())
                    .padding(.top, 8)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { TerminalInputBar(controller: controller) }
    }
}

/// While the terminal has no size yet: a short wait shows nothing, which would
/// only flash.
private struct TerminalWaiting: View {
    let starting: Bool
    @State private var slow = false

    var body: some View {
        VStack(spacing: 10) {
            ProgressView()
            if starting { Text("Starting terminal").font(.footnote).foregroundStyle(.secondary) }
        }
        .opacity(slow ? 1 : 0)
        .accessibilityHidden(!slow)
        .task {
            guard (try? await Task.sleep(for: .milliseconds(250))) != nil else { return }
            withAnimation(.easeOut(duration: 0.2)) { slow = true }
        }
    }
}

/// Ends the text softly under the header and above the keys. Where there is
/// nothing more, lines at rest stop short of it.
private struct TerminalFades: View {
    @Environment(\.palette) private var palette
    /// How far above the keys' own margin the text rests.
    static let gap: CGFloat = 4
    /// It ends inside that margin, before the first key.
    private static let margin: CGFloat = 8
    /// How far it reaches over the text where there is more.
    private static let reach: CGFloat = 32
    let header: CGFloat
    let keys: CGFloat
    let more: TerminalMore

    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: 0) {
                palette.canvas.frame(height: max(0, header - Self.margin))
                fade(from: .bottom, to: .top).frame(height: Self.margin + (more.above ? Self.reach : 0))
            }
            .animation(.easeOut(duration: 0.2), value: more.above)
            Spacer(minLength: 0)
            VStack(spacing: 0) {
                fade(from: .top, to: .bottom).frame(height: Self.margin + Self.gap + (more.below ? Self.reach : 0))
                palette.canvas.frame(height: max(0, keys - Self.margin))
            }
            .animation(.easeOut(duration: 0.2), value: more.below)
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private func fade(from clear: UnitPoint, to solid: UnitPoint) -> LinearGradient {
        LinearGradient(colors: [palette.canvas.opacity(0), palette.canvas], startPoint: clear, endPoint: solid)
    }
}

/// The core's side of a terminal view.
@MainActor
protocol TerminalHost: AnyObject {
    func openTerminal(_ terminalId: String, workspaceId: String, panelId: String, events: @escaping (TerminalEvent) -> Void)
    func terminalInput(_ terminalId: String, _ data: String)
    func fitTerminal(_ terminalId: String, cols: Int, rows: Int)
    func takeTerminal(_ terminalId: String)
    func showTerminal(_ terminalId: String, shown: Bool)
    func openTerminalLink(_ terminalId: String, uri: String)
    func closeTerminal(_ terminalId: String)
}

extension CoreHost: TerminalHost {}

/// What the SwiftUI page shows of the terminal and asks of it.
@MainActor
@Observable
final class TerminalController {
    /// The PTY's state when it is not running.
    fileprivate(set) var message: String?
    /// The PTY is still starting.
    fileprivate(set) var starting = false
    /// The terminal has its size: before, nothing of it shows.
    fileprivate(set) var settled = false
    /// The keyboard is up.
    fileprivate(set) var typing = false
    /// The device whose size the PTY has, while it is not this screen's.
    fileprivate(set) var heldBy: TerminalHolder?
    @ObservationIgnored fileprivate var onTake: (() -> Void)?
    func take() { onTake?() }
    /// Where text goes on past what shows.
    fileprivate(set) var more = TerminalMore()
    /// Ctrl and alt armed on the bar.
    private(set) var modifiers = StickyModifiers()
    @ObservationIgnored private let haptic = UIImpactFeedbackGenerator(style: .light)
    @ObservationIgnored fileprivate weak var viewport: TerminalViewport?

    #if DEBUG
    /// The keyboard still holds typed text it could rewrite.
    var keyboardRemembers: Bool { viewport?.terminal.hasText == true }
    #endif

    /// A key of the bar.
    func press(_ key: TerminalKey) {
        guard let terminal = viewport?.terminal else { return }
        haptic.impactOccurred()
        let held = takeModifiers()
        terminal.forgetTypedText()
        terminal.send(key.bytes(applicationCursor: terminal.getTerminal().applicationCursor, ctrl: held.ctrl, alt: held.alt))
    }

    func toggle(_ path: WritableKeyPath<StickyModifiers, Bool>) {
        haptic.impactOccurred()
        modifiers[keyPath: path].toggle()
        arm()
    }

    func paste(_ text: String) {
        guard let terminal = viewport?.terminal else { return }
        haptic.impactOccurred()
        terminal.forgetTypedText()
        let bracketed = terminal.getTerminal().bracketedPasteMode
        terminal.send(txt: bracketed ? "\u{1b}[200~\(text)\u{1b}[201~" : text)
    }

    fileprivate func takeModifiers() -> (ctrl: Bool, alt: Bool) {
        let held = modifiers.take()
        arm()
        return held
    }

    /// Typed keys take the modifiers in SwiftTerm, which says when it did.
    private func arm() {
        let armed = modifiers
        viewport?.terminal.controlModifier = armed.ctrl
        viewport?.terminal.metaModifier = armed.alt
    }

    fileprivate func released() {
        guard let terminal = viewport?.terminal else { return }
        if !terminal.controlModifier { modifiers.ctrl = false }
        if !terminal.metaModifier { modifiers.alt = false }
    }

    func toggleKeyboard() {
        guard let terminal = viewport?.terminal else { return }
        if terminal.isFirstResponder {
            _ = terminal.resignFirstResponder()
        } else {
            _ = terminal.becomeFirstResponder()
        }
    }
}

private struct TerminalScreen: UIViewRepresentable {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    let workspaceId: String
    let panelId: String
    let controller: TerminalController
    let host: (any TerminalHost)?
    let onScreen: Bool
    /// How much of its upper edge the header covers.
    let header: CGFloat
    /// How much of its lower edge is not for text to rest in: the keys, the
    /// keyboard, and the gap above them.
    let covered: CGFloat

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> TerminalViewport {
        let viewport = TerminalViewport()
        let coordinator = context.coordinator
        coordinator.connect(viewport, core: host ?? core, controller: controller, workspaceId: workspaceId, panelId: panelId)
        controller.viewport = viewport
        viewport.terminal.terminalDelegate = coordinator
        viewport.terminal.onFirstResponder = { [controller] in controller.typing = $0 }
        viewport.onMore = { [controller] in controller.more = $0 }
        viewport.touch?.takeModifiers = { [weak controller] in controller?.takeModifiers() ?? (false, false) }
        coordinator.observeModifiers(of: viewport.terminal)
        viewport.apply(palette)
        viewport.cover(covered, header: header)
        viewport.onScreen = onScreen
        return viewport
    }

    func updateUIView(_ viewport: TerminalViewport, context: Context) {
        viewport.apply(palette)
        viewport.onScreen = onScreen
        guard covered != viewport.covered || header != viewport.header else { return }
        // With the keys, which move with the keyboard.
        if context.transaction.animation != nil {
            context.animate { viewport.cover(covered, header: header) }
        } else {
            viewport.cover(covered, header: header)
        }
    }

    static func dismantleUIView(_ viewport: TerminalViewport, coordinator: Coordinator) {
        coordinator.close()
    }

    @MainActor
    final class Coordinator: NSObject, @preconcurrency TerminalViewDelegate {
        let terminalId = UUID().uuidString
        private var core: (any TerminalHost)?
        private weak var viewport: TerminalViewport?
        private weak var controller: TerminalController?
        /// The person typed: bring the cursor into view with the echo.
        private var followCursor = false

        func connect(_ viewport: TerminalViewport, core: any TerminalHost, controller: TerminalController, workspaceId: String, panelId: String) {
            self.viewport = viewport
            self.core = core
            self.controller = controller
            core.openTerminal(terminalId, workspaceId: workspaceId, panelId: panelId) { [weak self] in
                self?.handle($0)
            }
            viewport.onScreenGrid = { [weak core, terminalId] grid in
                core?.fitTerminal(terminalId, cols: grid.cols, rows: grid.rows)
            }
            viewport.onLooking = { [weak core, terminalId] looking in
                core?.showTerminal(terminalId, shown: looking)
            }
            controller.onTake = { [weak core, terminalId] in core?.takeTerminal(terminalId) }
        }

        func observeModifiers(of terminal: CateTerminalView) {
            NotificationCenter.default.addObserver(self, selector: #selector(modifierReleased), name: .terminalViewControlModifierReset, object: terminal)
            NotificationCenter.default.addObserver(self, selector: #selector(modifierReleased), name: .terminalViewMetaModifierReset, object: terminal)
        }

        @objc private func modifierReleased() { controller?.released() }

        private func handle(_ event: TerminalEvent) {
            guard let viewport else { return }
            switch event {
            case .size(let cols, let rows):
                viewport.setGrid(Grid(cols: cols, rows: rows))
            case .held(let by):
                controller?.heldBy = by
                // Nothing to type while another screen's size is shown.
                if by != nil { _ = viewport.terminal.resignFirstResponder() }
            case .settled(let settled):
                controller?.settled = settled
                viewport.setSettled(settled)
            case .reset:
                // RIS, as xterm's reset: the serialized screen follows.
                viewport.terminal.feed(text: "\u{1b}c")
            case .output(let data):
                viewport.terminal.feed(byteArray: ArraySlice([UInt8](data)))
                viewport.rest(typed: followCursor)
                followCursor = false
            case .state(let status, let text):
                controller?.message = text
                controller?.starting = status == "starting"
            }
        }

        func close() {
            core?.closeTerminal(terminalId)
            core = nil
        }

        // MARK: TerminalViewDelegate

        func send(source: TerminalView, data: ArraySlice<UInt8>) {
            followCursor = true
            core?.terminalInput(terminalId, String(decoding: data, as: UTF8.self))
        }

        func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
            core?.openTerminalLink(terminalId, uri: link)
        }

        func clipboardCopy(source: TerminalView, content: Data) {
            UIPasteboard.general.string = String(decoding: content, as: UTF8.self)
        }

        // The terminal's size is the PTY's, set from `size` events.
        func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {}
        func setTerminalTitle(source: TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
        func scrolled(source: TerminalView, position: Double) {}
        func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}
    }
}

/// Shows the PTY's grid whole: the font is fitted so `cols` x `rows` cells
/// fill the screen, and pinching zooms in, with panning. At the fitted scale,
/// one finger scrolls the terminal, including with the keyboard open; two
/// fingers pan the grid. While zoomed, one finger pans the enlarged grid.
final class TerminalViewport: UIScrollView, UIScrollViewDelegate {
    let terminal = CateTerminalView(frame: .zero, font: TerminalViewport.font(ofSize: 12))

    private(set) var touch: TerminalTouch?
    /// How much of the lower edge text does not rest in (`cover`).
    private(set) var covered: CGFloat = 0
    /// How much of the upper edge the header covers.
    private(set) var header: CGFloat = 0
    /// Between the two, where text rests.
    private var open: CGFloat { bounds.height - header - covered }
    /// Where the grid begins: under the header, or lower when it leaves space,
    /// so that it always ends right above the keys.
    private var top: CGFloat { header + max(0, open - contentSize.height) }
    var onMore: ((TerminalMore) -> Void)?
    private var more = TerminalMore()
    private var grid: Grid?
    /// Where the terminal is while a cover shows it small.
    private weak var miniature: TerminalMiniature?
    /// Its place follows the program, until the person pans away.
    private var following = true
    /// The space the font is fitted to: the width, and the tallest uncovered
    /// height seen at that width, so the keyboard coming up does not shrink it.
    private var basis = CGSize.zero
    private var fittedTo: CGSize?
    private static let largestFont: CGFloat = 18
    /// The font size a terminal resized for this screen is read at.
    private static let readingFont: CGFloat = 12
    /// Takes the grid that fits this screen.
    var onScreenGrid: ((Grid) -> Void)?
    /// The person looks at the terminal, or no longer does.
    var onLooking: ((Bool) -> Void)?
    /// The panel is the one its screen shows.
    var onScreen = false { didSet { look() } }
    /// Only a terminal the person looks at takes this screen: not one kept
    /// behind another panel, nor one under a chat pushed over it, which leaves
    /// the window but stays open.
    private var looking = false
    private func look() {
        guard looking != (onScreen && window != nil) else { return }
        looking.toggle()
        onLooking?(looking)
        askedFor = .zero
        if looking { setNeedsLayout() }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        look()
    }

    /// The space this screen's grid was last asked for: again at another width,
    /// or once a row more fits (opening passes through smaller ones). The
    /// keyboard coming and going asks for nothing.
    private var askedFor = CGSize.zero
    /// Nothing shows until the first answer: it is asked for sooner than after
    /// a turn, which passes through more sizes.
    private var asked = false
    private var asking: DispatchWorkItem?
    init() {
        super.init(frame: .zero)
        delegate = self
        backgroundColor = .black
        for view in [self, terminal] as [UIScrollView] {
            view.contentInsetAdjustmentBehavior = .never
            view.topEdgeEffect.isHidden = true
            view.bottomEdgeEffect.isHidden = true
        }
        keyboardDismissMode = .interactive
        minimumZoomScale = 1
        maximumZoomScale = 1
        terminal.nativeBackgroundColor = .black
        terminal.nativeForegroundColor = .white
        terminal.keyboardDismissMode = .interactive
        // The system keyboard alone: the keys it lacks are in TerminalInputBar.
        terminal.inputAccessoryView = nil
        terminal.inputView = nil
        terminal.accessibilityIdentifier = "terminal"
        terminal.alpha = 0
        addSubview(terminal)
        terminal.onScroll = { [weak self] in self?.reportMore() }
        let touch = TerminalTouch(viewport: self, terminal: terminal)
        self.touch = touch
        terminal.panGestureRecognizer.require(toFail: touch.pan)
        panGestureRecognizer.require(toFail: touch.pan)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    private static func font(ofSize size: CGFloat) -> UIFont {
        UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
    }

    /// The shared panel background and the theme's terminal palette.
    private var palette: Palette?

    func apply(_ next: Palette) {
        guard next != palette else { return }
        palette = next
        let background = UIColor(next.canvas)
        backgroundColor = background
        terminal.nativeBackgroundColor = background
        if let foreground = next.terminal("foreground").map(UIColor.init) { terminal.nativeForegroundColor = foreground }
        if let cursor = next.terminal("cursor").map(UIColor.init) { terminal.caretColor = cursor }
        if let selection = next.terminal("selectionBackground").map(UIColor.init) { terminal.selectedTextBackgroundColor = selection }
        let ansi = next.ansi.map(Self.terminalColor)
        if ansi.count == 16 { terminal.installColors(ansi) }
    }

    private static func terminalColor(_ color: SwiftUI.Color) -> SwiftTerm.Color {
        var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0, alpha: CGFloat = 0
        UIColor(color).getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        func channel(_ value: CGFloat) -> UInt16 { UInt16(max(0, min(1, value)) * 65535) }
        return SwiftTerm.Color(red: channel(red), green: channel(green), blue: channel(blue))
    }

    /// Fades the terminal in once it is laid out as it stays; gone at once
    /// when it no longer is.
    func setSettled(_ settled: Bool) {
        guard settled else {
            terminal.layer.removeAllAnimations()
            terminal.alpha = 0
            return
        }
        UIView.animate(withDuration: 0.15, delay: 0, options: [.curveEaseOut, .allowUserInteraction]) { self.terminal.alpha = 1 }
    }

    /// Takes the PTY's grid at once: output after it is drawn on it.
    func setGrid(_ next: Grid) {
        guard next.cols > 0, next.rows > 0, next != grid else { return }
        grid = next
        fit()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.width != basis.width {
            basis = CGSize(width: bounds.width, height: open)
        } else if open > basis.height {
            basis.height = open
        }
        if fittedTo != basis { fit() }
        arrange()
        askForScreenGrid()
    }

    /// Once the screen has settled after opening or turning.
    private func askForScreenGrid() {
        let row = terminal.cellSize.height * Self.readingFont / terminal.font.pointSize
        guard looking, bounds.width > 0, bounds.width != askedFor.width || basis.height >= askedFor.height + row else { return }
        asking?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, looking, basis.height > 0 else { return }
            let cell = terminal.cellSize
            let scale = Self.readingFont / terminal.font.pointSize
            guard cell.width > 0, cell.height > 0 else { return }
            askedFor = basis
            asked = true
            onScreenGrid?(Grid(
                cols: max(1, Int(basis.width / (cell.width * scale))),
                rows: max(1, Int(basis.height / (cell.height * scale)))
            ))
        }
        asking = work
        DispatchQueue.main.asyncAfter(deadline: .now() + (asked ? 0.4 : 0.12), execute: work)
    }

    /// The header covers `header` of the upper edge, and the keys or the
    /// keyboard now `height` of the lower edge: what the program wrote last
    /// stays in view above them, and the grid comes back down with them.
    func cover(_ height: CGFloat, header: CGFloat) {
        guard height != covered || header != self.header else { return }
        let fromTop = contentOffset.y + top
        covered = height
        self.header = header
        verticalScrollIndicatorInsets = UIEdgeInsets(top: header, left: 0, bottom: height, right: 0)
        contentOffset.y = fromTop - top
        arrange()
        rest()
        let end = max(0, contentSize.height - open) - top
        if contentOffset.y > end { contentOffset.y = end }
        layoutIfNeeded()
    }

    func lend(to miniature: TerminalMiniature) {
        zoomScale = 1
        self.miniature = miniature
        miniature.viewport = self
        terminal.isUserInteractionEnabled = false
        miniature.addSubview(terminal)
        fit()
    }

    func reclaim(from miniature: TerminalMiniature) {
        guard self.miniature === miniature else { return }
        self.miniature = nil
        terminal.transform = .identity
        terminal.isUserInteractionEnabled = true
        addSubview(terminal)
        terminal.frame.origin = .zero
        fittedTo = nil
        fit()
    }

    /// The largest font (in quarter points) at which the grid fits `basis`.
    private func fit() {
        guard let grid else { return }
        if let miniature {
            // Small: read at one size, the miniature scales it.
            terminal.transform = .identity
            terminal.setGrid(cols: grid.cols, rows: grid.rows, font: Self.font(ofSize: Self.readingFont))
            miniature.invalidateIntrinsicContentSize()
            miniature.setNeedsLayout()
            return
        }
        guard basis.width > 0, basis.height > 0 else {
            // Not laid out yet: take the grid now, fit the font on layout.
            terminal.setGrid(cols: grid.cols, rows: grid.rows, font: terminal.font)
            contentSize = terminal.frame.size
            return
        }
        let zoom = zoomScale
        zoomScale = 1
        let cell = terminal.cellSize
        let size = terminal.font.pointSize
        var fontSize = min(
            basis.width / (CGFloat(grid.cols) * cell.width / size),
            basis.height / (CGFloat(grid.rows) * cell.height / size)
        )
        fontSize = max(2, (fontSize * 4).rounded(.down) / 4)
        terminal.setGrid(cols: grid.cols, rows: grid.rows, font: Self.font(ofSize: fontSize))
        while fontSize > 2, terminal.frame.width > basis.width + 0.5 || terminal.frame.height > basis.height + 0.5 {
            fontSize -= 0.25
            terminal.setGrid(cols: grid.cols, rows: grid.rows, font: Self.font(ofSize: fontSize))
        }
        fittedTo = basis
        contentSize = terminal.frame.size
        maximumZoomScale = max(1, Self.largestFont / fontSize)
        zoomScale = min(zoom, maximumZoomScale)
        sharpen()
        arrange()
    }

    /// At the fitted scale, reserve one-finger swipes for terminal scrolling.
    private func arrange() {
        let left = max(0, (bounds.width - contentSize.width) / 2)
        let inset = UIEdgeInsets(top: top, left: left, bottom: covered, right: 0)
        if contentInset != inset { contentInset = inset }
        let scrollsTerminal = zoomScale <= minimumZoomScale + 0.001
        terminal.isScrollEnabled = scrollsTerminal
        touch?.gridFits = scrollsTerminal
        panGestureRecognizer.minimumNumberOfTouches = scrollsTerminal ? 2 : 1
    }

    /// Redraws the text at the zoomed resolution instead of scaling pixels.
    private func sharpen() {
        terminal.contentScaleFactor = zoomScale * traitCollection.displayScale
        terminal.setNeedsDisplay()
    }

    /// Puts the last line the program wrote (an agent's status line lies below
    /// its cursor) right above the keys, with the cursor in view. Typing
    /// brings back what was panned away from; zoomed in, only the cursor.
    func rest(typed: Bool = false) {
        if typed { following = true }
        guard following, grid != nil, basis.height > 0 else { return }
        guard zoomScale <= minimumZoomScale + 0.001 else {
            if typed { scrollToCursor() }
            return
        }
        let screen = terminal.getTerminal()
        let cursor = screen.getCursorLocation().y
        let last = (0..<screen.rows).last { (screen.getLine(row: $0)?.getTrimmedLength() ?? 0) > 0 } ?? 0
        let cell = terminal.cellSize.height
        let below = CGFloat(max(last, cursor) + 1) * cell - open
        let y = min(max(0, below), max(0, CGFloat(cursor - 1) * cell)) - top
        if abs(contentOffset.y - y) > 0.5 { contentOffset.y = y }
    }

    /// Text goes on above or below: the grid's own rows, or the scrollback,
    /// which moves inside the grid.
    private func reportMore() {
        let past = contentOffset.y + top
        let next = TerminalMore(
            above: past > 1 || terminal.contentOffset.y > 1,
            below: contentSize.height - past - open > 1 || terminal.contentSize.height - terminal.bounds.height - terminal.contentOffset.y > 1
        )
        guard next != more else { return }
        more = next
        onMore?(next)
    }

    private func scrollToCursor() {
        let cell = terminal.cellSize
        let cursor = terminal.getTerminal().getCursorLocation()
        let rect = CGRect(
            x: CGFloat(cursor.x) * cell.width,
            y: terminal.contentOffset.y + CGFloat(cursor.y) * cell.height,
            width: cell.width,
            height: cell.height
        )
        scrollRectToVisible(convert(rect, from: terminal).insetBy(dx: -cell.width * 4, dy: -cell.height), animated: false)
    }

    // MARK: UIScrollViewDelegate

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { terminal }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) { following = false }

    func scrollViewDidScroll(_ scrollView: UIScrollView) { reportMore() }

    func scrollViewDidZoom(_ scrollView: UIScrollView) { arrange() }

    func scrollViewDidEndZooming(_ scrollView: UIScrollView, with view: UIView?, atScale scale: CGFloat) {
        sharpen()
    }
}

struct TerminalMore: Equatable {
    var above = false
    var below = false
}

struct Grid: Equatable {
    let cols: Int
    let rows: Int
}

/// SwiftTerm's view, sized to an exact grid and reporting the keyboard.
final class CateTerminalView: TerminalView {
    var onFirstResponder: ((Bool) -> Void)?
    var onScroll: (() -> Void)?

    override var contentOffset: CGPoint {
        didSet { onScroll?() }
    }

    // SwiftTerm maps a mouse-mode pan to button dragging. On a phone a
    // one-finger swipe scrolls instead; TerminalTouch sends wheel events.
    // Text selection by long press keeps SwiftTerm's own handling.
    override func mouseModeChanged(source: Terminal) {}

    // Predictions and rewrites would edit text the program already has.
    @objc var inlinePredictionType = UITextInlinePredictionType.no
    @objc var writingToolsBehavior = UIWritingToolsBehavior.none

    var cellSize: CGSize {
        let frame = getOptimalFrameSize()
        let terminal = getTerminal()
        return CGSize(width: frame.width / CGFloat(terminal.cols), height: frame.height / CGFloat(terminal.rows))
    }

    /// Exactly `cols` x `rows` cells in `font`. The frame is cleared while the
    /// font changes so the terminal never passes through another size.
    func setGrid(cols: Int, rows: Int, font: UIFont) {
        frame = .zero
        self.font = font
        let cell = cellSize
        frame = CGRect(x: 0, y: 0, width: cell.width * CGFloat(cols) + 0.5, height: cell.height * CGFloat(rows) + 0.5)
        layoutIfNeeded()
    }

    override func becomeFirstResponder() -> Bool {
        let became = super.becomeFirstResponder()
        if became { onFirstResponder?(true) }
        return became
    }

    override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned { onFirstResponder?(false) }
        return resigned
    }
}
