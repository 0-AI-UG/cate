use cate_protocol::CallerToken;

#[test]
fn caller_tokens_have_canonical_bounded_encoding_and_redacted_diagnostics() {
    let workspace = "0123456789abcdef".repeat(2);
    let token = CallerToken::new(&workspace, [0xab; 32]).unwrap();
    assert_eq!(token.as_str().len(), 109);
    assert!(token.as_str().starts_with("cate-pty-v2:"));
    assert_eq!(token.workspace(), workspace);
    for unnamed in ["", "../../etc", &workspace.to_uppercase()] {
        assert!(CallerToken::new(unnamed, [0; 32]).is_none());
    }
    let encoded = serde_json::to_string(&token).unwrap();
    let decoded: CallerToken = serde_json::from_str(&encoded).unwrap();
    assert!(decoded.as_str() == token.as_str());
    assert_eq!(format!("{token:?}"), "CallerToken([redacted])");
    for invalid in [
        String::new(),
        "a".repeat(109),
        format!("cate-pty-v1:{}", "f".repeat(64)),
        token.as_str().replacen(&workspace, &"g".repeat(32), 1),
        token.as_str().to_uppercase(),
        format!("{}\0", token.as_str()),
        format!("{}f", token.as_str()),
        format!("cate-pty-v2:{workspace}:{}", "f".repeat(63)),
    ] {
        assert!(CallerToken::parse(invalid.clone()).is_none());
        let error = serde_json::from_str::<CallerToken>(&serde_json::to_string(&invalid).unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("invalid caller token"));
        assert!(!error.to_string().contains(&"ab".repeat(8)));
    }
}
