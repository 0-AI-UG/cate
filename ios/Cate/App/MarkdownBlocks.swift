import Foundation

/// A reply split into its Markdown blocks: paragraphs, headings, code,
/// lists, quotes, tables. Blocks part at blank lines outside code and math; an
/// indented line goes on the block before (a list item's next paragraph).
enum MarkdownBlocks {
    static func split(_ text: String) -> [String] {
        var blocks: [String] = []
        var current: [Substring] = []
        var fence: Substring?
        var math = false
        var blank = false
        for line in MarkdownMath.normalize(text).split(separator: "\n", omittingEmptySubsequences: false) {
            let trimmed = line.drop { $0 == " " }
            if let open = fence {
                current.append(line)
                if trimmed.hasPrefix(open) { fence = nil }
                continue
            }
            if math {
                current.append(line)
                if line.components(separatedBy: "$$").count.isMultiple(of: 2) { math = false }
                continue
            }
            if trimmed.isEmpty {
                blank = true
                continue
            }
            let indented = line.first == " " || line.first == "\t"
            // Display formulas own their overflow region even when an agent
            // puts no blank line between the equation and its explanation.
            if !indented, MarkdownMath.isDisplayBlock(String(line)) {
                if !current.isEmpty {
                    blocks.append(current.joined(separator: "\n"))
                    current = []
                }
                blocks.append(String(line))
                blank = false
                continue
            }
            if blank, !current.isEmpty, !indented {
                blocks.append(current.joined(separator: "\n"))
                current = []
            } else if blank, !current.isEmpty {
                current.append("")
            }
            blank = false
            if trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~") {
                fence = trimmed.prefix(3)
            } else if trimmed.hasPrefix("$$"),
                      line.components(separatedBy: "$$").count.isMultiple(of: 2) {
                math = true
            }
            current.append(line)
        }
        if !current.isEmpty { blocks.append(current.joined(separator: "\n")) }
        return blocks
    }

    /// A paragraph with inline marks alone (bold, code, links). Whatever could
    /// be another block, math, an image, HTML or a hard line break is not one.
    static func isProse(_ block: String) -> Bool {
        if block.contains(where: { "$<|".contains($0) }) || block.contains("![") || block.contains("  \n") || block.contains("\\\n") { return false }
        return block.split(separator: "\n", omittingEmptySubsequences: false).allSatisfy { line in
            guard let first = line.first, !" \t#>=~".contains(first), !line.hasPrefix("```") else { return false }
            // A list item, a rule, or the line under a heading.
            if "-+*".contains(first), line.dropFirst().first.map({ $0 == " " || $0 == "\t" || $0 == first }) ?? true, !isStrong(line) { return false }
            let digits = line.prefix { $0.isASCII && $0.isNumber }
            if !digits.isEmpty, let mark = line.dropFirst(digits.count).first, mark == "." || mark == ")" {
                let after = line.dropFirst(digits.count + 1).first
                if after == nil || after == " " || after == "\t" { return false }
            }
            // A link's or footnote's definition.
            return !(first == "[" && line.contains("]:"))
        }
    }

    /// The code of a block that is one fence and nothing else, also while its
    /// end has not come yet.
    static func code(_ block: String) -> (language: String, text: String)? {
        var lines = block.split(separator: "\n", omittingEmptySubsequences: false)
        guard let open = lines.first, let mark = open.first, mark == "`" || mark == "~" else { return nil }
        let fence = open.prefix { $0 == mark }
        let info = open.dropFirst(fence.count).trimmingCharacters(in: .whitespaces)
        guard fence.count >= 3, !info.contains("`") else { return nil }
        lines.removeFirst()
        if let end = lines.firstIndex(where: { line in
            let count = line.prefix { $0 == mark }.count
            return count >= fence.count && line.dropFirst(count).allSatisfy(\.isWhitespace)
        }) {
            guard end == lines.count - 1 else { return nil }
            lines.removeLast()
        }
        return (info.split(separator: " ").first.map(String.init) ?? "", lines.joined(separator: "\n"))
    }

    /// Starts with bold text, not with a rule of stars.
    private static func isStrong(_ line: Substring) -> Bool {
        line.hasPrefix("**") && line.dropFirst(2).first.map { $0 != "*" && $0 != " " } ?? false
    }
}
