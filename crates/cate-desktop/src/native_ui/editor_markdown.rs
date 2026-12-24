use super::{browser_tabs::web_url, editor::PreviewScope, editor_preview_resources::PreviewImages};
use cate_desktop::MarkdownDiagramBlock;
use cate_protocol::browser_host::DiagramKind;
use cate_protocol::file_rpc::{FilePath, MAX_FILE_PATH_UNITS};
use gpui_kit::{
    App, ClipboardItem, Context, ElementId, ImageSource, Overflow, ParentElement, SharedString,
    StyleRefinement, Styled, Task, Window,
    base::text::{
        MarkdownExtensions,
        editor_host::{BlockNode, CodeBlock, parse_markdown},
    },
    component::{
        button::Button,
        text::{TextView, TextViewStyle},
    },
    div,
};
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub(super) struct DiagramFeedback {
    block: Arc<MarkdownDiagramBlock>,
    message: &'static str,
}

impl DiagramFeedback {
    pub fn new(block: Arc<MarkdownDiagramBlock>, message: &'static str) -> Self {
        Self { block, message }
    }

    fn message_for(&self, block: &MarkdownDiagramBlock) -> Option<&'static str> {
        self.block.matches(block).then_some(self.message)
    }
}

impl PartialEq for DiagramFeedback {
    fn eq(&self, other: &Self) -> bool {
        self.message_for(&other.block) == Some(other.message)
    }
}

impl Eq for DiagramFeedback {}

/// Whether the button of a code block says that it copied, until its timer ends.
struct Copied(Option<Task<()>>);

impl Copied {
    fn show(&mut self, cx: &mut Context<Self>) {
        self.0 = Some(cx.spawn(async move |copied, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            let _ = copied.update(cx, |copied, cx| {
                copied.0 = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

pub(super) fn preview(
    text: &Arc<str>,
    images: Arc<PreviewImages>,
    scope: Option<Arc<PreviewScope>>,
    feedback: Option<DiagramFeedback>,
    open_link: impl Fn(&SharedString, &mut Window, &mut App) + Send + Sync + 'static,
) -> TextView {
    let markdown = Arc::clone(text);
    let mut code_block = StyleRefinement::default();
    code_block.overflow.x = Some(Overflow::Scroll);
    TextView::markdown("editor-markdown-preview", text)
        .p_4()
        .scrollable(true)
        .style(TextViewStyle::default().code_block(code_block))
        .image_source(move |uri| {
            images.get(uri.as_ref()).map_or_else(
                || ImageSource::Custom(Arc::new(|_, _| None)),
                |image| ImageSource::Render(Arc::clone(image)),
            )
        })
        .code_block_actions(move |block, window, cx| {
            let start = block.span.map_or(0, |span| span.start);
            let copied = window.use_keyed_state(
                ElementId::NamedInteger("copied-markdown-code".into(), start as u64),
                cx,
                |_, _| Copied(None),
            );
            let label = match copied.read(cx) {
                Copied(Some(_)) => "Copied",
                Copied(None) => "Copy code",
            };
            let diagram = retained_diagram_block(&markdown, block);
            let copy = diagram
                .as_ref()
                .map(|diagram| (SharedString::from(diagram.source().to_owned()), ""))
                .or_else(|| fenced_code_payload(&markdown, block))
                .map(|(code, ending)| {
                    Button::new("copy-markdown-code")
                        .label(label)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                "{code}{ending}"
                            )));
                            copied.update(cx, Copied::show);
                            cx.stop_propagation();
                        })
                });
            let message = diagram
                .as_ref()
                .and_then(|diagram| feedback.as_ref()?.message_for(diagram));
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(block.lang().map(|language| div().text_xs().child(language)))
                .children(copy)
                .children(message.map(|message| div().text_xs().child(message)))
        })
        .link(move |link, _| {
            let path = scope.as_ref().map(|scope| &scope.path);
            admits_link(path, &link.url).then(|| link.clone())
        })
        .on_link_click(move |href, _, window, cx| {
            open_link(href, window, cx);
            cx.stop_propagation();
        })
}

fn admits_link(document: Option<&FilePath>, href: &str) -> bool {
    document.is_some_and(|path| web_url(href).is_some() || link_target(path, href).is_some())
}

pub(super) fn link_target(document: &FilePath, href: &str) -> Option<FilePath> {
    if !document.within_limit()
        || href.len() > MAX_FILE_PATH_UNITS
        || href.chars().any(char::is_control)
    {
        return None;
    }
    let (document, utf8) = match document {
        FilePath::Utf8(path) => (path.as_bytes(), true),
        FilePath::UnixBytes(path) => (path.as_slice(), false),
        FilePath::WindowsUtf16(_) => return None,
    };
    let mut path: Vec<Vec<u8>> = document
        .split(|byte| *byte == b'/')
        .map(<[u8]>::to_vec)
        .collect();
    path.pop()?;
    if path
        .iter()
        .any(|part| matches!(part.as_slice(), b"" | b"." | b".."))
    {
        return None;
    }

    let mut target = href.split(['?', '#']).next()?.split('/').peekable();
    while let Some(part) = target.next() {
        let part = decode_link_component(part)?;
        match part.as_slice() {
            b"." | b".." if target.peek().is_none() => return None,
            b"." => {}
            b".." => {
                path.pop()?;
            }
            _ => path.push(part),
        }
    }
    let resolved = path.join(&b'/');
    if resolved == document {
        return None;
    }
    let resolved = if utf8 {
        match String::from_utf8(resolved) {
            Ok(path) => FilePath::Utf8(path),
            Err(error) => FilePath::UnixBytes(error.into_bytes()),
        }
    } else {
        FilePath::UnixBytes(resolved)
    };
    resolved.within_limit().then_some(resolved)
}

fn decode_link_component(component: &str) -> Option<Vec<u8>> {
    let mut parts = component.split('%');
    let mut decoded = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let (hex, suffix) = part.split_at_checked(2)?;
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        decoded.push(u8::from_str_radix(hex, 16).ok()?);
        decoded.extend_from_slice(suffix.as_bytes());
    }
    if decoded.is_empty()
        || decoded
            .iter()
            .any(|&byte| matches!(byte, b'/' | b'\\' | b':'))
        || decoded
            .utf8_chunks()
            .any(|chunk| chunk.valid().chars().any(char::is_control))
    {
        return None;
    }
    Some(decoded)
}

/// The Mermaid and math blocks of `markdown`, parsed like the preview.
pub(super) fn diagram_blocks(markdown: &Arc<str>) -> Vec<MarkdownDiagramBlock> {
    fn walk(markdown: &Arc<str>, nodes: &[BlockNode], blocks: &mut Vec<MarkdownDiagramBlock>) {
        for node in nodes {
            match node {
                BlockNode::CodeBlock(block) => {
                    blocks.extend(retained_diagram_block(markdown, block));
                }
                BlockNode::Root { children, .. }
                | BlockNode::Blockquote { children, .. }
                | BlockNode::Surface { children, .. }
                | BlockNode::List { children, .. }
                | BlockNode::ListItem { children, .. } => walk(markdown, children, blocks),
                _ => {}
            }
        }
    }
    let mut blocks = Vec::new();
    if let Ok(nodes) = parse_markdown(markdown, Arc::new(MarkdownExtensions::default())) {
        walk(markdown, &nodes, &mut blocks);
    }
    blocks
}

fn retained_diagram_block(markdown: &Arc<str>, block: &CodeBlock) -> Option<MarkdownDiagramBlock> {
    let kind = match block.lang()?.as_ref() {
        "mermaid" => DiagramKind::Mermaid,
        "math" | "mathjax" => DiagramKind::MathJax,
        _ => return None,
    };
    let span = block.span?;
    let (code, ending) = fenced_code_payload(markdown, block)?;
    MarkdownDiagramBlock::from_parsed_fence(
        Arc::clone(markdown),
        span.start..span.end,
        kind,
        format!("{code}{ending}"),
    )
}

fn fenced_code_payload(markdown: &str, block: &CodeBlock) -> Option<(SharedString, &'static str)> {
    let span = BlockNode::CodeBlock(block.clone()).span()?;
    let raw = markdown
        .get(span.start..span.end)?
        .trim_start_matches([' ', '\t']);
    let marker = *raw.as_bytes().first()?;
    let width = raw.bytes().take_while(|&byte| byte == marker).count();
    if !matches!(marker, b'`' | b'~') || width < 3 {
        return None;
    }
    let code = block.code();
    let Some(opening_break) = raw.find(['\r', '\n']) else {
        return Some((code, ""));
    };
    let mut last_break = raw.rfind(['\r', '\n']).unwrap_or(opening_break);
    let tail = &raw[last_break + 1..];
    if raw.as_bytes()[last_break] == b'\n'
        && raw.as_bytes().get(last_break.wrapping_sub(1)) == Some(&b'\r')
    {
        last_break -= 1;
    }

    // GPUI removes the fence's final line ending from the parsed body.
    // The source span tells us whether to restore it, including in containers.
    let prefix = markdown[..span.start].rsplit(['\r', '\n']).next()?;
    let mut closing = Some(tail.trim_start_matches([' ', '\t']));
    for _ in prefix.bytes().filter(|&byte| byte == b'>') {
        closing = closing
            .and_then(|line| line.strip_prefix('>'))
            .map(|line| line.trim_start_matches([' ', '\t']));
    }
    let is_closed = closing.is_some_and(|line| {
        let fence = line.trim_end_matches([' ', '\t']);
        fence.len() >= width && fence.bytes().all(|byte| byte == marker)
    });
    let ending = if is_closed {
        (last_break > opening_break).then(|| &raw[last_break..])
    } else if last_break > opening_break && tail.is_empty() {
        Some(&raw[last_break..])
    } else if !code.is_empty() {
        Some(&markdown[span.end..])
    } else {
        None
    };
    Some((code, ending.and_then(line_ending).unwrap_or_default()))
}

fn line_ending(text: &str) -> Option<&'static str> {
    ["\r\n", "\n", "\r"]
        .into_iter()
        .find(|ending| text.starts_with(*ending))
}

#[cfg(test)]
#[path = "editor_markdown/editor_legacy.rs"]
mod editor_legacy;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::editor::{EditorSnapshot, PreviewScope};
    use cate_client::FileConnection;
    use cate_protocol::browser_host::MAX_DIAGRAM_SOURCE_BYTES;
    use gpui_kit::base::text::editor_host::parse_markdown;

    fn first_code_block(blocks: &[BlockNode]) -> Option<&CodeBlock> {
        blocks.iter().find_map(|block| match block {
            BlockNode::CodeBlock(code) => Some(code),
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => first_code_block(children),
            _ => None,
        })
    }

    fn copied_text(markdown: &str) -> Option<String> {
        let blocks = parse_markdown(markdown, Arc::default()).unwrap();
        let (code, ending) = fenced_code_payload(markdown, first_code_block(&blocks).unwrap())?;
        Some(format!("{code}{ending}"))
    }

    fn selected(markdown: &Arc<str>) -> Option<MarkdownDiagramBlock> {
        let blocks = parse_markdown(markdown, Arc::default()).unwrap();
        retained_diagram_block(markdown, first_code_block(&blocks)?)
    }

    #[test]
    fn markdown_diagram_selection_retains_exact_fence_source() {
        for (text, kind, expected) in [
            (
                "> ```mermaid\n> flowchart LR  \n> A --> B\n> ```\n",
                DiagramKind::Mermaid,
                "flowchart LR  \nA --> B\n",
            ),
            (
                "~~~math\r\nx^2 + Ж  \r\n~~~\r\n",
                DiagramKind::MathJax,
                "x^2 + Ж  \r\n",
            ),
            ("```mathjax\n x^2  ", DiagramKind::MathJax, " x^2  "),
        ] {
            let markdown: Arc<str> = Arc::from(text);
            let selected = selected(&markdown).unwrap();
            assert_eq!(selected.kind(), kind);
            assert_eq!(selected.source(), expected);
        }
        for text in [
            "```text\nflowchart LR\n```\n".to_owned(),
            "    ```mermaid\n    flowchart LR\n".to_owned(),
            format!(
                "```mermaid\n{}\n```",
                "x".repeat(MAX_DIAGRAM_SOURCE_BYTES as usize)
            ),
        ] {
            assert!(selected(&Arc::from(text.as_str())).is_none(), "{text:.40}");
        }
    }

    #[test]
    fn markdown_diagram_selection_uses_the_parsers_decoded_fence_language() {
        for (text, kind, source) in [
            (
                "> ```m&#101;rmaid title\n> flowchart LR\n> ```\n",
                DiagramKind::Mermaid,
                "flowchart LR\n",
            ),
            (
                "~~~math&#106;ax\r\nx^2\r\n~~~\r\n",
                DiagramKind::MathJax,
                "x^2\r\n",
            ),
        ] {
            let markdown: Arc<str> = Arc::from(text);
            let diagram = selected(&markdown).unwrap();
            assert_eq!(diagram.kind(), kind);
            assert_eq!(diagram.source(), source);
            assert!(diagram.is_from_snapshot(&markdown));
            assert!(!diagram.is_from_snapshot(&Arc::from(text)));
        }
        assert!(selected(&Arc::from("```m&amp;#101;rmaid\nflowchart LR\n```\n")).is_none());
    }

    #[test]
    fn markdown_diagram_selection_distinguishes_equal_snapshots_and_duplicate_fences() {
        let first = "```mermaid\nflowchart LR\n```\n";
        let markdown: Arc<str> = Arc::from(format!("{first}\n{first}"));
        let blocks = parse_markdown(&markdown, Arc::default()).unwrap();
        let diagrams = blocks
            .iter()
            .filter_map(|block| match block {
                BlockNode::CodeBlock(block) => retained_diagram_block(&markdown, block),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(diagrams.len(), 2);
        assert_eq!(diagrams[0].source(), diagrams[1].source());
        assert!(!diagrams[0].matches(&diagrams[1]));
        assert!(diagrams[0].matches(&selected(&Arc::clone(&markdown)).unwrap()));
        assert!(!diagrams[0].matches(&selected(&Arc::from(markdown.as_ref())).unwrap()));
    }

    #[test]
    fn markdown_diagram_action_and_feedback_use_the_exact_preview_observation() {
        let fence = "```mermaid\nflowchart LR\n```\n";
        let markdown: Arc<str> = Arc::from(format!("{fence}\n{fence}"));
        let blocks = parse_markdown(&markdown, Arc::default()).unwrap();
        let mut diagrams = blocks.iter().filter_map(|block| match block {
            BlockNode::CodeBlock(block) => retained_diagram_block(&markdown, block),
            _ => None,
        });
        let diagram = Arc::new(diagrams.next().unwrap());
        let sibling = diagrams.next().unwrap();
        let mut files = FileConnection::default();
        let attachment = files.attach().unwrap();
        let new_scope = || {
            Arc::new(PreviewScope {
                attachment,
                path: FilePath::Utf8("note.md".into()),
            })
        };
        let scope = new_scope();
        let current = EditorSnapshot {
            text: Some(Arc::clone(&markdown)),
            preview_visible: true,
            preview_scope: Some(Arc::clone(&scope)),
            ..EditorSnapshot::default()
        };
        assert!(current.admits_diagram(&scope, attachment, &diagram));
        assert!(current.admits_preview_text(&markdown));
        assert!(!current.admits_preview_text(&Arc::from(markdown.as_ref())));
        assert!(!current.admits_diagram(&scope, files.attach().unwrap(), &diagram));
        let mut changed_status = current.clone();
        changed_status.error = Some("Save Error".into());
        assert!(changed_status.admits_diagram(&scope, attachment, &diagram));
        let mut reopened = current.clone();
        reopened.preview_scope = Some(new_scope());
        assert!(!reopened.admits_diagram(&scope, attachment, &diagram));
        assert!(!reopened.admits_preview(&scope, attachment));
        let replaced_markdown = Arc::from(markdown.as_ref());
        let replaced_diagram = selected(&replaced_markdown).unwrap();
        assert!(!current.admits_diagram(&scope, attachment, &replaced_diagram));
        let mut closed = current;
        closed.preview_visible = false;
        assert!(!closed.admits_diagram(&scope, attachment, &diagram));

        let source = diagram.source();
        let unavailable = "Diagram preview is unavailable.";
        let feedback = DiagramFeedback::new(Arc::clone(&diagram), unavailable);
        assert_eq!(feedback.message_for(&diagram), Some(unavailable));
        assert_eq!(feedback.message_for(&sibling), None);
        assert_eq!(feedback.message_for(&replaced_diagram), None);
        assert_eq!(source, "flowchart LR\n");
    }

    #[test]
    fn markdown_links_resolve_confined_paths_in_the_source_encoding() {
        let document = FilePath::Utf8("docs/guide/readme.md".into());
        for (href, path) in [
            ("../index.md", "docs/index.md"),
            (
                "./example%20%C3%A9.md?raw=1#setup",
                "docs/guide/example é.md",
            ),
            ("../../src/a.rs", "src/a.rs"),
            ("literal%23name.md", "docs/guide/literal#name.md"),
        ] {
            assert_eq!(
                link_target(&document, href),
                Some(FilePath::Utf8(path.into()))
            );
        }
        assert_eq!(
            link_target(
                &FilePath::UnixBytes(b"docs/\xff/readme.md".to_vec()),
                "x.md"
            ),
            Some(FilePath::UnixBytes(b"docs/\xff/x.md".to_vec()))
        );
        for href in [
            "",
            "#setup",
            "/absolute.md",
            "//example.invalid/guide",
            "https://example.invalid/guide",
            "file:///srv/guide",
            "javascript:alert(1)",
            "a%3Ab",
            "a%2Fb",
            "a%5Cb",
            "a%00b",
            "a%0Ab",
            "malformed%2",
            "../../../outside.md",
            "%2e%2e/../../outside.md",
            "subdir/%2e",
            "./readme.md#here",
        ] {
            assert_eq!(link_target(&document, href), None, "{href}");
        }
    }

    #[test]
    fn remote_and_inline_image_sources_do_not_become_workspace_file_requests() {
        let document = FilePath::Utf8("docs/guide/readme.md".into());
        for source in [
            "https://example.invalid/a.png",
            "data:image/png;base64,AA==",
        ] {
            assert_eq!(link_target(&document, source), None, "{source}");
        }
        assert_eq!(
            link_target(&document, "./img/a%20b.png?raw=1#x"),
            Some(FilePath::Utf8("docs/guide/img/a b.png".into()))
        );
    }

    #[test]
    fn markdown_only_adds_absolute_web_links_accepted_by_the_workspace_browser() {
        let document = FilePath::Utf8("docs/readme.md".into());
        for address in [
            "https://example.invalid/view?q=1#anchor",
            "http://127.1:8443/app",
            "http://[::1]:8443/app",
            "http://subdomain.localhost:8443/app",
            "./other.md",
        ] {
            assert!(admits_link(Some(&document), address), "{address}");
        }
        for address in [
            "#anchor",
            "mailto:a@b.c",
            "https:///empty-authority",
            "https://user@example.invalid/",
            "https://example.invalid/has space",
            "//example.invalid/page",
            "ftp://example.invalid/file",
            "javascript:alert(1)",
            "file:///etc/hosts",
        ] {
            assert!(!admits_link(Some(&document), address), "{address}");
        }
    }

    #[test]
    #[ignore = "gap: markdown-links-without-source-file"]
    fn markdown_without_a_source_file_admits_web_and_absolute_links_only() {
        let web = "https://markdown.example.test/target";
        let absolute = "/repo/src/a.ts";
        let relative = "src/a.ts";
        let document = FilePath::Utf8("readme.md".into());

        assert!(admits_link(Some(&document), web));
        assert!(admits_link(Some(&document), relative));
        assert_eq!(
            [web, absolute, relative].map(|href| admits_link(None, href)),
            [true, true, false],
            "unscoped Markdown should keep web and absolute links and suppress relative links"
        );
    }

    #[test]
    fn markdown_links_preserve_percent_encoded_unix_names() {
        let utf8_document = FilePath::Utf8("docs/guide.md".into());
        let unix_document = FilePath::UnixBytes(b"docs/\xff/guide.md".to_vec());
        assert_eq!(
            link_target(&utf8_document, "./name%FF.md"),
            Some(FilePath::UnixBytes(b"docs/name\xff.md".to_vec()))
        );
        assert_eq!(
            link_target(&unix_document, "name%FE.md"),
            Some(FilePath::UnixBytes(b"docs/\xff/name\xfe.md".to_vec()))
        );
        assert!(admits_link(Some(&utf8_document), "name%FF.md"));

        for href in [
            "name%FF%2Fescape.md",
            "name%FF%5Cescape.md",
            "name%FF%3Aescape.md",
            "name%FF%00.md",
            "name%FF%0A.md",
            "name%FF%C2%85.md",
            "../%FF/../../escape.md",
        ] {
            assert_eq!(link_target(&utf8_document, href), None, "{href}");
        }
        assert_eq!(link_target(&unix_document, "../%FF/guide.md"), None);
    }

    #[test]
    fn markdown_copy_preserves_fenced_code_whitespace_in_plain_list_and_quote_blocks() {
        let code = "  let café = 42;  \n\n\tconsole.log(café)\n";
        let fence = format!("```js\n{code}```\n");
        let list = format!(
            "1. Example\n\n{}",
            fence
                .split_inclusive('\n')
                .map(|line| format!("   {line}"))
                .collect::<String>()
        );
        let quote = fence
            .split_inclusive('\n')
            .map(|line| format!("> {line}"))
            .collect::<String>();
        for markdown in [fence, list, quote] {
            let copied = copied_text(&markdown).unwrap();
            assert_eq!(copied, code, "{markdown:?}");
        }
    }

    #[test]
    fn markdown_copy_preserves_crlf_and_a_missing_eof_terminator() {
        for (markdown, expected) in [
            ("~~~\r\nline  \r\n~~~\r\n", Some("line  \r\n")),
            ("```\n\n```\n", Some("\n")),
            ("```\n```\n", Some("")),
            ("```sh\nunclosed  ", Some("unclosed  ")),
            ("```sh\nunclosed  \n", Some("unclosed  \n")),
            ("    indented example\n", None),
        ] {
            assert_eq!(copied_text(markdown).as_deref(), expected, "{markdown:?}");
        }
    }
}
