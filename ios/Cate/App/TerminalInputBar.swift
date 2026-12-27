// The keys a phone's keyboard lacks, as glass keys over the terminal, above
// the keyboard when it is up: what agent CLIs and shells ask for in two rows,
// the rest behind the last key. Arrows repeat while held. Ctrl and alt are
// sticky: the next key or click takes them.

import SwiftUI

struct TerminalInputBar: View {
    @Environment(\.palette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    let controller: TerminalController
    @State private var more = false

    private static let symbols = ["|", "~", "/", "\\", "-", "_", "`", "$", "*", "&", "{", "}", "[", "]", "<", ">"]

    var body: some View {
        GlassEffectContainer(spacing: 6) {
            VStack(spacing: 6) {
                if more {
                    row {
                        modifier("alt", label: "Alt", \.alt)
                        key("home", label: "Home", .home)
                        key("end", label: "End", .end)
                        key("pgup", label: "Page up", .pageUp, repeats: true)
                        key("pgdn", label: "Page down", .pageDown, repeats: true)
                        symbol(0)
                        symbol(1)
                    }
                    row { ForEach(2..<9, id: \.self) { symbol($0) } }
                    row { ForEach(9..<16, id: \.self) { symbol($0) } }
                } else {
                    row {
                        key("esc", label: "Escape", .esc)
                        key("tab", label: "Tab", .tab)
                        key("⇧tab", label: "Shift Tab", .shiftTab)
                        modifier("ctrl", label: "Control", \.ctrl)
                        key("^C", label: "Control C", .interrupt)
                        PasteKey(color: palette.surface, glyph: palette.textPrimary, paste: controller.paste)
                            // It keeps the colors it is made with.
                            .id(colorScheme)
                            .frame(maxWidth: .infinity, minHeight: 44, maxHeight: 44)
                    }
                }
                row {
                    cap(label: controller.typing ? "Hide keyboard" : "Show keyboard", action: controller.toggleKeyboard) {
                        Image(systemName: controller.typing ? "keyboard.chevron.compact.down" : "keyboard")
                    }
                    arrow("arrow.left", label: "Left", .left)
                    arrow("arrow.down", label: "Down", .down)
                    arrow("arrow.up", label: "Up", .up)
                    arrow("arrow.right", label: "Right", .right)
                    cap(label: "Enter", action: { controller.press(.enter) }) { Image(systemName: "return") }
                    cap(label: more ? "Fewer keys" : "More keys", selected: more || controller.modifiers.alt, action: { more.toggle() }) {
                        Image(systemName: "ellipsis")
                    }
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .dynamicTypeSize(...DynamicTypeSize.large)
    }

    private func row(@ViewBuilder _ keys: () -> some View) -> some View {
        HStack(spacing: 6) { keys() }
    }

    private func cap(label: String, selected: Bool = false, repeats: Bool = false, action: @escaping () -> Void, @ViewBuilder content: () -> some View) -> some View {
        HeldButton(repeats: repeats, action: action) {
            content()
                .font(.system(.subheadline, design: .monospaced).weight(.medium))
                .lineLimit(1)
                .foregroundStyle(selected ? AnyShapeStyle(.white) : AnyShapeStyle(palette.textPrimary))
                .frame(maxWidth: .infinity, minHeight: 44)
                .contentShape(.capsule)
                // Not interactive glass: that swells and springs back on every tap.
                .glassEffect(selected ? .regular.tint(palette.accent) : .regular, in: .capsule)
        }
        .accessibilityLabel(label)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func key(_ title: String, label: String, _ key: TerminalKey, repeats: Bool = false) -> some View {
        cap(label: label, repeats: repeats, action: { controller.press(key) }) { Text(title) }
    }

    private func arrow(_ image: String, label: String, _ key: TerminalKey) -> some View {
        cap(label: label, repeats: true, action: { controller.press(key) }) { Image(systemName: image) }
    }

    private func symbol(_ index: Int) -> some View {
        key(Self.symbols[index], label: Self.symbols[index], .text(Self.symbols[index]))
    }

    private func modifier(_ title: String, label: String, _ path: WritableKeyPath<StickyModifiers, Bool>) -> some View {
        cap(label: label, selected: controller.modifiers[keyPath: path], action: { controller.toggle(path) }) { Text(title) }
    }
}

/// The system's paste control: it hands over the clipboard without asking
/// each time, which reading it for a key of our own does.
private struct PasteKey: UIViewRepresentable {
    let color: Color
    let glyph: Color
    let paste: (String) -> Void

    func makeCoordinator() -> Target { Target() }

    func makeUIView(context: Context) -> UIPasteControl {
        let look = UIPasteControl.Configuration()
        look.displayMode = .iconOnly
        look.cornerStyle = .capsule
        let traits = UITraitCollection(userInterfaceStyle: context.environment.colorScheme == .dark ? .dark : .light)
        look.baseBackgroundColor = UIColor(color).resolvedColor(with: traits)
        look.baseForegroundColor = UIColor(glyph).resolvedColor(with: traits)
        let control = UIPasteControl(configuration: look)
        control.target = context.coordinator
        return control
    }

    func updateUIView(_ control: UIPasteControl, context: Context) { context.coordinator.paste = paste }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UIPasteControl, context: Context) -> CGSize? {
        proposal.replacingUnspecifiedDimensions()
    }

    final class Target: UIResponder {
        var paste: (String) -> Void = { _ in }

        override init() {
            super.init()
            pasteConfiguration = UIPasteConfiguration(forAccepting: NSString.self)
        }

        override func paste(itemProviders: [NSItemProvider]) {
            for provider in itemProviders where provider.canLoadObject(ofClass: String.self) {
                _ = provider.loadObject(ofClass: String.self) { [weak self] text, _ in
                    guard let text else { return }
                    Task { @MainActor in self?.paste(text) }
                }
            }
        }
    }
}

/// A button that, when it repeats, acts again and again while held past a
/// beat; the lift then does nothing more.
private struct HeldButton<Label: View>: View {
    let repeats: Bool
    let action: () -> Void
    @ViewBuilder let label: Label
    @State private var repeated = false

    var body: some View {
        Button {
            if !repeated { action() }
            repeated = false
        } label: {
            label
        }
        .buttonStyle(Pressing { pressed in
            guard repeats, pressed else { return }
            repeated = false
            guard (try? await Task.sleep(for: .milliseconds(400))) != nil else { return }
            repeat {
                repeated = true
                action()
            } while (try? await Task.sleep(for: .milliseconds(80))) != nil
        })
    }

    /// Runs `held` while the button is down, cancelled when it lets go.
    private struct Pressing: ButtonStyle {
        let held: @MainActor (Bool) async -> Void

        func makeBody(configuration: Configuration) -> some View {
            let pressed = configuration.isPressed
            configuration.label
                .opacity(pressed ? 0.6 : 1)
                .scaleEffect(pressed ? 0.97 : 1)
                .animation(.easeOut(duration: 0.12), value: pressed)
                .task(id: pressed) { await held(pressed) }
        }
    }
}
