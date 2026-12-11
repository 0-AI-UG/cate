use cate_client::{
    TerminalSearchConnection as Core, TerminalSearchFailure as Failure,
    TerminalSearchIssue as Issue,
};
use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc, terminal_screen::*,
};
fn cursor() -> Cursor {
    Cursor {
        epoch: EpochId::new("e").unwrap(),
        terminal: 7,
        revision: 3,
        viewport: 0,
    }
}
fn find(core: &mut Core) {
    core.find(
        cursor(),
        "界e\u{301}".into(),
        false,
        rpc::TerminalSearchDirection::Next,
        None,
    )
    .unwrap();
}
fn next(core: &mut Core) -> Message {
    core.take_requests()
        .unwrap()
        .into_iter()
        .find_map(|e| matches!(&e.message, Message::Request { .. }).then_some(e.message))
        .unwrap()
}
fn id(message: &Message) -> u64 {
    let Message::Request { id, .. } = message else {
        panic!("request")
    };
    *id
}
fn reply(message: &Message) -> Message {
    let Message::Request { params, .. } = message else {
        panic!("request")
    };
    let request = rpc::Search::decode_params(params.clone()).unwrap();
    Message::Response {
        id: id(message),
        reply: rpc::Search::reply(&rpc::TerminalSearchReply {
            request,
            found: Some(rpc::TerminalSelection {
                start: rpc::TerminalTextPoint { line: -4, col: 1 },
                end: rpc::TerminalTextPoint { line: -3, col: 2 },
                kind: rpc::TerminalSelectionKind::Linear,
            }),
            wrapped: false,
        })
        .unwrap(),
    }
}
#[test]
fn cancelled_and_replaced_searches_remain_bounded_and_cannot_deliver_late_results() {
    let mut core = Core::default();
    let attachment = core.attach().unwrap();
    find(&mut core);
    let old = next(&mut core);
    assert!(core.cancel());
    for _ in 0..100 {
        find(&mut core);
        assert!(core.cancel());
    }
    find(&mut core);
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0].message, Message::Cancel { id: x } if x == id(&old)));
    core.receive(attachment, reply(&old)).unwrap();
    assert!(core.take_result().is_none());
    let current = &effects[1].message;
    core.receive(attachment, reply(current)).unwrap();
    assert!(core.take_result().unwrap().result.is_ok());
    assert!(core.take_result().is_none());
    find(&mut core);
    let old = next(&mut core);
    let replacement = core.attach().unwrap();
    core.receive(attachment, reply(&old)).unwrap();
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Disconnected)
    ));
    assert!(core.take_requests().unwrap().is_empty());
    find(&mut core);
    let new = next(&mut core);
    core.receive(replacement, reply(&new)).unwrap();
    core.connection_lost(replacement);
    assert!(core.take_result().is_none());
}
#[test]
fn search_failures_finish_explicit_intents_and_scope_mismatches_fail_validation() {
    let mut core = Core::default();
    let attachment = core.attach().unwrap();
    find(&mut core);
    let request = next(&mut core);
    core.request_expired(attachment, id(&request)).unwrap();
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Deadline)
    ));
    assert!(
        core.take_requests()
            .unwrap()
            .iter()
            .all(|e| matches!(e.message, Message::Cancel { .. }))
    );
    find(&mut core);
    let request = next(&mut core);
    core.receive(
        attachment,
        Message::Response {
            id: id(&request),
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "busy".into(),
            }),
        },
    )
    .unwrap();
    assert!(
        matches!(core.take_result().unwrap().result, Err(Failure::Remote(e)) if e.code == RpcErrorCode::ResourceExhausted)
    );
    assert!(core.take_requests().unwrap().is_empty());
    find(&mut core);
    let request = next(&mut core);
    let mut bad = reply(&request);
    if let Message::Response {
        reply: Reply::Ok(value),
        ..
    } = &mut bad
    {
        value["request"]["cursor"]["revision"] = 100.into();
    }
    assert_eq!(core.receive(attachment, bad), Err(Issue::MalformedReply));
    assert!(core.take_result().is_none());
}
#[test]
fn search_navigation_requires_the_current_native_revision_and_real_retained_bounds() {
    let mut core = Core::default();
    let attachment = core.attach().unwrap();
    find(&mut core);
    let request = next(&mut core);
    core.receive(attachment, reply(&request)).unwrap();
    let result = core.take_result().unwrap();
    let mut frame = Frame {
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
    assert_eq!(result.history_offset(&frame), Some(4));
    frame.cursor.viewport = 5;
    assert!(result.selection(&frame).is_some());
    frame.cursor.revision += 1;
    assert!(result.selection(&frame).is_none());
    frame.cursor.revision -= 1;
    frame.metadata.history_lines = 3;
    frame.cursor.viewport = 0;
    assert!(result.selection(&frame).is_none());
    frame.metadata.history_lines = 5;
    frame.cursor.terminal += 1;
    assert!(result.selection(&frame).is_none());
}
