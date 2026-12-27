// The app's colors come from the core's active theme (`core.theme`, this
// device's Appearance settings, Graphite by default), never from a palette of
// its own. Views read them by meaning from the environment:
// `@Environment(\.palette) var palette` then `palette.textMuted`, or as a
// style, `.foregroundStyle(.theme(\.textMuted))`. `themed(_:)` at the root
// applies the theme's appearance and accent and tells the core the system's
// appearance, which the theme follows while its setting is `system`.

import SwiftUI
import UIKit

/// The active theme's colors by meaning. Before the core's first theme (a
/// first launch) each falls back to the matching system color.
struct Palette: Equatable {
    let theme: CoreTheme?
    private let colors: [String: Color]
    private let terminalColors: [String: Color]

    init(_ theme: CoreTheme?) {
        self.theme = theme
        colors = (theme?.colors ?? [:]).compactMapValues(Color.init(hex:))
        terminalColors = (theme?.terminal ?? [:]).compactMapValues(Color.init(hex:))
    }

    static func == (a: Palette, b: Palette) -> Bool { a.theme == b.theme }

    /// The theme's light or dark; nil (the system's) before a theme.
    var colorScheme: ColorScheme? { theme.map { $0.appearance == "light" ? .light : .dark } }

    /// Any app token by name (`surface-4`, `git-modified`, ...); nil when the
    /// theme has none.
    func color(_ token: String) -> Color? { colors[token] }
    /// A terminal palette color by name (`background`, `cursor`, ...).
    func terminal(_ name: String) -> Color? { terminalColors[name] }
    /// The terminal's 16 ANSI colors in order; empty when the theme has none.
    var ansi: [Color] { (theme?.ansi ?? []).compactMap(Color.init(hex:)) }
    private func token(_ name: String, _ fallback: UIColor) -> Color { colors[name] ?? Color(fallback) }

    /// The screen's background (`surface-0`).
    var background: Color { token("surface-0", .systemBackground) }
    /// Cards, rows, sheets (`surface-1`).
    var surface: Color { token("surface-1", .secondarySystemBackground) }
    /// Something raised on a surface: a field, a tile (`surface-2`).
    var raised: Color { token("surface-2", .tertiarySystemBackground) }
    /// Higher still: a pressed or selected control (`surface-3`).
    var elevated: Color { token("surface-3", .systemFill) }
    /// A hover or highlight wash over any surface (`surface-hover`).
    var highlight: Color { token("surface-hover", .quaternarySystemFill) }
    /// The canvas behind panel tiles (`canvas-bg`).
    var canvas: Color { token("canvas-bg", .systemGroupedBackground) }
    /// The canvas grid's dots (`grid-dot`).
    var gridDot: Color { token("grid-dot", .quaternaryLabel) }
    /// Hairlines and outlines (`border-subtle`).
    var border: Color { token("border-subtle", .separator) }
    /// Firmer outlines (`border-strong`).
    var borderStrong: Color { token("border-strong", .opaqueSeparator) }
    var textPrimary: Color { token("text-primary", .label) }
    var textSecondary: Color { token("text-secondary", .secondaryLabel) }
    var textMuted: Color { token("text-muted", .tertiaryLabel) }
    /// The theme's accent (`focus-blue`), also the app's tint.
    var accent: Color { token("focus-blue", .tintColor) }
    /// Destructive roles and deleted lines (`git-deleted`).
    var destructive: Color { token("git-deleted", .systemRed) }
    /// Added lines (`git-added`).
    var added: Color { token("git-added", .systemGreen) }
}

extension EnvironmentValues {
    /// The active theme's colors; set by `themed(_:)` at the root.
    @Entry var palette = Palette(nil)
}

/// A palette color as a style that follows the environment's palette:
/// `.foregroundStyle(.theme(\.textSecondary))`.
struct ThemeStyle: ShapeStyle {
    let color: KeyPath<Palette, Color> & Sendable

    func resolve(in environment: EnvironmentValues) -> Color {
        environment.palette[keyPath: color]
    }
}

extension ShapeStyle where Self == ThemeStyle {
    static func theme(_ color: KeyPath<Palette, Color> & Sendable) -> ThemeStyle { ThemeStyle(color: color) }
}

extension Color {
    /// A `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa` color (the core sends
    /// `#rrggbbaa`); nil for anything else.
    init?(hex: String) {
        guard hex.hasPrefix("#") else { return nil }
        let digits = hex.dropFirst()
        let expanded: String
        switch digits.count {
        case 3, 4: expanded = String(digits.flatMap { [$0, $0] })
        case 6, 8: expanded = String(digits)
        default: return nil
        }
        guard expanded.allSatisfy(\.isHexDigit), let bits = UInt32(expanded, radix: 16) else { return nil }
        let rgba = expanded.count == 6 ? (bits << 8) | 0xff : bits
        self.init(.sRGB,
                  red: Double((rgba >> 24) & 0xff) / 255,
                  green: Double((rgba >> 16) & 0xff) / 255,
                  blue: Double((rgba >> 8) & 0xff) / 255,
                  opacity: Double(rgba & 0xff) / 255)
    }
}

extension View {
    /// The root of the app: the core's theme as the palette, its appearance
    /// as the color scheme, its accent as the tint; and the system's
    /// appearance told to the core.
    func themed(_ core: CoreHost) -> some View {
        let palette = Palette(core.theme)
        return environment(\.palette, palette)
            .preferredColorScheme(palette.colorScheme)
            .tint(palette.accent)
            .background(SystemAppearance { core.setAppearance(dark: $0) })
    }
}

/// Reports the system's light or dark, now and on every change. Read from
/// the screen, whose traits are the system's: the window's are the theme's
/// (`preferredColorScheme`).
private struct SystemAppearance: UIViewRepresentable {
    let changed: (Bool) -> Void

    func makeUIView(context: Context) -> Reporter {
        let view = Reporter()
        view.changed = changed
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: Reporter, context: Context) {
        view.changed = changed
    }

    final class Reporter: UIView {
        var changed: ((Bool) -> Void)?
        private var registration: (any UITraitChangeRegistration)?
        private weak var scene: UIWindowScene?
        private var active: NSObjectProtocol?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard let next = window?.windowScene, next !== scene else { return }
            if let registration, let scene { scene.unregisterForTraitChanges(registration) }
            scene = next
            registration = next.registerForTraitChanges([UITraitUserInterfaceStyle.self]) { [weak self] (_: UIWindowScene, _) in
                self?.report()
            }
            // Coming back to the front catches a change the scene's traits
            // did not report.
            active = active ?? NotificationCenter.default.addObserver(
                forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main
            ) { [weak self] _ in MainActor.assumeIsolated { self?.report() } }
            report()
        }

        private func report() {
            guard let screen = scene?.screen else { return }
            changed?(screen.traitCollection.userInterfaceStyle == .dark)
        }
    }
}

/// What scrolls under a header fades out towards the top of the screen, with
/// no line where the header ends; its buttons float on it as glass.
struct HeaderFade: View {
    /// How far it reaches past the header.
    static let reach: CGFloat = 20
    let color: Color
    /// The header's, with the status bar.
    let height: CGFloat

    var body: some View {
        LinearGradient(stops: [
            .init(color: color.opacity(0.96), location: 0),
            .init(color: color.opacity(0.94), location: 0.55),
            .init(color: color.opacity(0.78), location: 0.72),
            .init(color: color.opacity(0.3), location: 0.9),
            .init(color: color.opacity(0), location: 1),
        ], startPoint: .top, endPoint: .bottom)
        .frame(height: height + Self.reach)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

extension View {
    /// The system's navigation bar over a `HeaderFade` in place of its own
    /// background and edge effect.
    func headerFade(_ color: Color) -> some View {
        overlay {
            GeometryReader { proxy in
                HeaderFade(color: color, height: proxy.safeAreaInsets.top)
                    .frame(maxHeight: .infinity, alignment: .top)
                    .ignoresSafeArea()
            }
            .allowsHitTesting(false)
        }
        .scrollEdgeEffectHidden(true, for: .top)
        .toolbarBackgroundVisibility(.hidden, for: .navigationBar)
    }
}
