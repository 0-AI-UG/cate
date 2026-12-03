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
