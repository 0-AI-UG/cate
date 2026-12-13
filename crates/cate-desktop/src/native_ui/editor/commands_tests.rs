use super::{super::language, *};

/// `‸` is a caret, `«…»` a selection with the caret at its end.
fn parse(marked: &str) -> (Rope, Vec<Caret>) {
    let mut text = String::new();
    let mut carets = Vec::new();
    let mut anchor = None;
    for character in marked.chars() {
        match character {
            '‸' => carets.push(Caret::at(text.len())),
            '«' => anchor = Some(text.len()),
            '»' => carets.push(Caret {
                anchor: anchor.take().expect("a selection begins"),
                head: text.len(),
            }),
            other => text.push(other),
        }
    }
    (Rope::from(text.as_str()), carets)
}

fn show(text: &str, carets: &[Caret]) -> String {
    let mut marks: Vec<(usize, char)> = carets
        .iter()
        .flat_map(|caret| {
            if caret.is_empty() {
                vec![(caret.head, '‸')]
            } else {
                vec![(caret.range().start, '«'), (caret.range().end, '»')]
            }
        })
        .collect();
    marks.sort_by_key(|(at, _)| *at);
    marks.dedup();
    let mut shown = text.to_owned();
    for (at, mark) in marks.into_iter().rev() {
        shown.insert(at, mark);
    }
    shown
}

fn applied(text: &Rope, change: &Change) -> String {
    let mut text = text.to_string();
    for (range, new) in change.merged_edits().into_iter().rev() {
        text.replace_range(range, &new);
    }
    show(&text, &change.carets)
}

const SPACES: Indentation = Indentation {
    size: 4,
    tabs: false,
};
const TABS: Indentation = Indentation {
    size: 4,
    tabs: true,
};

fn run_with(
    id: &str,
    indentation: Indentation,
    marked: &str,
    command: impl Fn(&Document, &[Caret]) -> Option<Change>,
) -> String {
    let (text, carets) = parse(marked);
    let document = Document {
        text: &text,
        language: language::by_id(id),
        indentation,
    };
    command(&document, &carets).map_or_else(
        || show(&text.to_string(), &carets),
        |change| applied(&text, &change),
    )
}

fn run(
    id: &str,
    marked: &str,
    command: impl Fn(&Document, &[Caret]) -> Option<Change>,
) -> String {
    run_with(id, SPACES, marked, command)
}

fn code(_: usize) -> SyntaxContext {
    SyntaxContext::Code
}

#[test]
fn toggling_a_line_comment_adds_and_removes_it() {
    let toggle = |document: &Document, carets: &[Caret]| {
        document.line_comment(carets, Comment::Toggle)
    };
    assert_eq!(run("rust", "    le‸t a;", toggle), "    // le‸t a;");
    assert_eq!(run("rust", "    // le‸t a;", toggle), "    le‸t a;");
    assert_eq!(run("python", "größe = 1‸", toggle), "# größe = 1‸");
    // The comments line up with the least indented line; blank lines stay.
    assert_eq!(
        run("rust", "«if a {\n\n        b();\n}\n»c", toggle),
        "«// if a {\n\n//         b();\n// }\n»c"
    );
    // One line without a comment adds one everywhere.
    assert_eq!(run("rust", "«// a\nb»", toggle), "«// // a\n// b»");
    assert_eq!(run("rust", "«//a\n// b»", toggle), "«a\nb»");
    assert_eq!(run("rust", "‸", toggle), "// ‸");
    assert_eq!(run_with("go", TABS, "\t\ta‸", toggle), "\t\t// a‸");
    assert_eq!(run("bat", "rem echo‸", toggle), "echo‸");
    // Several carets, right to left text and emoji.
    assert_eq!(
        run("rust", "let a = \"مرحبا\";‸\nlet b;\nlet c = \"👩‍💻\";‸", toggle),
        "// let a = \"مرحبا\";‸\nlet b;\n// let c = \"👩‍💻\";‸"
    );
}

#[test]
fn commenting_keeps_windows_line_breaks() {
    assert_eq!(
        run("rust", "«a\r\nb»\r\n", |document, carets| document
            .line_comment(carets, Comment::Toggle)),
        "«// a\r\n// b»\r\n"
    );
}

#[test]
fn a_language_without_line_comments_wraps_the_lines() {
    let toggle = |document: &Document, carets: &[Caret]| {
        document.line_comment(carets, Comment::Toggle)
    };
    assert_eq!(run("html", "  <b>‸</b>", toggle), "  <!-- <b>‸</b> -->");
    assert_eq!(run("html", "  <!-- <b>‸</b> -->", toggle), "  <b>‸</b>");
    assert_eq!(
        run("css", "«a {\n  b: c;\n}»", toggle),
        "«/* a {\n  b: c;\n}» */"
    );
    assert_eq!(
        run("css", "«/* a {\n  b: c;\n} */»", toggle),
        "«a {\n  b: c;\n}»"
    );
    assert_eq!(run("plaintext", "a‸", toggle), "a‸");
}

#[test]
fn comments_can_be_added_and_removed_without_toggling() {
    let add = |document: &Document, carets: &[Caret]| document.line_comment(carets, Comment::Add);
    let remove =
        |document: &Document, carets: &[Caret]| document.line_comment(carets, Comment::Remove);
    assert_eq!(run("rust", "// a‸", add), "// // a‸");
    assert_eq!(run("rust", "«// a\nb»", remove), "«a\nb»");
    assert_eq!(run("rust", "a‸", remove), "a‸");
}

#[test]
fn a_block_comment_goes_around_the_selection() {
    let toggle = |document: &Document, carets: &[Caret]| document.block_comment(carets);
    assert_eq!(run("rust", "a «b» c", toggle), "a /* «b» */ c");
    assert_eq!(run("rust", "a /* «b» */ c", toggle), "a «b» c");
    assert_eq!(run("rust", "a «/* b */» c", toggle), "a «b» c");
    assert_eq!(run("rust", "a ‸", toggle), "a /* ‸ */");
    assert_eq!(run("rust", "a /* ‸ */", toggle), "a ‸");
    assert_eq!(run("python", "a «b»", toggle), "a «b»");
}

#[test]
fn lines_are_indented_to_the_next_stop() {
    let indent = |document: &Document, carets: &[Caret]| document.shift(carets, false);
    let outdent = |document: &Document, carets: &[Caret]| document.shift(carets, true);
    assert_eq!(run("rust", "«a\n\n  b»\nc", indent), "«    a\n\n    b»\nc");
    assert_eq!(run("rust", "«      a\n  b\nc»", outdent), "«    a\nb\nc»");
    assert_eq!(run("rust", "  a‸b", indent), "    a‸b");
    assert_eq!(run("rust", "a‸b", outdent), "a‸b");
    assert_eq!(
        run_with("go", TABS, "«\ta\n\t\tb»", indent),
        "«\t\ta\n\t\t\tb»"
    );
    assert_eq!(
        run_with("go", TABS, "«\ta\n\t\tb»", outdent),
        "«a\n\tb»"
    );
    // A selection that ends before a line leaves that line alone.
    assert_eq!(run("rust", "«a\n»b", indent), "«    a\n»b");
}

#[test]
fn tab_indents_lines_and_fills_to_a_stop_elsewhere() {
    let tab = |document: &Document, carets: &[Caret]| document.tab(carets);
    assert_eq!(run("rust", "ab‸c", tab), "ab  ‸c");
    assert_eq!(run("rust", "a«b»c", tab), "a   ‸c");
    assert_eq!(run("rust", "«abc»", tab), "«    abc»");
    assert_eq!(run("rust", "«a\nb»", tab), "«    a\n    b»");
    assert_eq!(run_with("go", TABS, "ab‸c", tab), "ab\t‸c");
    assert_eq!(run("rust", "a‸\nbcd‸", tab), "a   ‸\nbcd ‸");
    // On a blank line it goes to the indentation of the block.
    assert_eq!(run("rust", "    if a {\n‸\n", tab), "    if a {\n        ‸\n");
    assert_eq!(
        run("rust", "    if a {\n        ‸\n", tab),
        "    if a {\n            ‸\n"
    );
}

#[test]
fn enter_keeps_and_deepens_the_indentation() {
    let enter = |document: &Document, carets: &[Caret]| document.enter(carets, &[]);
    assert_eq!(run("rust", "    a;‸", enter), "    a;\n    ‸");
    assert_eq!(run("rust", "    if a {‸", enter), "    if a {\n        ‸");
    assert_eq!(run("rust", "  {‸}", enter), "  {\n    ‸\n  }");
    assert_eq!(run_with("go", TABS, "\t{‸}", enter), "\t{\n\t\t‸\n\t}");
    assert_eq!(run("python", "if größe:‸", enter), "if größe:\n    ‸");
    assert_eq!(run("html", "<p>‸</p>", enter), "<p>\n    ‸\n</p>");
    assert_eq!(run("plaintext", "  مرحبا‸", enter), "  مرحبا\n  ‸");
    assert_eq!(run("rust", "a {‸\r\n}", enter), "a {\r\n    ‸\r\n}");
    assert_eq!(run("rust", "  a‸\n    b‸", enter), "  a\n  ‸\n    b\n    ‸");
}

#[test]
fn enter_continues_a_documentation_comment() {
    let enter = |document: &Document, carets: &[Caret]| document.enter(carets, &[]);
    assert_eq!(run("typescript", "  /**‸*/", enter), "  /**\n   * ‸\n   */");
    assert_eq!(run("typescript", "   * a‸", enter), "   * a\n   * ‸");
    assert_eq!(run("typescript", "/** a */‸", enter), "/** a */\n‸");
    assert_eq!(run("rust", "/**‸", enter), "/**\n‸");
}

#[test]
fn a_second_enter_leaves_no_whitespace_behind() {
    assert_eq!(
        run("rust", "  a\n  ‸", |document, carets| document
            .enter(carets, &[6])),
        "  a\n\n  ‸"
    );
    assert_eq!(
        run("rust", "  a\n  ‸", |document, carets| document
            .enter(carets, &[])),
        "  a\n  \n  ‸"
    );
}

#[test]
fn lines_can_be_inserted_around_the_caret() {
    let below =
        |document: &Document, carets: &[Caret]| document.insert_line(carets, Direction::Down);
    let above = |document: &Document, carets: &[Caret]| document.insert_line(carets, Direction::Up);
    assert_eq!(run("rust", "  a‸b {\n}", below), "  ab {\n      ‸\n}".replace("      ‸", "    ‸"));
    assert_eq!(run("rust", "a\n  b‸", above), "a\n‸\n  b");
    assert_eq!(run("rust", "a‸b", above), "‸\nab");
}

#[test]
fn lines_move_with_their_selection() {
    let up = |document: &Document, carets: &[Caret]| document.move_lines(carets, Direction::Up);
    let down = |document: &Document, carets: &[Caret]| document.move_lines(carets, Direction::Down);
    assert_eq!(run("rust", "a\nb‸\nc", up), "b‸\na\nc");
    assert_eq!(run("rust", "a\nb‸\nc", down), "a\nc\nb‸");
    assert_eq!(run("rust", "«a\nb\n»c\nd", down), "c\n«a\nb\n»d");
    assert_eq!(run("rust", "a\n«b\nc»", up), "«b\nc»\na");
    assert_eq!(run("rust", "a‸\nb", up), "a‸\nb");
    assert_eq!(run("rust", "a\nb‸", down), "a\nb‸");
    assert_eq!(run("rust", "‸\nb", down), "b\n‸");
    assert_eq!(run("rust", "a\r\nb‸", up), "b‸\r\na");
    assert_eq!(run("rust", "a‸\nb\nc‸\nd", down), "b\na‸\nd\nc‸");
    assert_eq!(run("rust", "a\n🙂‸\n", up), "🙂‸\na\n");
}

#[test]
fn lines_are_copied_in_the_chosen_direction() {
    let up = |document: &Document, carets: &[Caret]| document.copy_lines(carets, Direction::Up);
    let down = |document: &Document, carets: &[Caret]| document.copy_lines(carets, Direction::Down);
    assert_eq!(run("rust", "a‸\nb", down), "a\na‸\nb");
    assert_eq!(run("rust", "a‸\nb", up), "a‸\na\nb");
    assert_eq!(run("rust", "«a\nb\n»c", down), "a\nb\n«a\nb\n»c");
    assert_eq!(run("rust", "ab‸", down), "ab\nab‸");
}

#[test]
fn lines_are_deleted_and_joined() {
    let delete = |document: &Document, carets: &[Caret]| document.delete_lines(carets);
    assert_eq!(run("rust", "a\nbc‸\ndef", delete), "a\nde‸f");
    assert_eq!(run("rust", "a\nb‸", delete), "a‸");
    assert_eq!(run("rust", "abc‸", delete), "‸");
    assert_eq!(run("rust", "a‸\nb‸\nc", delete), "c‸");
    let join = |document: &Document, carets: &[Caret]| document.join_lines(carets);
    assert_eq!(run("rust", "a‸\n    b\nc", join), "a‸ b\nc");
    assert_eq!(run("rust", "«a\nb\nc»", join), "«a b c»");
    assert_eq!(run("rust", "a‸\n\nb", join), "a‸\nb");
    assert_eq!(run("rust", "a‸", join), "a‸");
}

#[test]
fn trailing_whitespace_is_trimmed_everywhere() {
    assert_eq!(
        run("rust", "a  \r\n\t\r\nb‸ ", |document, carets| document
            .trim_trailing_whitespace(carets)),
        "a\r\n\r\nb‸"
    );
}

#[test]
fn transposing_keeps_whole_characters() {
    let transpose = |document: &Document, carets: &[Caret]| document.transpose(carets);
    assert_eq!(run("rust", "a‸bc", transpose), "ba‸c");
    assert_eq!(run("rust", "abc‸", transpose), "acb‸");
    assert_eq!(run("rust", "a‸👩‍💻b", transpose), "👩‍💻a‸b");
    assert_eq!(run("rust", "e\u{301}‸x", transpose), "xe\u{301}‸");
    assert_eq!(run("rust", "‸ab", transpose), "‸ab");
}

#[test]
fn typing_over_a_selection_surrounds_it() {
    let typed = |text: &'static str| {
        move |document: &Document, carets: &[Caret]| document.typed(carets, text, code)
    };
    assert_eq!(run("rust", "a «größe» b", typed("(")), "a («größe») b");
    assert_eq!(run("rust", "«a» «b»", typed("\"")), "\"«a»\" \"«b»\"");
    assert_eq!(run("rust", "«a»", typed("x")), "«a»");
    assert_eq!(run("rust", "« »", typed("(")), "« »");
    assert_eq!(run("rust", "«a»", typed("<")), "«a»");
    assert_eq!(run("typescript", "«a»", typed("`")), "`«a»`");
}

#[test]
fn several_carets_close_brackets_together() {
    let typed = |text: &'static str| {
        move |document: &Document, carets: &[Caret]| document.typed(carets, text, code)
    };
    assert_eq!(run("rust", "a‸\nb‸", typed("(")), "a(‸)\nb(‸)");
    assert_eq!(run("rust", "a(‸)\nb(‸)", typed(")")), "a()‸\nb()‸");
    // One caret is the component's own work.
    assert_eq!(run("rust", "a‸", typed("(")), "a‸");
    assert_eq!(run("rust", "a‸b\nc‸", typed("(")), "a‸b\nc‸");
    let back = |document: &Document, carets: &[Caret]| document.backspace(carets);
    assert_eq!(run("rust", "a(‸)\nb(‸)", back), "a‸\nb‸");
}

#[test]
fn a_closing_bracket_goes_under_its_opening_line() {
    let close = |document: &Document, carets: &[Caret]| document.typed(carets, "}", code);
    assert_eq!(
        run("rust", "  if a {\n      b;\n      ‸", close),
        "  if a {\n      b;\n  }‸"
    );
    assert_eq!(run("rust", "  {\n  ‸", close), "  {\n  ‸");
    // A bracket in a string is text.
    assert_eq!(
        run("rust", "  {\n    ‸", |document, carets| document.typed(
            carets,
            "}",
            |_| SyntaxContext::String
        )),
        "  {\n    ‸"
    );
}

#[test]
fn backspace_goes_back_to_the_last_stop() {
    let back = |document: &Document, carets: &[Caret]| document.backspace(carets);
    assert_eq!(run("rust", "        ‸a", back), "    ‸a");
    assert_eq!(run("rust", "      ‸a", back), "    ‸a");
    assert_eq!(run("rust", "a    ‸", back), "a    ‸");
    assert_eq!(run_with("go", TABS, "\t\t‸a", back), "\t\t‸a");
}

#[test]
fn copy_and_paste_work_on_lines_without_a_selection() {
    let (text, carets) = parse("a\nb‸c\nd");
    let document = Document {
        text: &text,
        language: language::by_id("rust"),
        indentation: SPACES,
    };
    assert_eq!(document.lines_text(&carets), "bc\n");
    assert_eq!(
        run("rust", "a\nb‸c\nd", |document, carets| document
            .paste(carets, "x\n", true)),
        "a\nx\nb‸c\nd"
    );
    assert_eq!(
        run("rust", "a‸\nb‸", |document, carets| document
            .paste(carets, "x\ny", false)),
        "ax‸\nby‸"
    );
    // Pasted text takes the file's line breaks.
    assert_eq!(
        run("rust", "a\r\n‸", |document, carets| document
            .paste(carets, "x\ny\r\nz", false)),
        "a\r\nx\r\ny\r\nz‸"
    );
}

#[test]
fn occurrences_are_added_one_by_one() {
    let (text, carets) = parse("foo‸ food foo\nfoo");
    let document = Document {
        text: &text,
        language: language::by_id("rust"),
        indentation: SPACES,
    };
    let (carets, last) = document
        .next_occurrence(&carets, None, true, false)
        .expect("the word");
    assert_eq!(show(&text.to_string(), &carets), "«foo» food foo\nfoo");
    let (carets, last) = document
        .next_occurrence(&carets, Some(last), true, false)
        .expect("the next word");
    assert_eq!(show(&text.to_string(), &carets), "«foo» food «foo»\nfoo");
    // Moving on gives up the last one.
    let (moved, _) = document
        .next_occurrence(&carets, Some(last.clone()), true, true)
        .expect("another");
    assert_eq!(show(&text.to_string(), &moved), "«foo» food foo\n«foo»");
    let (carets, last) = document
        .next_occurrence(&carets, Some(last), true, false)
        .expect("the last word");
    assert_eq!(carets.len(), 3);
    assert_eq!(
        document.next_occurrence(&carets, Some(last), true, false),
        None
    );
}

#[test]
fn all_occurrences_of_a_selection_are_selected() {
    let (text, carets) = parse("é «é» xéx");
    let document = Document {
        text: &text,
        language: language::by_id("rust"),
        indentation: SPACES,
    };
    let all = document.all_occurrences(carets[0]).expect("matches");
    assert_eq!(show(&text.to_string(), &all), "«é» «é» x«é»x");
    let word = document
        .all_occurrences(Caret::at(0))
        .expect("whole words only");
    assert_eq!(show(&text.to_string(), &word), "«é» «é» xéx");
}

#[test]
fn line_selections_and_carets_at_line_ends() {
    let (text, carets) = parse("a\nb‸\nc");
    let document = Document {
        text: &text,
        language: language::by_id("rust"),
        indentation: SPACES,
    };
    let line = document.select_lines(&carets);
    assert_eq!(show(&text.to_string(), &line), "a\n«b\n»c");
    let more = document.select_lines(&line);
    assert_eq!(show(&text.to_string(), &more), "a\n«b\nc»");
    let ends = document.carets_at_line_ends(&[Caret::over(0..text.len())]);
    assert_eq!(show(&text.to_string(), &ends), "a‸\nb‸\nc‸");
}

#[test]
fn brackets_find_their_partner() {
    let (text, carets) = parse("f(‸[a], \")\", b)");
    let document = Document {
        text: &text,
        language: language::by_id("rust"),
        indentation: SPACES,
    };
    let string = |offset: usize| {
        if (7..10).contains(&offset) {
            SyntaxContext::String
        } else {
            SyntaxContext::Code
        }
    };
    assert_eq!(
        document.bracket_pair(carets[0].head, string),
        Some((2..3, 4..5))
    );
    assert_eq!(document.bracket_pair(1, string), Some((1..2, 13..14)));
    assert_eq!(document.bracket_pair(14, string), Some((1..2, 13..14)));
    assert_eq!(document.bracket_pair(9, string), None);
    assert_eq!(
        document.other_bracket(Caret::at(1), string),
        Some(Caret::at(13))
    );
    assert_eq!(
        document.other_bracket(Caret::at(0), string),
        Some(Caret::at(1))
    );
}

#[test]
fn the_selection_grows_from_word_to_text() {
    let (text, carets) = parse("f(a, g‸o(b))\n");
    let document = Document {
        text: &text,
        language: language::by_id("rust"),
        indentation: SPACES,
    };
    let mut selected = carets[0];
    let mut seen = Vec::new();
    while let Some(next) = document.grow_selection(selected, code) {
        seen.push(text.slice(next.range()).to_string());
        selected = next;
    }
    assert_eq!(seen, ["go", "a, go(b)", "(a, go(b))", "f(a, go(b))", "f(a, go(b))\n"]);
}

#[test]
fn edits_that_touch_become_one() {
    let change = Change {
        edits: vec![(1..1, "x".into()), (1..3, String::new()), (4..4, "y".into())],
        carets: vec![Caret::at(0)],
    };
    assert_eq!(
        change.merged_edits(),
        [(1..3, "x".to_owned()), (4..4, "y".to_owned())]
    );
}
