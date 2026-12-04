use super::*;
use gpui_kit::base::text::editor_host::parse_markdown;

#[test]
fn conventional_fenced_and_inline_code_stay_out_of_the_diagram_path() {
    let text: Arc<str> = "~~~js\nconst answer = 42\n~~~\n\n`mermaid`\n".into();
    let blocks = parse_markdown(&text, Arc::default()).unwrap();
    assert_eq!(blocks.len(), 2);
    let BlockNode::CodeBlock(fence) = &blocks[0] else {
        panic!("ordinary source remains a fenced code block");
    };
    assert!(retained_diagram_block(&text, fence).is_none());
    let (source, ending) = fenced_code_payload(&text, fence).unwrap();
    assert_eq!(format!("{source}{ending}"), "const answer = 42\n");
    assert!(matches!(blocks[1], BlockNode::Paragraph(_)));
}

#[test]
fn clipboard_item_preserves_the_exact_unicode_fence_body_and_final_line_ending() {
    let source = "cate panel list\n  echo \"Grüße <>&\"\n";
    let text = format!("```sh\n{source}```\n");
    let blocks = parse_markdown(&text, Arc::default()).unwrap();
    let BlockNode::CodeBlock(fence) = &blocks[0] else {
        panic!("expected a code fence");
    };
    let (body, ending) = fenced_code_payload(&text, fence).unwrap();
    let clipboard = ClipboardItem::new_string(format!("{body}{ending}"));
    assert_eq!(clipboard.text().unwrap().as_bytes(), source.as_bytes());
}

#[test]
fn unchanged_mermaid_source_stays_copyable_after_the_prose_changes() {
    let source = "graph LR; A-->B\n";
    let diagram_for = |prose| {
        let text: Arc<str> = format!("{prose}\n\n```mermaid\n{source}```\n").into();
        let blocks = parse_markdown(&text, Arc::default()).unwrap();
        let BlockNode::CodeBlock(fence) = &blocks[1] else {
            panic!("expected a code fence after the prose");
        };
        let diagram = retained_diagram_block(&text, fence).unwrap();
        assert_eq!(diagram.kind(), DiagramKind::Mermaid);
        assert_eq!(diagram.source(), source);
        diagram
    };
    let original = Arc::new(diagram_for("Original prose"));
    let edited = diagram_for("Changed prose");
    let feedback = DiagramFeedback::new(Arc::clone(&original), "Diagram preview is unavailable.");
    assert!(feedback.message_for(&original).is_some());
    assert_eq!(feedback.message_for(&edited), None);
}
