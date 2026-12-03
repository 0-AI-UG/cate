use itertools::{Either, Itertools, izip, join};

#[test]
fn fonts_keep_utf8_offsets_in_both_directions() {
    let text = "aé中";
    let characters = |rtl| {
        let indices = if rtl {
            Either::Right(text.char_indices().rev())
        } else {
            Either::Left(text.char_indices())
        };
        indices.collect_vec()
    };
    let forward = [(0, 'a'), (1, 'é'), (3, '中')];
    assert_eq!(characters(false), forward);
    assert_eq!(characters(true), forward.into_iter().rev().collect_vec());
}

#[test]
fn layout_zips_owned_items_and_borrowed_cross_sizes() {
    let items = vec![String::from("first"), String::from("second")];
    let margins = [2, 3];
    let cross_sizes = [10, 20, 30];
    let fragments = izip!(items, margins, cross_sizes.iter()).collect_vec();
    assert_eq!(
        fragments,
        [
            (String::from("first"), 2, &10),
            (String::from("second"), 3, &20)
        ]
    );
}

#[test]
fn net_keeps_stable_cookie_order_and_the_header_separator() {
    let mut cookies = [("short", "/"), ("first", "/notes"), ("second", "/notes")];
    let ordered = cookies
        .iter_mut()
        .sorted_by(|a, b| b.1.len().cmp(&a.1.len()))
        .map(|cookie| cookie.0)
        .collect_vec();
    assert_eq!(ordered, ["first", "second", "short"]);
    assert_eq!(join(ordered.iter(), ","), "first,second,short");
}

#[test]
fn script_keeps_iterable_branches_and_css_rule_alignment() {
    let subtrees = Either::Left::<_, [&str; 1]>(["self", "top"]);
    assert_eq!(subtrees.into_iter().collect_vec(), ["self", "top"]);
    let subtrees = Either::Right::<[&str; 2], _>(["self"]);
    assert_eq!(subtrees.into_iter().collect_vec(), ["self"]);

    let dom_rules = [None, Some("dom")];
    let css_rules = ["ignored", "style"];
    let css_rules_iter = css_rules.iter();
    let pairs = izip!(dom_rules.iter(), css_rules_iter)
        .filter_map(|(&dom_rule, &rule)| dom_rule.map(|dom_rule| (dom_rule, rule)))
        .collect_vec();
    assert_eq!(pairs, [("dom", "style")]);
}

#[test]
fn script_keeps_utf16_sorting_and_validation_results() {
    let sorted = ["\u{e000}", "\u{10000}", "a"]
        .into_iter()
        .map(|text| text.encode_utf16().collect::<Vec<_>>())
        .sorted_unstable()
        .map(|text| String::from_utf16(&text).unwrap())
        .collect_vec();
    assert_eq!(sorted, ["a", "\u{10000}", "\u{e000}"]);

    let validated = [Ok(true), Err("invalid key"), Ok(false)]
        .into_iter()
        .try_collect::<bool, Vec<bool>, _>();
    assert_eq!(validated, Err("invalid key"));
    assert_eq!(
        ["missing", "invalid"].into_iter().format(", ").to_string(),
        "missing, invalid"
    );
    assert_eq!(" a@b , c@d ".split(',').map(str::trim).join(","), "a@b,c@d");
}
