//! What the Editor's Find and Replace matches.

use gpui_kit::base::input::{Rope, SearchMatcher, SearchOptions};

fn found(text: &str, query: &str, whole_word: bool, regex: bool) -> Vec<String> {
    let mut matcher = SearchMatcher::new();
    matcher.update(&Rope::from(text));
    let options = SearchOptions {
        whole_word,
        regex,
        ..Default::default()
    };
    matcher.update_search(query, options);
    let ranges = matcher.matched_ranges();
    ranges
        .iter()
        .map(|range| text[range.clone()].to_owned())
        .collect()
}

#[test]
fn a_whole_word_has_a_separator_on_both_sides() {
    assert_eq!(
        found("cat cats _cat (cat) écat", "cat", true, false).len(),
        2
    );
    assert_eq!(found("cat cats", "cat", false, false).len(), 2);
    assert_eq!(found("a.b a.bc", ".b", true, false), [".b"]);
    assert_eq!(found("cat cats", "cat.?", true, true), ["cat ", "cats"]);
}

#[test]
fn a_regular_expression_stays_on_its_line() {
    let text = "let a = 1;\r\nlet bc = 2;\nend";
    assert_eq!(found(text, r"^let \w+", false, true), ["let a", "let bc"]);
    assert_eq!(found(text, r"\d;$", false, true), ["1;", "2;"]);
    assert_eq!(found(text, r"2;[^x]*", false, true), ["2;"]);
    assert_eq!(found(text, r"2;\nend", false, true), ["2;\nend"]);
    assert_eq!(found(text, "x*", false, true), [""; 0]);
    assert_eq!(found(text, "(", false, true), [""; 0]);
    assert_eq!(found("f(x)", "(x)", false, false), ["(x)"]);
}

#[test]
fn a_replacement_takes_the_captures_of_a_regular_expression() {
    let replaced = |text: &str, query: &str, regex: bool, replacement: &str| {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from(text));
        let options = SearchOptions {
            regex,
            ..Default::default()
        };
        matcher.update_search(query, options);
        matcher.replace_all(&matcher.matched_ranges(), replacement)
    };
    let swap = r"$2=$1$$ $3\t$&\q";
    assert_eq!(
        replaced("a:b\nc:d", r"(\w):(\w)", true, swap),
        "b=a$ $3\ta:b\\q\nd=c$ $3\tc:d\\q"
    );
    assert_eq!(replaced("ab", "(a)", true, "$12"), "a2b");
    assert_eq!(replaced("a.b", ".", false, r"$1\n"), r"a$1\nb");
}
