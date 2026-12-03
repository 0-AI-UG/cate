use cate_protocol::{
    DocumentCommandError, DocumentFeedFailure, DocumentFeedItem, DocumentPollReply,
    DocumentRpcResult,
};
use serde_json::json;

#[test]
fn document_rejections_and_feed_resync_have_explicit_typed_wire_shapes() {
    let rejection =
        DocumentRpcResult::<u64>::Rejected(DocumentCommandError::StaleBase { current: 42 });
    let wire = json!({"status":"rejected","value":{"code":"staleBase","detail":{"current":42}}});
    assert_eq!(serde_json::to_value(&rejection).unwrap(), wire);
    assert_eq!(
        serde_json::from_value::<DocumentRpcResult<u64>>(wire).unwrap(),
        rejection
    );
    let reply = DocumentPollReply {
        subscription: 3,
        cursor: 7,
        item: DocumentFeedItem::ResyncRequired(DocumentFeedFailure::Lagged { missed: 11 }),
    };
    let wire = json!({"subscription":3,"cursor":7,"item":{"kind":"resyncRequired","value":{"reason":"lagged","missed":11}}});
    assert_eq!(serde_json::to_value(&reply).unwrap(), wire);
    assert_eq!(
        serde_json::from_value::<DocumentPollReply>(wire).unwrap(),
        reply
    );
}

#[test]
fn upload_reservations_are_strict_and_declared_as_workspace_operations() {
    use cate_protocol::{DocumentUploadRequest, MethodScope, document_rpc as rpc};
    let request = DocumentUploadRequest {
        upload: 3,
        length: 1025,
        sha256: [7; 32],
    };
    let wire = serde_json::to_value(&request).unwrap();
    assert_eq!(
        serde_json::from_value::<DocumentUploadRequest>(wire.clone()).unwrap(),
        request
    );
    let mut extra = wire.clone();
    extra["unexpected"] = json!(true);
    assert!(serde_json::from_value::<DocumentUploadRequest>(extra).is_err());
    let duplicated = serde_json::to_string(&request)
        .unwrap()
        .replace("\"upload\":3", "\"upload\":3,\"upload\":4");
    assert!(serde_json::from_str::<DocumentUploadRequest>(&duplicated).is_err());
    for name in [rpc::PREPARE_UPLOAD, rpc::APPLY_UPLOAD] {
        let method = rpc::METHODS
            .iter()
            .find(|method| method.name == name)
            .unwrap();
        assert_eq!(method.scope, MethodScope::Workspace);
    }
}

#[test]
fn resume_has_strict_workspace_request_and_explicit_initial_state_variants() {
    use cate_protocol::{
        DocumentResumeRequest, DocumentResumeState, DocumentResumed, MethodScope,
        document_rpc as rpc,
    };
    let request: DocumentResumeRequest =
        serde_json::from_value(json!({"subscription":1,"epoch":"epoch","after":42})).unwrap();
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        json!({"subscription":1,"epoch":"epoch","after":42})
    );
    for invalid in [
        r#"{"subscription":1,"epoch":"epoch","after":42,"after":43}"#,
        r#"{"subscription":1,"epoch":"epoch","after":42,"unknown":true}"#,
    ] {
        assert!(serde_json::from_str::<DocumentResumeRequest>(invalid).is_err());
    }
    let wire = json!({"subscription":1,"state":{"kind":"changes","value":{"epoch":"epoch","after":42,"sequence":42,"durableThrough":40,"changes":[],"warnings":[],"persistenceProblem":null}}});
    let reply: DocumentResumed = serde_json::from_value(wire.clone()).unwrap();
    assert!(matches!(reply.state, DocumentResumeState::Changes(_)));
    assert_eq!(serde_json::to_value(reply).unwrap(), wire);
    let method = rpc::METHODS
        .iter()
        .find(|method| method.name == rpc::RESUME)
        .unwrap();
    assert_eq!(method.scope, MethodScope::Workspace);
    assert_eq!(method.timeout_ms, 5000);
}
