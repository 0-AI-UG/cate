use cate_client::{
    TerminalTextConnection as Core, TerminalTextFailure as Failure, TerminalTextIssue as Issue,
};
use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc, terminal_screen::Cursor,
};
use sha2::{Digest, Sha256};
fn cursor() -> Cursor {
    Cursor {
        epoch: EpochId::new("epoch").unwrap(),
        terminal: 7,
        revision: 3,
        viewport: 0,
    }
}
fn selection() -> rpc::TerminalSelection {
    rpc::TerminalSelection {
        start: rpc::TerminalTextPoint { line: 0, col: 0 },
        end: rpc::TerminalTextPoint { line: 1, col: 3 },
        kind: rpc::TerminalSelectionKind::Linear,
    }
}
fn next(c: &mut Core) -> Message {
    c.take_requests()
        .unwrap()
        .into_iter()
        .find_map(|e| matches!(&e.message, Message::Request { .. }).then_some(e.message))
        .unwrap()
}
fn id(m: &Message) -> u64 {
    let Message::Request { id, .. } = m else {
        panic!("request")
    };
    *id
}
fn params(m: &Message) -> serde_json::Value {
    let Message::Request { params, .. } = m else {
        panic!("request")
    };
    params.clone()
}
fn offer(m: &Message, bytes: &[u8]) -> Message {
    let request = rpc::CopyText::decode_params(params(m)).unwrap();
    Message::Response {
        id: id(m),
        reply: rpc::CopyText::reply(&rpc::TerminalTextReply {
            request,
            content: cate_protocol::BulkHandle {
                ticket: cate_protocol::BulkTicket::from_bytes([2; 16]),
                descriptor: cate_protocol::BulkDescriptor {
                    id: 1,
                    length: bytes.len() as u64,
                    sha256: Sha256::digest(bytes).into(),
                },
            },
        })
        .unwrap(),
    }
}
#[test]
fn an_evicted_absolute_selection_never_yields_clipboard_content() {
    let mut core = Core::default();
    let attachment = core.attach().unwrap();
    let target = rpc::TerminalTextTarget::Anchored {
        epoch: cursor().epoch,
        terminal: 7,
        selection: rpc::TerminalAnchoredSelection {
            generation: 1,
            start: rpc::TerminalAbsolutePoint { line: 42, col: 0 },
            end: rpc::TerminalAbsolutePoint { line: 43, col: 3 },
            kind: rpc::TerminalSelectionKind::Linear,
        },
    };
    let read = core.read_target(target.clone()).unwrap();
    let request = next(&mut core);
    core.receive(
        attachment,
        Message::Response {
            id: id(&request),
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::Gone,
                message: "terminal selection is gone".into(),
            }),
        },
    )
    .unwrap();
    let result = core.take_result().unwrap();
    assert_eq!(result.read, read);
    assert_eq!(result.target, target);
    assert!(matches!(result.result, Err(Failure::Evicted)));
    assert!(core.take_bulk_fetch().is_none());
}

#[test]
fn verified_utf8_is_exposed_once_and_capture_release_is_ordered_before_the_next_read() {
    let mut c = Core::default();
    let a = c.attach().unwrap();
    let read = c.read(cursor(), selection()).unwrap();
    let request = next(&mut c);
    c.receive(a, offer(&request, "e\u{301}界\n".as_bytes()))
        .unwrap();
    assert!(c.take_result().is_none());
    let fetch = c.take_bulk_fetch().unwrap();
    assert!(
        c.complete_bulk_fetch(&fetch, "e\u{301}界\n".as_bytes().to_vec())
            .unwrap()
    );
    let r = c.take_result().unwrap();
    assert_eq!(r.read, read);
    assert_eq!(r.result.ok().unwrap().text, "e\u{301}界\n");
    assert!(c.take_result().is_none());
    c.read(cursor(), selection()).unwrap();
    let release = next(&mut c);
    assert!(matches!(&release,Message::Request{method,..}if method==rpc::RELEASE_TEXT));
    c.receive(
        a,
        Message::Response {
            id: id(&release),
            reply: rpc::ReleaseText::reply(&true).unwrap(),
        },
    )
    .unwrap();
    assert!(matches!(next(&mut c),Message::Request{method,..}if method==rpc::COPY_TEXT));
}
#[test]
fn cancellation_resolves_unknown_capture_and_timed_retries_keep_the_exact_request() {
    let mut c = Core::default();
    let a = c.attach().unwrap();
    c.read(cursor(), selection()).unwrap();
    let first = next(&mut c);
    c.receive(
        a,
        Message::Response {
            id: id(&first),
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "busy".into(),
            }),
        },
    )
    .unwrap();
    let retry = c.take_retry().unwrap();
    assert!(c.take_requests().unwrap().is_empty());
    assert_eq!(retry.delay, std::time::Duration::from_millis(100));
    c.cancel();
    c.retry_ready(retry);
    let again = next(&mut c);
    assert_eq!(params(&again), params(&first));
    c.receive(a, offer(&again, b"private")).unwrap();
    assert!(c.take_bulk_fetch().is_none());
    assert!(matches!(
        c.take_result().unwrap().result,
        Err(Failure::Cancelled)
    ));
    let release = next(&mut c);
    assert!(matches!(release,Message::Request{method,..}if method==rpc::RELEASE_TEXT));
}
#[test]
fn malformed_scope_invalid_utf8_and_disconnect_cannot_yield_copyable_content() {
    let mut c = Core::default();
    let a = c.attach().unwrap();
    c.read(cursor(), selection()).unwrap();
    let request = next(&mut c);
    let mut response = offer(&request, b"text");
    let Message::Response {
        reply: Reply::Ok(value),
        ..
    } = &mut response
    else {
        unreachable!()
    };
    value["request"]["cursor"]["revision"] = serde_json::json!(4);
    assert_eq!(c.receive(a, response), Err(Issue::MalformedReply));
    assert!(c.take_result().is_none());
    c.connection_lost(a);
    let a = c.attach().unwrap();
    assert!(c.take_requests().unwrap().is_empty());
    c.read(cursor(), selection()).unwrap();
    let request = next(&mut c);
    c.receive(a, offer(&request, &[255])).unwrap();
    let fetch = c.take_bulk_fetch().unwrap();
    assert_eq!(
        c.complete_bulk_fetch(&fetch, vec![255]),
        Err(Issue::CorruptContent)
    );
    assert!(c.take_result().is_none());
    c.connection_lost(a);
    assert!(!c.complete_bulk_fetch(&fetch, vec![255]).unwrap());
    let a = c.attach().unwrap();
    c.read(cursor(), selection()).unwrap();
    let request = next(&mut c);
    c.receive(a, offer(&request, b"good")).unwrap();
    let fetch = c.take_bulk_fetch().unwrap();
    assert_eq!(
        c.complete_bulk_fetch(&fetch, b"evil".to_vec()),
        Err(Issue::CorruptContent)
    );
    assert!(c.take_result().is_none());
}
#[test]
fn observed_selection_anchors_span_viewports_but_never_native_revisions() {
    use cate_client::TerminalSelectionAnchor as Anchor;
    use cate_protocol::terminal_screen::*;
    let mut f = Frame {
        cursor: cursor(),
        size: Size {
            rows: 2,
            cols: 4,
            pixel_width: 0,
            pixel_height: 0,
        },
        metadata: Metadata {
            caret: Caret {
                row: 0,
                col: 0,
                shape: Shape::Block,
                blinking: false,
            },
            modes: 0,
            palette: vec![[0; 3]; 269],
            links: vec![],
            title: String::new(),
            history_lines: 5,
            scrolled_lines: 5,
            selection_generation: 0,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells: vec![Cell::default(); 8],
    };
    f.cursor.viewport = 5;
    let start = Anchor::observe(&f, &f.cursor, 0, 1).unwrap();
    f.cursor.viewport = 0;
    let end = Anchor::observe(&f, &f.cursor, 1, 2).unwrap();
    let (_, s) = start
        .select_to(&end, rpc::TerminalSelectionKind::Linear)
        .unwrap();
    assert_eq!(s.start.line, -5);
    assert_eq!(s.end.line, 1);
    f.cursor.revision += 1;
    let changed = Anchor::observe(&f, &f.cursor, 1, 2).unwrap();
    assert!(
        start
            .select_to(&changed, rpc::TerminalSelectionKind::Linear)
            .is_err()
    );
    assert!(Anchor::observe(&f, &f.cursor, 2, 0).is_err());
}
