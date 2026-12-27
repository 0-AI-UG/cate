// An agent's reply as GitHub-flavored Markdown (tables, code blocks, lists,
// quotes, strikethrough, links, math), rendered by Textual in its GitHub style.

import SwiftUI
import Textual

struct MarkdownText: View, Equatable {
    let text: String
    /// Text can be selected. Off in a chat, where each selectable message
    /// would add its own touch handling and layout tracking to every scroll.
    var selectable = true

    var body: some View {
        if selectable {
            content.textual.textSelection(.enabled)
        } else {
            content
        }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 14) {
            ForEach(Array(MarkdownBlocks.split(text).enumerated()), id: \.offset) { _, block in
                MarkdownBlock(text: block, selectable: selectable).equatable()
            }
        }
    }
}

/// One of the text's blocks (`MarkdownBlocks`), already split: a chat shows
/// each as a row of its own.
struct MarkdownBlock: View, Equatable {
    let text: String
    let selectable: Bool

    var body: some View {
        Group {
            if MarkdownMath.isDisplayBlock(text) {
                Overflow {
                    textual.fixedSize(horizontal: true, vertical: true)
                }
                .textual.overflowMode(.scroll)
            } else if !selectable, MarkdownBlocks.isProse(text) {
                Prose(text: text)
            } else if !selectable, let code = MarkdownBlocks.code(text) {
                CodeBlock(code: code.text, language: code.language)
            } else {
                textual
            }
        }
        .foregroundStyle(.theme(\.textPrimary))
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var textual: some View {
        StructuredText(markdown: text, syntaxExtensions: [.math])
            .textual.structuredTextStyle(.gitHub)
    }

    /// A paragraph as one plain `Text` in the same style. Textual lays every
    /// paragraph out several times over (selection, attachments, links), which
    /// a scrolling chat pays for each row that comes into view.
    private struct Prose: View {
        let text: String
        @ScaledMetric(relativeTo: .body) private var size = 17.0

        var body: some View {
            Text(styled).lineSpacing(size / 4).fixedSize(horizontal: false, vertical: true)
        }

        private var styled: AttributedString {
            guard var result = try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnly)) else { return AttributedString(text) }
            for run in result.runs {
                let strong = run.inlinePresentationIntent?.contains(.stronglyEmphasized) == true
                if run.inlinePresentationIntent?.contains(.code) == true {
                    result[run.range].font = .system(size: size * 0.85, weight: strong ? .semibold : .regular, design: .monospaced)
                    result[run.range].backgroundColor = Self.codeBackground
                } else if strong {
                    let font = Font.body.weight(.semibold)
                    result[run.range].font = run.inlinePresentationIntent?.contains(.emphasized) == true ? font.italic() : font
                }
                if run.link != nil { result[run.range].foregroundColor = Self.link }
            }
            return result
        }

        // Textual's GitHub colors, which it keeps to itself.
        private static let codeBackground = Color(uiColor: UIColor(light: 0xF7F7F9, dark: 0x25262A))
        private static let link = Color(uiColor: UIColor(light: 0x2C65CF, dark: 0x4C8EF8))
    }
}
