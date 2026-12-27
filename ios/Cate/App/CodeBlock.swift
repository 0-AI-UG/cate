import JavaScriptCore
import SwiftUI

/// A code block in a chat, in the look Textual gives one, drawn by plain
/// labels: Textual lays every colored word out several times over, a few
/// missed frames for each block that scrolls in. Longer lines scroll sideways.
struct CodeBlock: UIViewRepresentable {
    let code: String
    let language: String
    @ScaledMetric(relativeTo: .body) private var size = 17.0 * 0.85

    func makeUIView(context: Context) -> CodeView { CodeView() }
    func updateUIView(_ view: CodeView, context: Context) { view.show(code, language: language, size: size) }
    func sizeThatFits(_ proposal: ProposedViewSize, uiView: CodeView, context: Context) -> CGSize? {
        CGSize(width: proposal.replacingUnspecifiedDimensions().width, height: uiView.fittingHeight)
    }
}

final class CodeView: UIScrollView {
    /// Lines to a label: a layer has a largest height it can draw.
    private static let linesTogether = 60
    private static let padding: CGFloat = 16
    private var labels: [UILabel] = []
    private var code = ""
    private var tokens: [CodeToken] = []
    private var language = ""
    private var size: CGFloat = 0
    private var coloring: Task<Void, Never>?

    init() {
        super.init(frame: .zero)
        backgroundColor = UIColor(light: 0xF7F7F9, dark: 0x25262A)
        layer.cornerRadius = 6
        showsVerticalScrollIndicator = false
        alwaysBounceVertical = false
        contentInsetAdjustmentBehavior = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    var fittingHeight: CGFloat { contentSize.height }

    func show(_ code: String, language: String, size: CGFloat) {
        if code == self.code, language == self.language, size == self.size { return }
        // Code that grows keeps its colors until the new ones are there.
        let kept = language == self.language && code.hasPrefix(self.code) ? tokens : []
        let rest = kept.isEmpty ? code : String(code.dropFirst(self.code.count))
        (self.code, self.language, self.size) = (code, language, size)
        coloring?.cancel()
        let known = CodeColors.known(code, language)
        draw(known ?? kept + [CodeToken(text: rest, type: "plain")])
        if known != nil || language.isEmpty { return }
        coloring = Task { [weak self] in
            let tokens = await CodeColors.tokens(code, language)
            if !Task.isCancelled { self?.draw(tokens) }
        }
    }

    private func draw(_ tokens: [CodeToken]) {
        self.tokens = tokens
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = size * 0.225
        paragraph.lineBreakMode = .byClipping
        let regular = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
        let strong = UIFont.monospacedSystemFont(ofSize: size, weight: .semibold)
        var parts = [NSMutableAttributedString()]
        var lines = 0
        for token in tokens {
            let style: [NSAttributedString.Key: Any] = [
                .font: CodeColors.strong.contains(token.type) ? strong : regular,
                .foregroundColor: CodeColors.colors[token.type] ?? CodeColors.plain, .paragraphStyle: paragraph,
            ]
            for (index, piece) in token.text.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
                if index > 0 {
                    lines += 1
                    if lines % Self.linesTogether == 0 { parts.append(NSMutableAttributedString()) }
                    else { parts[parts.count - 1].append(NSAttributedString(string: "\n", attributes: style)) }
                }
                if !piece.isEmpty { parts[parts.count - 1].append(NSAttributedString(string: String(piece), attributes: style)) }
            }
        }
        while labels.count > parts.count { labels.removeLast().removeFromSuperview() }
        while labels.count < parts.count {
            let label = UILabel()
            label.numberOfLines = 0
            addSubview(label)
            labels.append(label)
        }
        var y = Self.padding
        var width: CGFloat = 0
        for (label, part) in zip(labels, parts) {
            if !(label.attributedText?.isEqual(to: part) ?? false) { label.attributedText = part }
            let fit = label.sizeThatFits(CGSize(width: CGFloat.greatestFiniteMagnitude, height: .greatestFiniteMagnitude))
            label.frame = CGRect(x: Self.padding, y: y, width: ceil(fit.width), height: ceil(fit.height))
            y += ceil(fit.height) + (label === labels.last ? 0 : paragraph.lineSpacing)
            width = max(width, ceil(fit.width))
        }
        let content = CGSize(width: width + 2 * Self.padding, height: y + Self.padding)
        if contentSize != content {
            contentSize = content
            invalidateIntrinsicContentSize()
        }
    }
}

struct CodeToken: Sendable {
    let text: String
    let type: String
}

/// Colors code with the Prism that Textual ships, in its colors.
@MainActor
enum CodeColors {
    private static var cache: [String: [CodeToken]] = [:]
    private static var order: [String] = []

    static func known(_ code: String, _ language: String) -> [CodeToken]? { cache[language + "\n" + code] }

    static func tokens(_ code: String, _ language: String) async -> [CodeToken] {
        let tokens = await Prism.shared.tokens(code, language)
        let key = language + "\n" + code
        if cache.updateValue(tokens, forKey: key) == nil { order.append(key) }
        if order.count > 200 { cache[order.removeFirst()] = nil }
        return tokens
    }

    static let strong: Set<String> = ["keyword", "literal", "boolean", "mark"]
    static let plain = UIColor.label.withAlphaComponent(0.85)
    static let colors: [String: UIColor] = {
        let kinds: [[String]: UIColor] = [
            ["keyword", "literal", "boolean"]: UIColor(light: 0x9B2393, dark: 0xFC5FA3),
            ["builtin"]: UIColor(light: 0x3900A0, dark: 0xA167E6),
            ["string", "regex"]: UIColor(light: 0xC41A16, dark: 0xFC6A5D),
            ["char", "number", "tag"]: UIColor(light: 0x1C00CF, dark: 0xD0BF69),
            ["url"]: UIColor(light: 0x0E0EFF, dark: 0x5482FF),
            ["class-name"]: UIColor(light: 0x1C464A, dark: 0x9EF1DD),
            ["function", "function-name", "variable", "constant", "property"]: UIColor(light: 0x326D74, dark: 0x67B7A4),
            ["comment", "block-comment", "doc-comment"]: UIColor(light: 0x5D6C79, dark: 0x6C7986),
            ["mark"]: UIColor(light: 0x4A5560, dark: 0x92A1B1),
            ["preprocessor", "directive"]: UIColor(light: 0x643820, dark: 0xFD8F3F),
            ["attribute", "attr-name"]: UIColor(light: 0x815F03, dark: 0xBF8555),
            ["inserted"]: UIColor(light: 0x34C759, dark: 0x30D158),
            ["deleted"]: UIColor(light: 0xFF383C, dark: 0xFF4245),
        ]
        return Dictionary(uniqueKeysWithValues: kinds.flatMap { kinds, color in kinds.map { ($0, color) } })
    }()
}

private actor Prism {
    static let shared = Prism()
    private lazy var context: JSContext? = {
        guard let url = Bundle.main.url(forResource: "textual_Textual", withExtension: "bundle").flatMap(Bundle.init)?
            .url(forResource: "prism-bundle", withExtension: "js"),
            let script = try? String(contentsOf: url, encoding: .utf8) else { return nil }
        let context = JSContext()
        context?.evaluateScript(script)
        return context
    }()

    func tokens(_ code: String, _ language: String) -> [CodeToken] {
        let result = context?.objectForKeyedSubscript("tokenizeCode")?.call(withArguments: [code, language])?.toArray() as? [[String: String]]
        let tokens = (result ?? []).compactMap { token in token["content"].map { CodeToken(text: $0, type: token["type"] ?? "plain") } }
        // Never other text than the agent wrote.
        return tokens.map(\.text).joined() == code ? tokens : [CodeToken(text: code, type: "plain")]
    }
}

extension UIColor {
    convenience init(light: Int, dark: Int) {
        self.init { traits in
            let hex = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: 1)
        }
    }
}
