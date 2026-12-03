use cate_model::EpochId;
use cate_protocol::{MethodScope, RpcMethod, terminal_rpc::*, terminal_screen::Cursor};
#[test]
fn terminal_copy_contracts_bound_observed_cells_and_exact_descriptor_scope() {
    let mut request = TerminalTextRequest {
        read: 1,
        cursor: Cursor {
            epoch: EpochId::new("e").unwrap(),
            terminal: 1,
            revision: 2,
            viewport: 4,
        },
        selection: TerminalSelection {
            start: TerminalTextPoint { line: -4, col: 0 },
            end: TerminalTextPoint { line: 2, col: 5 },
            kind: TerminalSelectionKind::Linear,
        },
    };
    assert!(request.valid());
    assert_eq!(CopyText::SPEC.scope, MethodScope::Workspace);
    assert_eq!(ReleaseText::SPEC.scope, MethodScope::Workspace);
    let mut wire = serde_json::to_value(&request).unwrap();
    wire["text"] = serde_json::json!("untrusted");
    assert!(serde_json::from_value::<TerminalTextRequest>(wire).is_err());
    request.selection.start.line = -4097;
    assert!(!request.valid());
    request.selection.start.line = -4;
    request.selection.end.col = 512;
    assert!(!request.valid());
    request.selection.end.col = 5;
    let mut reply = TerminalTextReply {
        request: request.clone(),
        content: cate_protocol::BulkHandle {
            ticket: cate_protocol::BulkTicket::from_bytes([1; 16]),
            descriptor: cate_protocol::BulkDescriptor {
                id: 1,
                length: 0,
                sha256: [0; 32],
            },
        },
    };
    assert!(reply.matches(&request));
    reply.request.cursor.revision += 1;
    assert!(!reply.matches(&request));
    reply.request = request.clone();
    reply.content.descriptor.length = u64::from(MAX_TERMINAL_TEXT_BYTES) + 1;
    assert!(!reply.matches(&request));
}
