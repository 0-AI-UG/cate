use cate_model::{
    TextActorId, TextBufferId, TextEdit, TextError as E, TextLimits, TextReplace,
    TextReplaceTarget, TextSearch, TextSearchOptions, TextVersion,
};

#[test]
fn whole_word_search_matches_literal_utf8_ranges_at_unicode_boundaries() {
    let text = "x猫 猫 猫咪 _猫 猫\u{301} •猫•";
    let whole_word = TextSearchOptions {
        whole_word: true,
        ..TextSearchOptions::default()
    };
    let words = TextSearch::new("猫", whole_word).unwrap();
    let literal: Vec<_> = TextSearch::new("猫", TextSearchOptions::default())
        .unwrap()
        .matches(text)
        .collect();
    assert_eq!(literal.len(), 6);
    assert_eq!(
        words.matches(text).collect::<Vec<_>>(),
        [literal[1].clone(), literal[5].clone()]
    );
    let punctuated = TextSearch::new("a.a", whole_word).unwrap();
    let mut matches = punctuated.matches("xa.a.a aaa");
    assert_eq!(matches.next(), Some(3..6));
    assert!(matches.next().is_none());
    let literal_pattern = TextSearch::new("a.b", whole_word).unwrap();
    assert_eq!(
        literal_pattern
            .matches(" a.b axb [a.b] ")
            .collect::<Vec<_>>(),
        [1..4, 10..13]
    );
    assert!(
        TextSearch::new("", whole_word)
            .unwrap()
            .matches(text)
            .next()
            .is_none()
    );
}

#[test]
fn case_insensitive_literals_keep_original_byte_ranges_and_compose_with_word_boundaries() {
    let text = "K k K Kelvin";
    let options = TextSearchOptions {
        ignore_case: true,
        ..TextSearchOptions::default()
    };
    let literal = TextSearch::new("k", options).unwrap();
    assert_eq!(
        literal.matches(text).collect::<Vec<_>>(),
        [0..3, 4..5, 6..7, 8..11]
    );
    let words = TextSearch::new(
        "k",
        TextSearchOptions {
            whole_word: true,
            ..options
        },
    )
    .unwrap();
    assert_eq!(words.matches(text).collect::<Vec<_>>(), [0..3, 4..5, 6..7]);
    let metacharacters = TextSearch::new("a.b", options).unwrap();
    let mut matches = metacharacters.matches("A.B AXB");
    assert_eq!(matches.next(), Some(0..3));
    assert!(matches.next().is_none());
}

#[test]
fn default_replacement_keeps_the_existing_wire_shape() {
    let mut replace = TextReplace {
        expected: TextVersion {
            heads: vec![[1; 32]],
        },
        query: "word".into(),
        replacement: "text".into(),
        target: TextReplaceTarget::All,
        whole_word: false,
        ignore_case: false,
        regex: false,
    };
    let literal = serde_json::to_value(&replace).unwrap();
    assert!(literal.get("whole_word").is_none());
    assert!(literal.get("ignore_case").is_none());
    let legacy = serde_json::from_value::<TextReplace>(literal).unwrap();
    assert!(!legacy.whole_word && !legacy.ignore_case);
    replace.whole_word = true;
    replace.ignore_case = true;
    let words = serde_json::to_value(&replace).unwrap();
    let words = serde_json::from_value::<TextReplace>(words).unwrap();
    assert!(words.whole_word && words.ignore_case);
}
#[test]
fn text_contracts_reject_invalid_identities_causal_heads_and_split_utf8_splices() {
    assert_eq!(TextActorId::new([0; 16]), Err(E::InvalidIdentity));
    assert!(
        serde_json::from_str::<TextBufferId>(&serde_json::to_string(&[0u8; 16]).unwrap()).is_err()
    );
    let version = TextVersion {
        heads: vec![[1; 32]],
    };
    assert!(version.valid());
    assert!(
        !TextVersion {
            heads: vec![[1; 32], [1; 32]]
        }
        .valid()
    );
    let limits = TextLimits {
        max_visible_bytes: 64,
        max_edit_bytes: 16,
        max_operations: 128,
        max_changes: 32,
        max_actors: 8,
        max_history_bytes: 4096,
        max_checkpoint_bytes: 4096,
    };
    let mut edit = TextEdit {
        expected: version.clone(),
        start: 1,
        delete_bytes: 3,
        insert: "🙂".into(),
    };
    assert_eq!(edit.range("A界B", &version, limits), Ok(1..4));
    edit.start = 2;
    assert_eq!(edit.range("A界B", &version, limits), Err(E::InvalidEdit));
    edit.start = 1;
    edit.expected.heads = vec![[2; 32]];
    assert_eq!(edit.range("A界B", &version, limits), Err(E::Stale));
}

#[test]
fn regex_search_matches_patterns_with_case_and_word_options_and_skips_empty_matches() {
    let regex = TextSearchOptions {
        regex: true,
        ..TextSearchOptions::default()
    };
    let text = "cat Cat concat c.t";
    let pattern = TextSearch::new("c.t", regex).unwrap();
    assert_eq!(
        pattern.matches(text).collect::<Vec<_>>(),
        [0..3, 11..14, 15..18]
    );
    let words = TextSearch::new(
        "c.t|x",
        TextSearchOptions {
            whole_word: true,
            ignore_case: true,
            regex: true,
        },
    )
    .unwrap();
    assert_eq!(
        words.matches(text).collect::<Vec<_>>(),
        [0..3, 4..7, 15..18]
    );
    assert!(
        TextSearch::new("a*", regex)
            .unwrap()
            .matches("bbb")
            .next()
            .is_none()
    );
    assert!(TextSearch::new("(", regex).is_err());
    let expanded: Vec<_> = TextSearch::new(r"(?<word>\w)(\d)", regex)
        .unwrap()
        .replacements("a1 b2", "$2${word}", true)
        .map(|(range, replacement)| (range, replacement.into_owned()))
        .collect();
    assert_eq!(expanded, [(0..2, "1a".to_owned()), (3..5, "2b".to_owned())]);
}
