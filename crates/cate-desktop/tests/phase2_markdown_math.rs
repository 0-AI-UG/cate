#![cfg(all(target_os = "macos", feature = "native-ui"))]

use gpui_kit::base::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    editor_host::{BlockNode, InlineNode, parse_markdown},
    markdown_ast::Node,
};
use std::sync::Arc;

const GAUSSIAN: &str =
    r"f(x)=\frac{1}{\sigma\sqrt{2\pi}}\exp\left(-\frac{(x-\mu)^2}{2\sigma^2}\right)";

struct Formula;

impl MarkdownPlugin for Formula {
    fn name(&self) -> &str {
        "formula"
    }

    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::InlineMath(formula) = node else {
            return None;
        };
        Some(MarkdownNode::new(self.name(), ()).text(format!("<{}>", formula.value)))
    }
}

fn text(block: &BlockNode) -> String {
    let BlockNode::Paragraph(paragraph) = block else {
        panic!("expected Markdown paragraph: {block:?}");
    };
    paragraph.children().iter().map(InlineNode::text).collect()
}

#[test]
fn markdown_parser_retains_display_and_inline_dollar_formulas() {
    let source = format!("Before\n\n$$\n{GAUSSIAN}\n$$\n\nAfter");
    let parsed = parse_markdown(&source, Arc::default()).unwrap();
    let [before, BlockNode::CodeBlock(formula), after] = parsed.as_slice() else {
        panic!("display math must split from the two surrounding paragraphs: {parsed:?}");
    };
    assert_eq!(text(before), "Before");
    assert_eq!(formula.code().as_ref(), GAUSSIAN);
    assert!(formula.lang().is_none());
    assert_eq!(text(after), "After");

    let aligned = r"\begin{aligned}a &= b \\ c &= d\end{aligned}";
    let source = format!("$$\n{aligned}\n$$");
    let parsed = parse_markdown(&source, Arc::default()).unwrap();
    let [BlockNode::CodeBlock(formula)] = parsed.as_slice() else {
        panic!("aligned formula must be one display block: {parsed:?}");
    };
    assert_eq!(formula.code().as_ref(), aligned);

    let source = "Before\n\n$$\na +\n\nb\n$$\n\nAfter";
    let parsed = parse_markdown(source, Arc::default()).unwrap();
    let [_, BlockNode::CodeBlock(formula), _] = parsed.as_slice() else {
        panic!("blank lines inside formula must remain in a single display block: {parsed:?}");
    };
    assert_eq!(formula.code().as_ref(), "a +\n\nb");

    let with_inline_math = Arc::new(MarkdownExtensions::default().plugin(Formula));
    let parsed = parse_markdown("Emoji 🐈 $x$ and $$y$$", with_inline_math).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(text(&parsed[0]), "Emoji 🐈 <x> and <y>");
}

#[test]
fn markdown_parser_keeps_code_and_plain_dollars_in_their_original_contexts() {
    let defaults = Arc::new(MarkdownExtensions::default());
    for (source, expected) in [
        ("Prices are $5 and $10", "Prices are $5 and $10"),
        ("Unfinished $x", "Unfinished $x"),
        (r"Unfinished \(x", "Unfinished (x"),
        (r"Escaped \\(x\\)", r"Escaped \(x\)"),
    ] {
        let parsed = parse_markdown(source, defaults.clone()).unwrap();
        assert_eq!(parsed.len(), 1, "{source}");
        assert_eq!(text(&parsed[0]), expected, "{source}");
    }
    let extensions = Arc::new(MarkdownExtensions::default().plugin(Formula));
    for (source, expected) in [
        (r"`\(code\)` and $x$", r"\(code\) and <x>"),
        (r"\$escaped\$ and $x$", "$escaped$ and <x>"),
        (r"``a ` \(code\)`` and $x$", r"a ` \(code\) and <x>"),
    ] {
        let parsed = parse_markdown(source, extensions.clone()).unwrap();
        assert_eq!(parsed.len(), 1, "{source}");
        assert_eq!(text(&parsed[0]), expected, "{source}");
    }
    for (source, language, code) in [
        ("```tex\n\\(code\\)\n```", Some("tex"), r"\(code\)"),
        ("~~~~\n\\[code\\]\n~~~~", None, r"\[code\]"),
        (
            "```tex\n\\(unfinished code\\)",
            Some("tex"),
            r"\(unfinished code\)",
        ),
        ("    \\(code\\)", None, r"\(code\)"),
        ("```math\nx^2\n```", Some("math"), "x^2"),
    ] {
        let parsed = parse_markdown(source, extensions.clone()).unwrap();
        let [BlockNode::CodeBlock(block)] = parsed.as_slice() else {
            panic!("code should not be parsed as a math object: {parsed:?}");
        };
        assert_eq!(block.lang().as_deref(), language);
        assert_eq!(block.code().as_ref(), code);
    }
}

#[test]
#[ignore = "gap: mobile-markdown-math-delimiters"]
fn markdown_parser_recognizes_latex_inline_parentheses() {
    let inline = Arc::new(MarkdownExtensions::default().plugin(Formula));
    let source = r"Here, \(\mu\) is the mean and \(\sigma>0\) is the standard deviation.";
    let parsed = parse_markdown(source, inline).unwrap();
    assert_eq!(
        text(&parsed[0]),
        r"Here, <\mu> is the mean and <\sigma>0> is the standard deviation.",
        "legacy inline LaTeX delimiters should yield genuine formula nodes"
    );
}

#[test]
#[ignore = "gap: mobile-markdown-math-delimiters"]
fn markdown_parser_splits_a_multiline_latex_display_bracket_block() {
    let source = "\\[\na +\n\nb\n\\]";
    let parsed = parse_markdown(source, Arc::default()).unwrap();
    let [BlockNode::CodeBlock(formula)] = parsed.as_slice() else {
        panic!("legacy display delimiters should yield exactly one formula block: {parsed:?}");
    };
    assert_eq!(formula.code().as_ref(), "a +\n\nb");
}
