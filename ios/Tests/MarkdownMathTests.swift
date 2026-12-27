// Run: swiftc ios/Cate/App/MarkdownMath.swift ios/Cate/App/MarkdownBlocks.swift
//      ios/Tests/MarkdownMathTests.swift -o /tmp/cate-math-tests && /tmp/cate-math-tests
import Foundation

@main
enum MarkdownMathTests {
    static func main() {
        let gaussian = #"$$ f(x)=\frac{1}{\sigma\sqrt{2\pi}}\exp\left(-\frac{(x-\mu)^2}{2\sigma^2}\right) $$"#
        let cases: [(String, String)] = [
            (gaussian, gaussian),
            ("$$\nf(x)=\\frac{1}{\\sigma\\sqrt{2\\pi}}\\exp\\left(-\\frac{(x-\\mu)^2}{2\\sigma^2}\\right)\n$$", "$$ f(x)=\\frac{1}{\\sigma\\sqrt{2\\pi}}\\exp\\left(-\\frac{(x-\\mu)^2}{2\\sigma^2}\\right) $$"),
            ("$$\n\\begin{aligned}a &= b \\\\ c &= d\\end{aligned}\n$$", "$$ \\begin{aligned}a &= b \\\\ c &= d\\end{aligned} $$"),
            ("`$$\na\n$$`", "`$$\na\n$$`"),
            (#"Here, \(\mu\) is the mean and \(\sigma>0\) is the standard deviation."#,
             #"Here, $\mu$ is the mean and $\sigma>0$ is the standard deviation."#),
            (#"\[x^2\]"#, "$$x^2$$"),
            (#"$x$ and $$y$$"#, #"$x$ and $$y$$"#),
            (#"`\(code\)` and \(x\)"#, #"`\(code\)` and $x$"#),
            (#"``a ` \(code\)`` and \(x\)"#, #"``a ` \(code\)`` and $x$"#),
            ("```tex\n\\(code\\)\n```\n\\(x\\)", "```tex\n\\(code\\)\n```\n$x$"),
            ("~~~~\n\\[code\\]\n~~~~\n\\[x\\]", "~~~~\n\\[code\\]\n~~~~\n$$x$$"),
            ("```tex\n\\(unfinished code\\)", "```tex\n\\(unfinished code\\)"),
            ("    \\(code\\)\n\n\\(x\\)", "    \\(code\\)\n\n$x$"),
            (#"Unfinished \(x"#, #"Unfinished \(x"#),
            (#"Escaped \\(x\\)"#, #"Escaped \\(x\\)"#),
            ("Emoji 🐈 \\(x\\)", "Emoji 🐈 $x$"),
        ]
        for (input, expected) in cases {
            let actual = MarkdownMath.normalize(input)
            precondition(actual == expected, "\(input.debugDescription): \(actual.debugDescription) != \(expected.debugDescription)")
        }
        let display = "$$ a +  b $$"
        let multiline = "$$\na +\n\nb\n$$"
        precondition(MarkdownBlocks.split("Before\n\n\(multiline)\n\nAfter") == ["Before", display, "After"])
        precondition(MarkdownBlocks.split("\\[\na +\n\nb\n\\]") == [display])
        precondition(MarkdownBlocks.split("```tex\n$$\n\n\\(x\\)\n```\n\nAfter") == ["```tex\n$$\n\n\\(x\\)\n```", "After"])
        precondition(MarkdownBlocks.split("One\n\nTwo") == ["One", "Two"])
        precondition(MarkdownBlocks.split("Before\n$$x^2$$\nAfter") == ["Before", "$$x^2$$", "After"])
        precondition(MarkdownMath.isDisplayBlock(gaussian))
        precondition(MarkdownMath.isDisplayBlock("```math\nx^2\n```"))
        precondition(!MarkdownMath.isDisplayBlock("```tex\nx^2\n```"))
        precondition(!MarkdownMath.isDisplayBlock("Before $$x^2$$"))
        precondition(!MarkdownMath.isDisplayBlock("$$x$$ and $$y$$"))
        let prose = ["Plain text.", "Two\nlines", "**Bold** first, `code` and [a link](https://a.b)", "*Slanted* start", "-5 degrees", "2024 was fine", "3.5 is a number", "[a link](x) first", "`code` first"]
        for text in prose { precondition(MarkdownBlocks.isProse(text), "prose: \(text.debugDescription)") }
        let other = ["# Title", "- item", "* item", "+ item", "1. item", "2) item", "Before:\n- item", "> quote", "| a | b |", "```\ncode\n```", "~~~\ncode\n~~~",
                     "Title\n===", "Title\n---", "***", "---", "-", "$x$ is math", "![image](a.png)", "a <br> b", "hard  \nbreak", "hard\\\nbreak", "[a]: https://a.b", "text\n    indented"]
        for text in other { precondition(!MarkdownBlocks.isProse(text), "not prose: \(text.debugDescription)") }
        let fences: [(String, String?, String?)] = [
            ("```swift\nlet a = 1\n\nlet b\n```", "swift", "let a = 1\n\nlet b"), ("```\nplain\n```", "", "plain"), ("```js\nstill com", "js", "still com"),
            ("````md\n```\ninner\n```\n````", "md", "```\ninner\n```"), ("```", "", ""),
            ("```js\na\n```\nText after", nil, nil), ("`code` in text", nil, nil), ("Text", nil, nil),
        ]
        for (block, language, text) in fences {
            let code = MarkdownBlocks.code(block)
            precondition(code?.language == language && code?.text == text, "code: \(block.debugDescription)")
        }
        print("Passed \(cases.count) normalization cases, \(prose.count + other.count) prose cases, 5 block-splitting cases and display-block checks")
    }
}
