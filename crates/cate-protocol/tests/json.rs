use cate_protocol::decode_json;
use serde_json::{Value, json};

#[test]
fn rejects_duplicate_members_at_every_depth_and_after_escape_decoding() {
    for bytes in [
        br#"{"key":1,"key":1}"#.as_slice(),
        br#"{"outer":[{"inner":{"secret-name":1,"secret-name":2}}]}"#,
        br#"{"after":0,"\u0061fter":1}"#,
        r#"{"\ud83d\ude00":0,"😀":1}"#.as_bytes(),
        br#"{"":null,"":false}"#,
    ] {
        let error = decode_json::<Value>(bytes).unwrap_err();
        assert!(error.to_string().contains("duplicate JSON object member"));
        assert!(!error.to_string().contains("secret-name"));
    }
}

#[test]
fn preserves_values_separate_object_scopes_and_original_numeric_decoding() {
    let bytes = br#"{"text":"escaped\ntext","number":-0.125e20,"array":[{"same":true},{"same":false}],"a":null,"\u00e9":1,"e\u0301":2}"#;
    assert_eq!(
        decode_json::<Value>(bytes).unwrap(),
        serde_json::from_slice::<Value>(bytes).unwrap()
    );
    assert_eq!(
        decode_json::<u128>(u128::MAX.to_string().as_bytes()).unwrap(),
        u128::MAX
    );
    for value in [
        json!(null),
        json!(true),
        json!(false),
        json!(-4),
        json!(u64::MAX),
        json!("a\nb"),
        json!([]),
        json!({}),
    ] {
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_eq!(decode_json::<Value>(&bytes).unwrap(), value);
    }
}

#[test]
fn keeps_syntax_trailing_data_and_nesting_failures_explicit() {
    for bytes in [
        b"".as_slice(),
        b"{} null",
        b"[",
        b"{\"x\":}",
        b"\xff",
        br#""\ud800""#,
    ] {
        assert!(decode_json::<Value>(bytes).is_err());
    }
    let nested = |depth: usize| format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
    let valid = nested(96);
    assert_eq!(
        decode_json::<Value>(valid.as_bytes()).unwrap(),
        serde_json::from_str::<Value>(&valid).unwrap()
    );
    assert!(decode_json::<Value>(nested(256).as_bytes()).is_err());
}
