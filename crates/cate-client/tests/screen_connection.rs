use cate_client::{
    MAX_CLIENT_SCREENS, ScreenConnection, ScreenConnectionIssue as Issue, ScreenViewState,
};
use cate_model::EpochId;
use cate_protocol::{
    BulkDescriptor, BulkHandle, BulkTicket, Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    screen_rpc as rpc, terminal_screen::*,
};
use sha2::{Digest, Sha256};
fn frame(revision: u64) -> Frame {
    Frame {
        cursor: Cursor {
            viewport: 0,
            epoch: EpochId::new("epoch").unwrap(),
            terminal: 7,
            revision,
        },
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
            palette: vec![[0, 0, 0]; 269],
            links: vec![],
            title: String::new(),
            history_lines: 0,
            scrolled_lines: 0,
            selection_generation: 0,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells: vec![Cell::default(); 8],
    }
}
fn rpc_id(message: &Message) -> u64 {
    let Message::Request { id, .. } = message else {
        panic!("missing request")
    };
    *id
}
fn reply<M: RpcMethod>(id: u64, value: &M::Output) -> Message {
    Message::Response {
        id,
        reply: M::reply(value).unwrap(),
    }
}
fn offer(message: &Message, packet: Packet, exit: Option<rpc::ScreenExit>) -> (Message, Vec<u8>) {
    let Message::Request { params, .. } = message else {
        panic!("request")
    };
    let request = rpc::Next::decode_params(params.clone()).unwrap();
    let cursor = match &packet {
        Packet::Snapshot(s) => s.cursor.clone(),
        Packet::Delta(d) => d.to.clone(),
    };
    let bytes = packet.encode_binary().unwrap();
    let handle = BulkHandle {
        ticket: BulkTicket::from_bytes([1; 16]),
        descriptor: BulkDescriptor {
            id: 1,
            length: bytes.len() as u64,
            sha256: Sha256::digest(&bytes).into(),
        },
    };
    (
        reply::<rpc::Next>(
            rpc_id(message),
            &rpc::ScreenReply::Update {
                view: request.view,
                cursor,
                frame: rpc::ScreenContent::Bulk(handle),
                exit,
                reset: None,
            },
        ),
        bytes,
    )
}
fn next(core: &mut ScreenConnection) -> Message {
    core.take_requests()
        .unwrap()
        .into_iter()
        .find_map(|e| {
            matches!(&e.message,Message::Request{method,..}if method==rpc::NEXT)
                .then_some(e.message)
        })
        .unwrap()
}
#[test]
#[ignore = "gap: remounted-screen-loses-cached-frame-before-linger"]
fn a_terminal_remount_within_the_linger_reuses_its_last_screen_immediately() {
    let mut core = ScreenConnection::default();
    let attachment = core.attach().unwrap();
    let epoch = EpochId::new("epoch").unwrap();
    let view = core.open(epoch.clone(), 7).unwrap();
    let request = next(&mut core);
    let initial = frame(1);
    let (response, bytes) = offer(&request, Packet::Snapshot(initial.snapshot()), None);
    core.receive(attachment, response).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    core.complete_bulk_fetch(&fetch, bytes).unwrap();
    assert_eq!(core.frame(view), Some(&initial));

    assert!(core.close(view));
    let close = core.take_requests().unwrap().pop().unwrap().message;
    assert!(matches!(&close, Message::Request { method, .. } if method == rpc::CLOSE));
    core.receive(attachment, reply::<rpc::Close>(rpc_id(&close), &true))
        .unwrap();
    let remounted = core.open(epoch, 7).unwrap();
    assert_eq!(
        core.frame(remounted),
        Some(&initial),
        "an immediate remount lost its already confirmed screen"
    );
}

#[test]
fn verified_install_precedes_ack_and_final_frame_survives_remote_cleanup() {
    let mut core = ScreenConnection::default();
    let attachment = core.attach().unwrap();
    let view = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    let first = next(&mut core);
    let initial = frame(1);
    let (response, bytes) = offer(&first, Packet::Snapshot(initial.snapshot()), None);
    core.receive(attachment, response).unwrap();
    assert!(core.frame(view).is_none());
    assert!(core.take_requests().unwrap().is_empty());
    let fetch = core.take_bulk_fetch().unwrap();
    assert!(core.take_bulk_fetch().is_none());
    core.complete_bulk_fetch(&fetch, bytes).unwrap();
    assert_eq!(core.frame(view), Some(&initial));
    let poll = next(&mut core);
    let Message::Request { params, .. } = &poll else {
        unreachable!()
    };
    assert_eq!(
        rpc::Next::decode_params(params.clone()).unwrap().after,
        Some(initial.cursor.clone())
    );
    let mut final_frame = initial.clone();
    final_frame.cursor.revision = 2;
    final_frame.cells[0].text = "Z".into();
    let packet = Packet::Delta(Delta {
        format: FORMAT,
        from: initial.cursor.clone(),
        to: final_frame.cursor.clone(),
        scroll: 0,
        metadata: MetadataPatch::default(),
        patches: vec![Patch {
            start: 0,
            cells: compress(&final_frame.cells[..1]),
        }],
    });
    let (response, bytes) = offer(
        &poll,
        packet,
        Some(rpc::ScreenExit {
            code: Some(0),
            signal: None,
        }),
    );
    core.receive(attachment, response).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    core.complete_bulk_fetch(&fetch, bytes).unwrap();
    assert_eq!(core.state(view), Some(ScreenViewState::Ended));
    let close = core.take_requests().unwrap().pop().unwrap().message;
    assert!(matches!(&close,Message::Request{method,..}if method==rpc::CLOSE));
    core.receive(attachment, reply::<rpc::Close>(rpc_id(&close), &false))
        .unwrap();
    assert_eq!(core.frame(view), Some(&final_frame));
    assert!(core.take_requests().unwrap().is_empty());
    core.close(view);
    assert!(core.frame(view).is_none());
}
#[test]
fn close_cancels_unknown_work_and_old_attachments_cannot_replay_a_view_or_download() {
    let mut core = ScreenConnection::default();
    let old = core.attach().unwrap();
    let view = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    let request = next(&mut core);
    let (response, bytes) = offer(&request, Packet::Snapshot(frame(1).snapshot()), None);
    core.close(view);
    core.close(view);
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0].message,Message::Cancel{id}if id==rpc_id(&request)));
    let close = &effects[1].message;
    core.receive(old, response).unwrap();
    assert!(core.take_bulk_fetch().is_none());
    core.receive(old, reply::<rpc::Close>(rpc_id(close), &true))
        .unwrap();
    let view = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    let request = next(&mut core);
    let (response, _) = offer(&request, Packet::Snapshot(frame(1).snapshot()), None);
    core.receive(old, response).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    core.connection_lost(old);
    let new = core.attach().unwrap();
    assert_ne!(old, new);
    assert!(core.take_requests().unwrap().is_empty());
    assert!(core.frame(view).is_none());
    assert!(!core.complete_bulk_fetch(&fetch, bytes).unwrap());
}
#[test]
fn busy_retries_are_timed_bounded_and_close_exhaustion_requires_disconnect() {
    let mut core = ScreenConnection::default();
    let attachment = core.attach().unwrap();
    let view = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    for attempt in 1..=8 {
        let request = next(&mut core);
        core.receive(
            attachment,
            Message::Response {
                id: rpc_id(&request),
                reply: Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    message: "busy".into(),
                }),
            },
        )
        .unwrap();
        if attempt < 8 {
            let retry = core.take_retries().pop().unwrap();
            assert_eq!(
                retry.delay,
                std::time::Duration::from_millis(100u64 << (attempt - 1))
            );
            assert!(core.take_retries().is_empty());
            assert!(core.take_requests().unwrap().is_empty());
            core.retry_ready(retry);
        }
    }
    assert_eq!(core.state(view), Some(ScreenViewState::Failed));
    for attempt in 1..=3 {
        let effects = core.take_requests().unwrap();
        let close = effects
            .into_iter()
            .find_map(|e| {
                matches!(&e.message,Message::Request{method,..}if method==rpc::CLOSE)
                    .then_some(e.message)
            })
            .unwrap();
        let result = core.request_expired(attachment, rpc_id(&close));
        if attempt == 3 {
            assert_eq!(result, Err(Issue::DeadlineExceeded));
        } else {
            result.unwrap();
            let retry = core.take_retries().pop().unwrap();
            core.retry_ready(retry);
        }
    }
}

#[test]
fn capacity_retries_stagger_open_and_live_views_without_waiting_for_idle_polls() {
    use std::time::Duration;

    let mut core = ScreenConnection::default();
    let attachment = core.attach().unwrap();
    let views: Vec<_> = (0..8)
        .map(|_| core.open(EpochId::new("epoch").unwrap(), 7).unwrap())
        .collect();
    let busy = |message: &Message| Message::Response {
        id: rpc_id(message),
        reply: Reply::Error(RpcError {
            code: RpcErrorCode::ResourceExhausted,
            message: "busy".into(),
        }),
    };
    let requests = core.take_requests().unwrap();
    assert_eq!(requests.len(), views.len());
    for request in requests {
        core.receive(attachment, busy(&request.message)).unwrap();
    }
    let retries = core.take_retries();
    assert_eq!(retries.len(), views.len());
    assert_eq!(
        retries.iter().map(|retry| retry.delay).collect::<Vec<_>>(),
        (0..8)
            .map(|slot| Duration::from_millis(100 + 20 * slot))
            .collect::<Vec<_>>()
    );
    assert!(core.take_requests().unwrap().is_empty());

    let mut idle_polls = Vec::new();
    let initial = frame(1);
    for (view, retry) in views.iter().zip(retries) {
        assert_eq!(*view, retry.view);
        core.retry_ready(retry);
        let poll = next(&mut core);
        assert!(request(&poll).after.is_none());
        let (response, bytes) = offer(&poll, Packet::Snapshot(initial.snapshot()), None);
        core.receive(attachment, response).unwrap();
        let fetch = core.take_bulk_fetch().unwrap();
        assert_eq!(fetch.view, *view);
        assert!(core.complete_bulk_fetch(&fetch, bytes).unwrap());
        let ack = next(&mut core);
        assert_eq!(request(&ack).after.as_ref(), Some(&initial.cursor));
        idle_polls.push(ack);
    }

    // A later contention wave on established views can recover while
    // another view keeps its acknowledged frame and outstanding long poll.
    for poll in idle_polls.iter().take(7) {
        core.receive(attachment, busy(poll)).unwrap();
    }
    let retries = core.take_retries();
    assert_eq!(
        retries.iter().map(|retry| retry.delay).collect::<Vec<_>>(),
        (0..7)
            .map(|slot| Duration::from_millis(100 + 20 * slot))
            .collect::<Vec<_>>()
    );
    core.retry_ready(retries[0]);
    let retried = next(&mut core);
    assert_eq!(request(&retried).view, request(&idle_polls[0]).view);
    assert_eq!(request(&retried).after.as_ref(), Some(&initial.cursor));
    assert_eq!(core.frame(views[7]), Some(&initial));
    core.request_expired(attachment, rpc_id(&idle_polls[7]))
        .unwrap();
    let timeout = core.take_retries().pop().unwrap();
    assert_eq!(timeout.view, views[7]);
    assert_eq!(timeout.delay, Duration::from_millis(100));
    let cancelling = core.take_requests().unwrap();
    assert!(
        matches!(cancelling.as_slice(), [effect] if matches!(effect.message, Message::Cancel { id } if id == rpc_id(&idle_polls[7])))
    );
    core.receive(attachment, busy(&retried)).unwrap();
    let next_wave = core.take_retries().pop().unwrap();
    assert_eq!(next_wave.view, views[0]);
    assert_eq!(next_wave.delay, Duration::from_millis(340));
    assert!(core.take_requests().unwrap().is_empty());
}

#[test]
fn descriptor_scope_and_binary_validation_fail_atomically_before_any_ack() {
    for failure in 0..3 {
        let mut core = ScreenConnection::default();
        let attachment = core.attach().unwrap();
        let view = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
        let request = next(&mut core);
        let packet = if failure == 2 {
            Packet::Snapshot(frame(2).snapshot())
        } else {
            Packet::Snapshot(frame(1).snapshot())
        };
        let (mut response, mut bytes) = offer(&request, packet, None);
        if failure == 1 {
            let Message::Response {
                reply: Reply::Ok(value),
                ..
            } = &mut response
            else {
                unreachable!()
            };
            let mut offer = rpc::Next::decode_output(value.clone()).unwrap();
            let rpc::ScreenReply::Update { cursor, .. } = &mut offer else {
                unreachable!()
            };
            cursor.epoch = EpochId::new("other").unwrap();
            *value = serde_json::to_value(offer).unwrap();
            assert_eq!(
                core.receive(attachment, response),
                Err(Issue::MalformedReply)
            );
            continue;
        }
        if failure == 2 {
            let Message::Response {
                reply: Reply::Ok(value),
                ..
            } = &mut response
            else {
                unreachable!()
            };
            let mut offer = rpc::Next::decode_output(value.clone()).unwrap();
            let rpc::ScreenReply::Update { cursor, .. } = &mut offer else {
                unreachable!()
            };
            cursor.revision = 1;
            *value = serde_json::to_value(offer).unwrap();
        }
        core.receive(attachment, response).unwrap();
        let fetch = core.take_bulk_fetch().unwrap();
        if failure == 0 {
            bytes[0] ^= 1;
        }
        assert!(core.complete_bulk_fetch(&fetch, bytes).is_err());
        assert!(core.frame(view).is_none());
        assert!(core.take_requests().unwrap().is_empty());
    }
}
#[test]
fn views_share_two_fair_downloads_and_failures_do_not_ack_or_spin() {
    let mut core = ScreenConnection::default();
    let attachment = core.attach().unwrap();
    let mut views = Vec::new();
    for _ in 0..MAX_CLIENT_SCREENS {
        views.push(core.open(EpochId::new("epoch").unwrap(), 7).unwrap());
    }
    assert_eq!(
        core.open(EpochId::new("epoch").unwrap(), 7),
        Err(Issue::Capacity)
    );
    for effect in core.take_requests().unwrap() {
        let (response, _) = offer(&effect.message, Packet::Snapshot(frame(1).snapshot()), None);
        core.receive(attachment, response).unwrap();
    }
    let first = core.take_bulk_fetch().unwrap();
    assert_eq!(first.view, views[0]);
    let second = core.take_bulk_fetch().unwrap();
    assert_eq!(second.view, views[1]);
    assert!(core.take_bulk_fetch().is_none());
    core.fail_bulk_fetch(&first).unwrap();
    let third = core.take_bulk_fetch().unwrap();
    assert_eq!(third.view, views[2]);
    core.fail_bulk_fetch(&second).unwrap();
    for retry in core.take_retries() {
        core.retry_ready(retry);
    }
    let fourth = core.take_bulk_fetch().unwrap();
    assert_eq!(fourth.view, views[3]);
    core.close(third.view);
    assert!(!core.is_bulk_fetch_current(&third));
    let fifth = core.take_bulk_fetch().unwrap();
    assert_eq!(fifth.view, views[4]);
}

#[test]
fn exhausted_downloads_and_poll_deadlines_preserve_last_frame_and_close_only_that_view() {
    for download_failure in [false, true] {
        let mut core = ScreenConnection::default();
        let attachment = core.attach().unwrap();
        let view = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
        let initial = next(&mut core);
        let (response, bytes) = offer(&initial, Packet::Snapshot(frame(1).snapshot()), None);
        core.receive(attachment, response).unwrap();
        let fetch = core.take_bulk_fetch().unwrap();
        core.complete_bulk_fetch(&fetch, bytes).unwrap();
        let request = next(&mut core);
        if download_failure {
            let (response, _) = offer(&request, Packet::Snapshot(frame(2).snapshot()), None);
            core.receive(attachment, response).unwrap();
        }
        let mut pending = request;
        let mut stale = None;
        for attempt in 1..=3 {
            if download_failure {
                let fetch = core.take_bulk_fetch().unwrap();
                core.fail_bulk_fetch(&fetch).unwrap();
            } else {
                core.request_expired(attachment, rpc_id(&pending)).unwrap();
            }
            if attempt < 3 {
                let retry = core.take_retries().pop().unwrap();
                if let Some(old) = stale {
                    core.retry_ready(old);
                    assert!(core.is_retry_current(retry));
                }
                assert!(core.take_bulk_fetch().is_none());
                core.retry_ready(retry);
                stale = Some(retry);
                if !download_failure {
                    pending = core
                        .take_requests()
                        .unwrap()
                        .into_iter()
                        .find_map(|e| {
                            matches!(e.message, Message::Request { .. }).then_some(e.message)
                        })
                        .unwrap();
                }
            }
        }
        assert_eq!(core.state(view), Some(ScreenViewState::Failed));
        assert_eq!(core.frame(view), Some(&frame(1)));
        assert!(core.take_bulk_fetch().is_none());
        let effects = core.take_requests().unwrap();
        assert!(
            effects
                .iter()
                .any(|e| matches!(&e.message,Message::Request{method,..}if method==rpc::CLOSE))
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(&e.message,Message::Request{method,..}if method==rpc::NEXT))
        );
        let other = core.open(EpochId::new("epoch").unwrap(), 7).unwrap();
        assert_eq!(core.state(other), Some(ScreenViewState::Loading));
    }
}

fn request(message: &Message) -> rpc::ScreenNext {
    let Message::Request { params, .. } = message else {
        panic!("request")
    };
    rpc::Next::decode_params(params.clone()).unwrap()
}
fn close_effect(core: &mut ScreenConnection) -> Message {
    core.take_requests()
        .unwrap()
        .into_iter()
        .find_map(|e| {
            matches!(&e.message,Message::Request{method,..}if method==rpc::CLOSE)
                .then_some(e.message)
        })
        .unwrap()
}
#[test]
fn viewport_changes_coalesce_and_reopen_one_stable_view_even_at_capacity() {
    let mut c = ScreenConnection::default();
    let a = c.attach().unwrap();
    let view = c.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    let first = next(&mut c);
    let mut f = frame(1);
    f.metadata.history_lines = 10;
    f.metadata.scrolled_lines = 10;
    let (response, bytes) = offer(&first, Packet::Snapshot(f.snapshot()), None);
    c.receive(a, response).unwrap();
    let fetch = c.take_bulk_fetch().unwrap();
    c.complete_bulk_fetch(&fetch, bytes).unwrap();
    for _ in 1..MAX_CLIENT_SCREENS {
        c.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    }
    c.take_requests().unwrap();
    assert!(c.set_history_offset(view, 5).unwrap());
    let close = close_effect(&mut c);
    assert_eq!(c.state(view), Some(ScreenViewState::Scrolling));
    assert_eq!(c.frame(view), Some(&f));
    assert!(c.set_history_offset(view, 9).unwrap());
    assert!(!c.set_history_offset(view, 9).unwrap());
    assert_eq!(c.requested_history_offset(view), Some(9));
    assert!(c.take_requests().unwrap().is_empty());
    c.receive(a, reply::<rpc::Close>(rpc_id(&close), &true))
        .unwrap();
    assert!(c.frame(view).is_none());
    let fresh = next(&mut c);
    let req = request(&fresh);
    assert_eq!(req.history_offset, 9);
    assert_eq!(req.after, None);
    assert_ne!(req.view, request(&first).view);
    f.cursor.viewport = 9;
    let (response, bytes) = offer(&fresh, Packet::Snapshot(f.snapshot()), None);
    c.receive(a, response).unwrap();
    let fetch = c.take_bulk_fetch().unwrap();
    c.complete_bulk_fetch(&fetch, bytes).unwrap();
    assert_eq!(c.frame(view), Some(&f));
    assert_eq!(c.state(view), Some(ScreenViewState::Live));
    assert_eq!(
        c.open(EpochId::new("epoch").unwrap(), 7),
        Err(Issue::Capacity)
    );
}
#[test]
fn retired_viewport_downloads_cannot_install_and_offsets_are_verified_before_projection() {
    let mut c = ScreenConnection::default();
    let a = c.attach().unwrap();
    let view = c.open_at(EpochId::new("epoch").unwrap(), 7, 4).unwrap();
    let first = next(&mut c);
    let mut f = frame(1);
    f.metadata.history_lines = 10;
    f.metadata.scrolled_lines = 10;
    f.cursor.viewport = 4;
    let (response, bytes) = offer(&first, Packet::Snapshot(f.snapshot()), None);
    c.receive(a, response).unwrap();
    let old = c.take_bulk_fetch().unwrap();
    let old_bytes = bytes.clone();
    c.set_history_offset(view, 5).unwrap();
    assert!(!c.is_bulk_fetch_current(&old));
    assert!(!c.complete_bulk_fetch(&old, bytes).unwrap());
    let close = close_effect(&mut c);
    c.receive(a, reply::<rpc::Close>(rpc_id(&close), &true))
        .unwrap();
    let fresh = next(&mut c);
    let (response, bytes) = offer(&fresh, Packet::Snapshot(f.snapshot()), None);
    c.receive(a, response).unwrap();
    assert!(!c.is_bulk_fetch_current(&old));
    assert!(!c.complete_bulk_fetch(&old, old_bytes).unwrap());
    let fetch = c.take_bulk_fetch().unwrap();
    assert_eq!(
        c.complete_bulk_fetch(&fetch, bytes),
        Err(Issue::MalformedReply)
    );
    assert!(c.frame(view).is_none());
    c.connection_lost(a);
    c.attach().unwrap();
    assert!(c.take_requests().unwrap().is_empty());
    assert!(c.frame(view).is_none());
}
#[test]
fn ended_views_reopen_without_execution_and_new_remote_opens_remain_ordered() {
    let mut c = ScreenConnection::default();
    let a = c.attach().unwrap();
    let view = c.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    let first = next(&mut c);
    let mut f = frame(1);
    f.metadata.history_lines = 2;
    f.metadata.scrolled_lines = 2;
    let exit = Some(rpc::ScreenExit {
        code: Some(0),
        signal: None,
    });
    let (response, bytes) = offer(&first, Packet::Snapshot(f.snapshot()), exit);
    c.receive(a, response).unwrap();
    let fetch = c.take_bulk_fetch().unwrap();
    c.complete_bulk_fetch(&fetch, bytes).unwrap();
    let close = close_effect(&mut c);
    c.receive(a, reply::<rpc::Close>(rpc_id(&close), &true))
        .unwrap();
    c.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    c.set_history_offset(view, 8).unwrap();
    let requests = c.take_requests().unwrap();
    let opens: Vec<_> = requests.iter().map(|e| request(&e.message)).collect();
    assert_eq!(opens.iter().map(|r| r.view).collect::<Vec<_>>(), vec![2, 3]);
    assert_eq!(opens[1].history_offset, 8);
    f.cursor.viewport = 2;
    let (response, bytes) = offer(&requests[1].message, Packet::Snapshot(f.snapshot()), exit);
    c.receive(a, response).unwrap();
    let fetch = c.take_bulk_fetch().unwrap();
    c.complete_bulk_fetch(&fetch, bytes).unwrap();
    assert_eq!(c.frame(view).unwrap().cursor.viewport, 2);
    assert_eq!(c.state(view), Some(ScreenViewState::Ended));
}

#[test]
fn hidden_views_report_it_and_showing_one_again_replaces_the_outstanding_poll() {
    let mut c = ScreenConnection::default();
    c.attach().unwrap();
    let view = c.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    assert!(c.set_visible(view, false));
    let first = next(&mut c);
    assert!(request(&first).hidden);
    // Hiding again, or while a poll is outstanding, sends nothing new.
    assert!(c.set_visible(view, false));
    assert!(c.take_requests().unwrap().is_empty());
    // Showing it cancels the outstanding poll and asks again as visible.
    assert!(c.set_visible(view, true));
    let effects = c.take_requests().unwrap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e.message, Message::Cancel { id } if id == rpc_id(&first)))
    );
    let again = effects
        .iter()
        .find(|e| matches!(&e.message, Message::Request { method, .. } if method == rpc::NEXT))
        .unwrap();
    assert!(!request(&again.message).hidden);
    assert_eq!(request(&again.message).view, request(&first).view);
}

/// A person scrolls up while a program keeps writing: the request names the
/// frame the offset was measured on, and the view follows its lines.
#[test]
fn scrolled_back_views_keep_their_lines_while_output_arrives() {
    let mut c = ScreenConnection::default();
    let a = c.attach().unwrap();
    let view = c.open(EpochId::new("epoch").unwrap(), 7).unwrap();
    let show = |c: &mut ScreenConnection, asked: &Message, packet: Packet| {
        let (response, bytes) = offer(asked, packet, None);
        c.receive(a, response).unwrap();
        let fetch = c.take_bulk_fetch().unwrap();
        c.complete_bulk_fetch(&fetch, bytes)
    };
    let mut f = frame(1);
    f.metadata.history_lines = 10;
    f.metadata.scrolled_lines = 10;
    let first = next(&mut c);
    assert_eq!(request(&first).measured_at, None);
    show(&mut c, &first, Packet::Snapshot(f.snapshot())).unwrap();

    c.set_history_offset(view, 5).unwrap();
    let close = close_effect(&mut c);
    c.receive(a, reply::<rpc::Close>(rpc_id(&close), &true))
        .unwrap();
    let fresh = next(&mut c);
    assert_eq!(
        (request(&fresh).history_offset, request(&fresh).measured_at),
        (5, Some(10))
    );
    // Three lines arrived before the feed opened.
    f.cursor.revision = 2;
    f.cursor.viewport = 8;
    f.metadata.history_lines = 13;
    f.metadata.scrolled_lines = 13;
    show(&mut c, &fresh, Packet::Snapshot(f.snapshot())).unwrap();
    assert_eq!(c.requested_history_offset(view), Some(8));

    // Two more arrive while it is open; the poll still names the same feed.
    let poll = next(&mut c);
    assert_eq!(
        (request(&poll).history_offset, request(&poll).measured_at),
        (5, Some(10))
    );
    let from = f.cursor.clone();
    f.cursor.revision = 3;
    f.cursor.viewport = 10;
    show(
        &mut c,
        &poll,
        Packet::Delta(Delta {
            format: cate_protocol::terminal_screen::FORMAT,
            from,
            to: f.cursor.clone(),
            scroll: 0,
            metadata: cate_protocol::terminal_screen::MetadataPatch {
                history_lines: Some(15),
                scrolled_lines: Some(15),
                ..Default::default()
            },
            patches: vec![],
        }),
    )
    .unwrap();
    assert_eq!(c.requested_history_offset(view), Some(10));

    // Scrolling on starts from where the lines are now.
    assert!(c.set_history_offset(view, 5).unwrap());
    let close = close_effect(&mut c);
    c.receive(a, reply::<rpc::Close>(rpc_id(&close), &true))
        .unwrap();
    let again = next(&mut c);
    assert_eq!(
        (request(&again).history_offset, request(&again).measured_at),
        (5, Some(15))
    );
    // A first frame elsewhere is refused.
    f.cursor.revision = 4;
    f.cursor.viewport = 6;
    f.metadata.history_lines = 15;
    f.metadata.scrolled_lines = 15;
    assert_eq!(
        show(&mut c, &again, Packet::Snapshot(f.snapshot())),
        Err(Issue::MalformedReply)
    );
}

fn inline(message: &Message, frame: &Frame) -> Message {
    let Message::Request { params, .. } = message else {
        panic!("request")
    };
    let request = rpc::Next::decode_params(params.clone()).unwrap();
    reply::<rpc::Next>(
        rpc_id(message),
        &rpc::ScreenReply::Update {
            view: request.view,
            cursor: frame.cursor.clone(),
            frame: rpc::ScreenContent::Inline(
                Packet::Snapshot(frame.snapshot()).encode_binary().unwrap(),
            ),
            exit: None,
            reset: None,
        },
    )
}
#[test]
fn an_update_in_the_reply_shows_without_a_transfer_and_two_views_transfer_at_once() {
    let mut core = ScreenConnection::default();
    let attachment = core.attach().unwrap();
    let epoch = EpochId::new("epoch").unwrap();
    let view = core.open(epoch.clone(), 7).unwrap();
    for revision in 1..=100 {
        let request = next(&mut core);
        let shown = frame(revision);
        core.receive(attachment, inline(&request, &shown)).unwrap();
        assert_eq!(core.frame(view), Some(&shown));
        assert!(core.take_bulk_fetch().is_none());
    }
    core.open(epoch.clone(), 7).unwrap();
    core.open(epoch, 7).unwrap();
    let requests = core.take_requests().unwrap();
    assert_eq!(requests.len(), 3);
    let mut offers = Vec::new();
    for request in &requests {
        let (response, bytes) = offer(
            &request.message,
            Packet::Snapshot(frame(200).snapshot()),
            None,
        );
        core.receive(attachment, response).unwrap();
        offers.push(bytes);
    }
    let first = core.take_bulk_fetch().unwrap();
    let second = core.take_bulk_fetch().unwrap();
    assert_ne!(first.view, second.view);
    assert!(core.take_bulk_fetch().is_none());
    assert!(
        core.complete_bulk_fetch(&second, offers.pop().unwrap())
            .unwrap()
    );
    assert!(core.take_bulk_fetch().is_some());
}
