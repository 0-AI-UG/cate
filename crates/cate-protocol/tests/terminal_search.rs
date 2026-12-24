use cate_model::EpochId;
use cate_protocol::{MethodScope, RpcMethod, terminal_rpc::*, terminal_screen::Cursor};
#[test]
fn terminal_search_binds_literal_query_direction_and_exclusive_origin() {
    let mut request = TerminalSearchRequest {
        search: 1,
        cursor: Cursor {
            epoch: EpochId::new("e").unwrap(),
            terminal: 1,
            revision: 2,
            viewport: 3,
        },
        query: "界e\u{301}".into(),
        case_sensitive: false,
        direction: TerminalSearchDirection::Next,
        origin: Some(TerminalTextPoint { line: -3, col: 0 }),
    };
    assert!(request.valid());
    assert_eq!(Search::SPEC.scope, MethodScope::Workspace);
    let mut reply = TerminalSearchReply {
        request: request.clone(),
        found: Some(TerminalSelection {
            start: TerminalTextPoint { line: -2, col: 0 },
            end: TerminalTextPoint { line: -1, col: 3 },
            kind: TerminalSelectionKind::Linear,
        }),
        wrapped: false,
    };
    assert!(reply.matches(&request));
    reply.wrapped = true;
    assert!(!reply.matches(&request));
    reply.wrapped = false;
    reply.request.query = "other".into();
    assert!(!reply.matches(&request));
    for query in [
        "".into(),
        "a\nb".into(),
        "x".repeat(MAX_TERMINAL_QUERY_BYTES + 1),
    ] {
        request.query = query;
        assert!(!request.valid());
    }
    request.query = ".*".into();
    assert!(request.valid());
    request.origin.as_mut().unwrap().line = -10_001;
    assert!(!request.valid());
    let mut wire = serde_json::to_value(&request).unwrap();
    wire["text"] = serde_json::json!("not a field");
    assert!(serde_json::from_value::<TerminalSearchRequest>(wire).is_err());
}
