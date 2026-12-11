use cate_client::{
    TerminalConnection, TerminalConnectionIssue as Issue, TerminalFailure, TerminalRetryKind,
};
use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc,
    terminal_screen::{Cursor, Size},
};
fn epoch() -> EpochId {
    EpochId::new("epoch").unwrap()
}
fn size() -> Size {
    Size {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    }
}
fn catalog() -> rpc::TerminalCatalog {
    rpc::TerminalCatalog {
        epoch: epoch(),
        terminals: vec![rpc::TerminalInfo {
            cursor: Cursor {
                viewport: 0,
                epoch: epoch(),
                terminal: 7,
                revision: 4,
            },
            size: size(),
            blocked: false,
            exit: None,
            foreground: None,
            clipboard: None,
            ports: Vec::new(),
        }],
    }
}
fn id(message: &Message) -> u64 {
    let Message::Request { id, .. } = message else {
        panic!("request")
    };
    *id
}
fn params(message: &Message) -> serde_json::Value {
    let Message::Request { params, .. } = message else {
        panic!("request")
    };
    params.clone()
}
fn next(core: &mut TerminalConnection, method: &str) -> Message {
    core.take_requests()
        .unwrap()
        .into_iter()
        .find_map(|e| {
            matches!(&e.message,Message::Request{method:m,..}if m==method).then_some(e.message)
        })
        .expect("missing request")
}
fn boot() -> (TerminalConnection, cate_client::TerminalAttachment) {
    let mut c = TerminalConnection::default();
    let a = c.attach().unwrap();
    c.refresh(epoch()).unwrap();
    let request = next(&mut c, rpc::LIST);
    c.receive(
        a,
        Message::Response {
            id: id(&request),
            reply: rpc::List::reply(&catalog()).unwrap(),
        },
    )
    .unwrap();
    (c, a)
}
fn command(message: &Message) -> rpc::TerminalCommand {
    rpc::Control::decode_params(params(message)).unwrap()
}
fn ack(message: &Message, outcome: rpc::TerminalOutcome) -> Message {
    let c = command(message);
    Message::Response {
        id: id(message),
        reply: rpc::Control::reply(&rpc::TerminalAck {
            epoch: c.epoch,
            terminal: c.terminal,
            sequence: c.sequence,
            outcome,
        })
        .unwrap(),
    }
}
fn busy(message: &Message) -> Message {
    Message::Response {
        id: id(message),
        reply: Reply::Error(RpcError {
            code: RpcErrorCode::ResourceExhausted,
            message: "busy".into(),
        }),
    }
}
#[test]
fn confirmed_prefixes_advance_sequences_and_typed_rejections_leave_the_lane_usable() {
    let (mut c, a) = boot();
    let input = c.input(7, b"abcde".to_vec()).unwrap();
    let resize = c.resize(7, size()).unwrap();
    let first = next(&mut c, rpc::CONTROL);
    assert_eq!(command(&first).sequence, 1);
    c.receive(a, ack(&first, rpc::TerminalOutcome::Input { accepted: 2 }))
        .unwrap();
    assert!(c.take_result().is_none());
    let second = next(&mut c, rpc::CONTROL);
    assert_eq!(command(&second).sequence, 2);
    assert_eq!(
        command(&second).action,
        rpc::TerminalAction::Input {
            bytes: b"cde".to_vec()
        }
    );
    c.receive(a, ack(&second, rpc::TerminalOutcome::Input { accepted: 3 }))
        .unwrap();
    let r = c.take_result().unwrap();
    assert_eq!(r.intent, input);
    assert_eq!(r.accepted, 5);
    assert_eq!(r.result, Ok(()));
    assert!(!r.uncertain);
    let third = next(&mut c, rpc::CONTROL);
    assert_eq!(command(&third).sequence, 3);
    c.receive(
        a,
        ack(
            &third,
            rpc::TerminalOutcome::Rejected {
                reason: rpc::TerminalRejection::InvalidSize,
            },
        ),
    )
    .unwrap();
    let r = c.take_result().unwrap();
    assert_eq!(r.intent, resize);
    assert_eq!(
        r.result,
        Err(TerminalFailure::Rejected(
            rpc::TerminalRejection::InvalidSize
        ))
    );
    c.input(7, vec![1]).unwrap();
    assert_eq!(command(&next(&mut c, rpc::CONTROL)).sequence, 4);
}
#[test]
fn canceled_unknown_input_resolves_its_exact_receipt_then_drops_the_suffix() {
    let (mut c, a) = boot();
    let intent = c.input(7, b"abcd".to_vec()).unwrap();
    let queued = c.resize(7, size()).unwrap();
    let first = next(&mut c, rpc::CONTROL);
    c.receive(a, ack(&first, rpc::TerminalOutcome::Input { accepted: 1 }))
        .unwrap();
    let second = next(&mut c, rpc::CONTROL);
    c.request_expired(a, id(&second)).unwrap();
    let retry = c.take_retries().pop().unwrap();
    assert!(c.cancel(intent));
    assert!(c.cancel(queued));
    assert_eq!(c.take_result().unwrap().accepted, 0);
    let effects = c.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    assert!(matches!(effects[0].message, Message::Cancel { .. }));
    c.receive(a, ack(&second, rpc::TerminalOutcome::Input { accepted: 3 }))
        .unwrap();
    assert!(c.take_result().is_none());
    c.retry_ready(retry);
    let retried = next(&mut c, rpc::CONTROL);
    assert_eq!(params(&retried), params(&second));
    assert_ne!(id(&retried), id(&second));
    c.receive(
        a,
        ack(&retried, rpc::TerminalOutcome::Input { accepted: 1 }),
    )
    .unwrap();
    let r = c.take_result().unwrap();
    assert_eq!(r.intent, intent);
    assert_eq!(r.accepted, 2);
    assert!(!r.uncertain);
    assert_eq!(r.result, Err(TerminalFailure::Canceled));
    assert!(c.take_requests().unwrap().is_empty());
    c.input(7, vec![9]).unwrap();
    assert_eq!(command(&next(&mut c, rpc::CONTROL)).sequence, 3);
}
#[test]
fn reconnect_reports_confirmed_prefix_and_unknown_tail_without_replaying_intent() {
    let (mut c, a) = boot();
    let intent = c.input(7, b"abc".to_vec()).unwrap();
    c.resize(7, size()).unwrap();
    let first = next(&mut c, rpc::CONTROL);
    c.receive(a, ack(&first, rpc::TerminalOutcome::Input { accepted: 1 }))
        .unwrap();
    let second = next(&mut c, rpc::CONTROL);
    c.request_expired(a, id(&second)).unwrap();
    let stale = c.take_retries().pop().unwrap();
    c.connection_lost(a);
    let r = c.take_result().unwrap();
    assert_eq!(r.intent, intent);
    assert_eq!(r.accepted, 1);
    assert!(r.uncertain);
    assert_eq!(r.result, Err(TerminalFailure::Disconnected));
    let queued = c.take_result().unwrap();
    assert_eq!(queued.accepted, 0);
    assert!(!queued.uncertain);
    let b = c.attach().unwrap();
    assert_ne!(a, b);
    assert!(c.catalog().is_none());
    assert!(c.take_requests().unwrap().is_empty());
    c.retry_ready(stale);
    c.receive(a, ack(&second, rpc::TerminalOutcome::Input { accepted: 2 }))
        .unwrap();
    assert!(c.take_result().is_none());
    c.refresh(epoch()).unwrap();
    let list = next(&mut c, rpc::LIST);
    c.receive(
        b,
        Message::Response {
            id: id(&list),
            reply: rpc::List::reply(&catalog()).unwrap(),
        },
    )
    .unwrap();
    let fresh = c.input(7, vec![1]).unwrap();
    assert_ne!(fresh, intent);
    assert_eq!(command(&next(&mut c, rpc::CONTROL)).sequence, 1);
}
#[test]
fn zero_acceptance_is_timed_bounded_and_only_discards_the_unaccepted_intent() {
    let (mut c, a) = boot();
    let intent = c.input(7, vec![1, 2]).unwrap();
    let later = c.resize(7, size()).unwrap();
    let mut stale = None;
    for sequence in 1..=8 {
        let request = next(&mut c, rpc::CONTROL);
        assert_eq!(command(&request).sequence, sequence);
        c.receive(
            a,
            ack(&request, rpc::TerminalOutcome::Input { accepted: 0 }),
        )
        .unwrap();
        if sequence < 8 {
            let retry = c.take_retries().pop().unwrap();
            assert_eq!(
                retry.delay,
                std::time::Duration::from_millis(100 << (sequence - 1))
            );
            assert!(c.take_retries().is_empty());
            assert!(c.take_requests().unwrap().is_empty());
            if let Some(old) = stale {
                c.retry_ready(old);
                assert!(c.is_retry_current(retry));
            }
            c.retry_ready(retry);
            stale = Some(retry);
        }
    }
    let r = c.take_result().unwrap();
    assert_eq!(r.intent, intent);
    assert_eq!(r.accepted, 0);
    assert!(!r.uncertain);
    assert_eq!(r.result, Err(TerminalFailure::Backpressure));
    let resize = next(&mut c, rpc::CONTROL);
    assert_eq!(command(&resize).sequence, 9);
    c.receive(a, ack(&resize, rpc::TerminalOutcome::Resized))
        .unwrap();
    assert_eq!(c.take_result().unwrap().intent, later);
}
#[test]
fn byte_and_result_reservations_bound_all_accepted_intents() {
    let (mut c, _) = boot();
    let mut intents = vec![];
    for _ in 0..4 {
        intents.push(c.input(7, vec![0; rpc::MAX_INPUT_BYTES]).unwrap());
    }
    assert_eq!(c.input(7, vec![1]), Err(Issue::Capacity));
    for _ in 0..12 {
        intents.push(c.resize(7, size()).unwrap());
    }
    assert_eq!(c.resize(7, size()), Err(Issue::Capacity));
    for intent in intents {
        assert!(c.cancel(intent));
    }
    assert_eq!(c.input(7, vec![1]), Err(Issue::Capacity));
    assert!(c.take_requests().unwrap().is_empty());
    c.take_result().unwrap();
    assert!(c.input(7, vec![1]).is_ok());
    assert_eq!(c.resize(7, size()), Err(Issue::Capacity));
}
#[test]
fn capacity_and_deadline_exhaustion_require_disconnect_with_unknown_command_results() {
    for timeout in [false, true] {
        let (mut c, a) = boot();
        c.input(7, vec![1]).unwrap();
        let limit = if timeout { 3 } else { 8 };
        let mut original = None;
        for attempt in 1..=limit {
            let request = next(&mut c, rpc::CONTROL);
            if let Some(original) = &original {
                assert_eq!(params(&request), *original);
            } else {
                original = Some(params(&request));
            }
            let result = if timeout {
                c.request_expired(a, id(&request))
            } else {
                c.receive(a, busy(&request))
            };
            if attempt == limit {
                assert!(result.is_err());
            } else {
                result.unwrap();
                let retry = c.take_retries().pop().unwrap();
                assert_eq!(retry.kind, TerminalRetryKind::Control);
                c.retry_ready(retry);
            }
        }
        c.connection_lost(a);
        assert_eq!(c.take_result().unwrap().uncertain, timeout);
    }
}
#[test]
fn discovery_backoff_does_not_block_control_and_malformed_data_fails_atomically() {
    let (mut c, a) = boot();
    c.refresh(epoch()).unwrap();
    c.input(7, vec![1]).unwrap();
    let effects = c.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    let list = effects
        .iter()
        .find(|e| matches!(&e.message,Message::Request{method,..}if method==rpc::LIST))
        .unwrap();
    let control = effects
        .iter()
        .find(|e| matches!(&e.message,Message::Request{method,..}if method==rpc::CONTROL))
        .unwrap();
    c.receive(a, busy(&list.message)).unwrap();
    assert_eq!(c.take_retries()[0].kind, TerminalRetryKind::Discovery);
    c.receive(
        a,
        ack(
            &control.message,
            rpc::TerminalOutcome::Input { accepted: 1 },
        ),
    )
    .unwrap();
    assert_eq!(c.take_result().unwrap().result, Ok(()));
    for failure in 0..5 {
        let (mut c, a) = boot();
        c.input(7, vec![1]).unwrap();
        let request = next(&mut c, rpc::CONTROL);
        let mut response = ack(&request, rpc::TerminalOutcome::Input { accepted: 1 });
        let Message::Response {
            reply: Reply::Ok(value),
            ..
        } = &mut response
        else {
            unreachable!()
        };
        let mut bad = rpc::Control::decode_output(value.clone()).unwrap();
        match failure {
            0 => bad.epoch = EpochId::new("other").unwrap(),
            1 => bad.sequence += 1,
            2 => bad.terminal += 1,
            3 => bad.outcome = rpc::TerminalOutcome::Input { accepted: 2 },
            _ => bad.outcome = rpc::TerminalOutcome::Resized,
        };
        *value = serde_json::to_value(bad).unwrap();
        assert_eq!(c.receive(a, response), Err(Issue::MalformedReply));
        c.connection_lost(a);
        let result = c.take_result().unwrap();
        assert_eq!(result.accepted, 0);
        assert!(result.uncertain);
    }
    let (mut c, a) = boot();
    c.refresh(epoch()).unwrap();
    let list = next(&mut c, rpc::LIST);
    let mut bad = catalog();
    bad.terminals[0].cursor.revision = 3;
    assert_eq!(
        c.receive(
            a,
            Message::Response {
                id: id(&list),
                reply: rpc::List::reply(&bad).unwrap()
            }
        ),
        Err(Issue::MalformedReply)
    );
    assert_eq!(c.catalog(), Some(&catalog()));
}

#[test]
fn failed_discovery_keeps_last_catalog_and_does_not_break_ordered_control() {
    for timeout in [false, true] {
        let (mut c, a) = boot();
        c.refresh(epoch()).unwrap();
        let limit = if timeout { 3 } else { 8 };
        for attempt in 1..=limit {
            let request = next(&mut c, rpc::LIST);
            if timeout {
                c.request_expired(a, id(&request)).unwrap();
            } else {
                c.receive(a, busy(&request)).unwrap();
            }
            if attempt < limit {
                let retry = c.take_retries().pop().unwrap();
                assert_eq!(retry.kind, TerminalRetryKind::Discovery);
                c.retry_ready(retry);
            }
        }
        assert!(c.discovery_issue().is_some());
        assert!(c.issue().is_none());
        assert_eq!(c.catalog(), Some(&catalog()));
        assert!(
            c.take_requests()
                .unwrap()
                .into_iter()
                .all(|e| matches!(e.message, Message::Cancel { .. }))
        );
        let intent = c.input(7, vec![1]).unwrap();
        let control = next(&mut c, rpc::CONTROL);
        assert_eq!(command(&control).sequence, 1);
        c.receive(
            a,
            ack(&control, rpc::TerminalOutcome::Input { accepted: 1 }),
        )
        .unwrap();
        assert_eq!(c.take_result().unwrap().intent, intent);
        c.refresh(epoch()).unwrap();
        let list = next(&mut c, rpc::LIST);
        c.receive(
            a,
            Message::Response {
                id: id(&list),
                reply: rpc::List::reply(&catalog()).unwrap(),
            },
        )
        .unwrap();
        assert!(c.discovery_issue().is_none());
    }
}

#[test]
fn canceled_busy_input_is_not_submitted_again_unless_a_previous_reply_is_unknown() {
    for lost in [false, true] {
        let (mut c, a) = boot();
        let intent = c.input(7, vec![1, 2]).unwrap();
        let mut request = next(&mut c, rpc::CONTROL);
        if lost {
            c.request_expired(a, id(&request)).unwrap();
            let retry = c.take_retries().pop().unwrap();
            c.retry_ready(retry);
            request = next(&mut c, rpc::CONTROL);
        }
        c.receive(a, busy(&request)).unwrap();
        assert!(c.cancel(intent));
        if lost {
            assert!(c.take_result().is_none());
            let retry = c.take_retries().pop().unwrap();
            c.retry_ready(retry);
            let retry = next(&mut c, rpc::CONTROL);
            assert_eq!(params(&retry), params(&request));
            c.receive(a, ack(&retry, rpc::TerminalOutcome::Input { accepted: 1 }))
                .unwrap();
            let result = c.take_result().unwrap();
            assert_eq!(result.accepted, 1);
            assert_eq!(result.result, Err(TerminalFailure::Canceled));
            assert!(!result.uncertain);
        } else {
            let result = c.take_result().unwrap();
            assert_eq!(result.accepted, 0);
            assert!(!result.uncertain);
            assert!(c.take_retries().is_empty());
            assert!(c.take_requests().unwrap().is_empty());
            c.input(7, vec![9]).unwrap();
            let request = next(&mut c, rpc::CONTROL);
            assert_eq!(command(&request).sequence, 1);
            assert_eq!(
                command(&request).action,
                rpc::TerminalAction::Input { bytes: vec![9] }
            );
        }
    }
}

fn input_frame() -> cate_protocol::terminal_screen::Frame {
    use cate_protocol::terminal_screen::*;
    Frame {
        cursor: catalog().terminals.remove(0).cursor,
        size: size(),
        metadata: Metadata {
            caret: Caret {
                row: 0,
                col: 0,
                shape: Shape::Block,
                blinking: false,
            },
            modes: modes::APP_CURSOR,
            palette: vec![[0; 3]; 269],
            links: vec![],
            title: String::new(),
            history_lines: 0,
            scrolled_lines: 0,
            selection_generation: 0,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells: vec![Cell::default(); 24 * 80],
    }
}
#[test]
fn encoded_input_freezes_modes_across_partial_acceptance_and_exact_retries() {
    use cate_client::{
        TerminalInputEvent as Input, TerminalKey as Key, TerminalKeyEvent as Event,
        TerminalKeyPhase as Phase,
    };
    let (mut c, a) = boot();
    let mut frame = input_frame();
    let observed = frame.cursor.clone();
    let intent = c
        .event(
            &frame,
            &observed,
            Input::Key(Event {
                key: Key::Up,
                modifiers: 0,
                phase: Phase::Press,
                text: None,
                shifted: None,
                base_layout: None,
            }),
        )
        .unwrap()
        .unwrap();
    let first = next(&mut c, rpc::CONTROL);
    assert_eq!(
        command(&first).action,
        rpc::TerminalAction::Input {
            bytes: b"\x1bOA".to_vec()
        }
    );
    frame.metadata.modes = 0;
    frame.cursor.revision += 1;
    c.receive(a, ack(&first, rpc::TerminalOutcome::Input { accepted: 1 }))
        .unwrap();
    let remainder = next(&mut c, rpc::CONTROL);
    assert_eq!(
        command(&remainder).action,
        rpc::TerminalAction::Input {
            bytes: b"OA".to_vec()
        }
    );
    c.receive(a, busy(&remainder)).unwrap();
    let retry = c.take_retries().remove(0);
    c.retry_ready(retry);
    let repeated = next(&mut c, rpc::CONTROL);
    assert_eq!(command(&repeated), command(&remainder));
    c.receive(
        a,
        ack(&repeated, rpc::TerminalOutcome::Input { accepted: 2 }),
    )
    .unwrap();
    let r = c.take_result().unwrap();
    assert_eq!(r.intent, intent);
    assert_eq!(r.accepted, 3);
    assert!(!r.uncertain);
}
#[test]
fn view_input_rejects_stale_blocked_or_foreign_screens_and_empty_events_use_no_slots() {
    use cate_client::TerminalInputEvent as Input;
    let (mut c, _) = boot();
    let mut f = input_frame();
    let observed = f.cursor.clone();
    for _ in 0..64 {
        assert_eq!(c.event(&f, &observed, Input::Focus(true)).unwrap(), None);
    }
    f.cursor.revision += 1;
    assert_eq!(
        c.event(&f, &observed, Input::Text("x")),
        Err(Issue::StaleScreen)
    );
    f.cursor = observed.clone();
    f.metadata.blocked = true;
    assert_eq!(
        c.event(&f, &observed, Input::Text("x")),
        Err(Issue::NotReady)
    );
    f.metadata.blocked = false;
    f.cursor.epoch = EpochId::new("other").unwrap();
    assert_eq!(
        c.event(&f, &f.cursor, Input::Text("x")),
        Err(Issue::StaleScreen)
    );
    f.cursor = observed.clone();
    f.cursor.terminal = 9;
    assert_eq!(
        c.event(&f, &f.cursor, Input::Text("x")),
        Err(Issue::NotReady)
    );
    f.cursor = observed.clone();
    assert!(c.event(&f, &observed, Input::Text("x")).unwrap().is_some());
}

#[test]
fn mouse_events_bind_to_grid_bounds_and_freeze_bytes_across_mode_changes() {
    use cate_client::{
        TerminalEncodingError as Error, TerminalInputEvent as Input, TerminalMouseAction as Action,
        TerminalMouseButton as Button, TerminalMouseEvent as Mouse,
    };
    use cate_protocol::terminal_screen::modes as m;
    let (mut c, a) = boot();
    let mut f = input_frame();
    f.metadata.modes = m::MOUSE_REPORT_CLICK | m::SGR_MOUSE;
    let observed = f.cursor.clone();
    let mouse = Mouse {
        row: 23,
        col: 79,
        modifiers: 0,
        action: Action::Press(Button::Left),
    };
    for bad in [Mouse { row: 24, ..mouse }, Mouse { col: 80, ..mouse }] {
        assert_eq!(
            c.event(&f, &observed, Input::Mouse(bad)),
            Err(Issue::Encoding(Error::CoordinateOutOfRange))
        );
    }
    let intent = c
        .event(&f, &observed, Input::Mouse(mouse))
        .unwrap()
        .unwrap();
    let request = next(&mut c, rpc::CONTROL);
    let expected = b"\x1b[<0;80;24M";
    assert_eq!(
        command(&request).action,
        rpc::TerminalAction::Input {
            bytes: expected.to_vec()
        }
    );
    f.metadata.modes = 0;
    f.cursor.revision += 1;
    c.receive(
        a,
        ack(&request, rpc::TerminalOutcome::Input { accepted: 3 }),
    )
    .unwrap();
    let rest = next(&mut c, rpc::CONTROL);
    assert_eq!(
        command(&rest).action,
        rpc::TerminalAction::Input {
            bytes: expected[3..].to_vec()
        }
    );
    c.receive(
        a,
        ack(
            &rest,
            rpc::TerminalOutcome::Input {
                accepted: (expected.len() - 3) as u32,
            },
        ),
    )
    .unwrap();
    let result = c.take_result().unwrap();
    assert_eq!(result.intent, intent);
    assert_eq!(result.accepted, expected.len() as u32);
    assert_eq!(c.event(&f, &f.cursor, Input::Mouse(mouse)).unwrap(), None);
}

#[test]
fn historical_mouse_cells_cannot_be_sent_as_live_application_coordinates() {
    use cate_client::{
        TerminalInputEvent as Input, TerminalMouseAction as Action, TerminalMouseButton as Button,
        TerminalMouseEvent as Mouse,
    };
    let (mut c, _) = boot();
    let mut f = input_frame();
    f.cursor.viewport = 1;
    f.metadata.history_lines = 1;
    f.metadata.scrolled_lines = 1;
    let observed = f.cursor.clone();
    assert_eq!(
        c.event(
            &f,
            &observed,
            Input::Mouse(Mouse {
                row: 0,
                col: 0,
                modifiers: 0,
                action: Action::Press(Button::Left)
            })
        ),
        Err(Issue::NotReady)
    );
    assert!(c.event(&f, &observed, Input::Text("x")).unwrap().is_some());
    let mut stale = observed;
    stale.viewport = 0;
    assert_eq!(
        c.event(&f, &stale, Input::Text("x")),
        Err(Issue::StaleScreen)
    );
}
