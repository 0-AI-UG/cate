use gpui::AppContext as _;
use gpui_base::text::TextViewState;

fn main() {
    gpui_platform::headless().run(|cx| {
        let malformed = "<p>one  <em>two</em> <code>three</code><p>four";
        let html = cx.new(|cx| TextViewState::html(malformed, cx));
        assert_eq!(
            html.read(cx)
                .rendered_text()
                .as_str()
                .trim_end_matches('\n'),
            "one two three\n\nfour"
        );

        let pre = "<pre><code>fn main() {\n    one();\n}\n</code></pre>";
        let html = cx.new(|cx| TextViewState::html(pre, cx));
        assert_eq!(
            html.read(cx)
                .rendered_text()
                .as_str()
                .trim_end_matches('\n'),
            "fn main() {\n    one();\n}"
        );

        let source = "A &copy; &NotEqualTilde; Z";
        let markdown = cx.new(|cx| TextViewState::markdown(source, cx));
        let rendered = markdown.read(cx).rendered_text();
        assert_eq!(rendered.as_str().trim_end_matches('\n'), "A © ≂\u{338} Z");
        for (entity, decoded) in [("&copy;", "©"), ("&NotEqualTilde;", "≂\u{338}")] {
            let start = source.find(entity).unwrap();
            let range = rendered.range_for_source(start..start + entity.len());
            assert_eq!(range.map(|range| &rendered.as_str()[range]), Some(decoded));
        }
        println!("GPUI HTML recovery, code whitespace, and Markdown entity offsets passed");
        std::process::exit(0);
    });
}
