use cate_client::{
    SessionActionFailure as Failure, SessionActionOutcome as Outcome, SessionAttachment,
    SessionConnection, TerminalConnectionIssue as Issue,
};
use cate_model::{EpochId, PanelId};
use cate_protocol::{Message, Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc};

fn catalog() -> rpc::SessionCatalog {
    rpc::SessionCatalog {
        epoch: EpochId::new("e").unwrap(),
        sessions: vec![rpc::SessionInfo {
            id: rpc::SessionId {
                epoch: EpochId::new("e").unwrap(),
                panel: PanelId::new("p").unwrap(),
                generation: 1,
            },
            state: rpc::SessionState::Idle,
            terminal: None,
            launch_operation: 0,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        }],
    }
}
fn launch() -> rpc::LaunchRequest {
    rpc::LaunchRequest {
        session: catalog().sessions.remove(0).id,
        operation: 1,
        program: cate_protocol::file_rpc::FilePath::Utf8("/fixture/program".into()),
        args: vec!["private argument".into()],
        environment: Default::default(),
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 10,
        palette: rpc::LaunchPalette {
            ansi: [[0; 3]; 16],
            foreground: [255; 3],
            background: [0; 3],
            cursor: [255; 3],
        },
    }
}
fn stop(discard: bool) -> rpc::StopRequest {
    rpc::StopRequest {
        session: launch().session,
        operation: 1,
        discard,
    }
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
fn next(c: &mut SessionConnection, method: &str) -> Message {
    c.take_requests()
        .unwrap()
        .into_iter()
        .find_map(|e| {
            matches!(&e.message, Message::Request { method: m, .. } if m == method)
                .then_some(e.message)
        })
        .expect("request")
}
fn reply(m: &Message, reply: Reply) -> Message {
    Message::Response { id: id(m), reply }
}
fn launched(m: &Message, outcome: rpc::LaunchOutcome) -> Message {
    let r = rpc::Launch::decode_params(params(m)).unwrap();
    reply(
        m,
        rpc::Launch::reply(&rpc::LaunchReply {
            session: r.session,
            operation: r.operation,
            outcome,
        })
        .unwrap(),
    )
}
fn stopped(m: &Message, outcome: rpc::StopOutcome) -> Message {
    let r = rpc::Stop::decode_params(params(m)).unwrap();
    reply(
        m,
        rpc::Stop::reply(&rpc::StopReply {
            session: r.session,
            operation: r.operation,
            outcome,
        })
        .unwrap(),
    )
}
fn discover(c: &mut SessionConnection, a: SessionAttachment, catalog: rpc::SessionCatalog) {
    c.refresh(catalog.epoch.clone()).unwrap();
    let m = next(c, rpc::SESSIONS);
    c.receive(a, reply(&m, rpc::Sessions::reply(&catalog).unwrap()))
        .unwrap();
}
fn boot() -> (SessionConnection, SessionAttachment) {
    let mut c = SessionConnection::default();
    let a = c.attach().unwrap();
    discover(&mut c, a, catalog());
    (c, a)
}
fn busy(m: &Message) -> Message {
    reply(
        m,
        Reply::Error(RpcError {
            code: RpcErrorCode::ResourceExhausted,
            message: "busy".into(),
        }),
    )
}
fn advance(c: &mut SessionConnection) {
    let retry = c.take_retry().expect("timer");
    assert!(c.take_retry().is_none());
    assert!(
        c.take_requests()
            .unwrap()
            .iter()
            .all(|e| matches!(e.message, Message::Cancel { .. }))
    );
    c.retry_ready(retry);
}
#[test]
fn launch_requires_fresh_scope_and_heads_and_reserves_the_unread_result() {
    let (mut c, a) = boot();
    let mut bad = launch();
    bad.operation = 2;
    assert_eq!(c.launch(bad), Err(Issue::NotReady));
    let action = c.launch(launch()).unwrap();
    assert_eq!(c.stop(stop(true)), Err(Issue::Capacity));
    let m = next(&mut c, rpc::LAUNCH);
    c.receive(a, launched(&m, rpc::LaunchOutcome::Started { terminal: 4 }))
        .unwrap();
    assert_eq!(c.launch(launch()), Err(Issue::Capacity));
    let r = c.take_result().unwrap();
    assert_eq!(r.action, action);
    assert!(!r.uncertain);
    assert_eq!(
        r.result,
        Ok(Outcome::Launch(rpc::LaunchOutcome::Started { terminal: 4 }))
    );
    assert_eq!(c.launch(launch()), Err(Issue::NotReady));
    let mut current = catalog();
    current.sessions[0].launch_operation = 1;
    current.sessions[0].state = rpc::SessionState::Running;
    current.sessions[0].terminal = Some(4);
    discover(&mut c, a, current);
    assert_eq!(c.launch(launch()), Err(Issue::NotReady));
    c.stop(stop(false)).unwrap();
    let m = next(&mut c, rpc::STOP);
    c.receive(a, stopped(&m, rpc::StopOutcome::DiscardRequired))
        .unwrap();
    assert_eq!(
        c.take_result().unwrap().result,
        Ok(Outcome::Stop(rpc::StopOutcome::DiscardRequired))
    );
}
/// An action makes the catalog stale but keeps it for observers (a launch
/// used to clear it, which unmounted every terminal view until the next
/// refresh): it no longer admits actions, names the acted-on session, and
/// fresh discovery replaces it.
#[test]
fn an_action_keeps_the_last_catalog_pending_until_discovery() {
    let (mut c, a) = boot();
    c.launch(launch()).unwrap();
    assert!(c.catalog().is_none());
    let (kept, pending) = c.last_catalog().unwrap();
    assert_eq!(kept, &catalog());
    assert_eq!(pending, Some(&launch().session));
    let m = next(&mut c, rpc::LAUNCH);
    c.receive(a, launched(&m, rpc::LaunchOutcome::Started { terminal: 4 }))
        .unwrap();
    c.take_result().unwrap();
    assert!(c.catalog().is_none());
    assert_eq!(c.launch(launch()), Err(Issue::NotReady));
    assert_eq!(c.last_catalog().unwrap().1, Some(&launch().session));
    let mut current = catalog();
    current.sessions[0].launch_operation = 1;
    current.sessions[0].state = rpc::SessionState::Running;
    current.sessions[0].terminal = Some(4);
    discover(&mut c, a, current.clone());
    assert_eq!(c.catalog(), Some(&current));
    assert_eq!(c.last_catalog(), Some((&current, None)));
    c.connection_lost(a);
    assert!(c.last_catalog().is_none());
}
#[test]
fn disconnect_retains_one_unknown_body_but_only_explicit_recovery_can_replay_it() {
    let (mut c, a) = boot();
    let action = c.launch(launch()).unwrap();
    let m = next(&mut c, rpc::LAUNCH);
    c.connection_lost(a);
    let r = c.take_result().unwrap();
    assert!(r.uncertain);
    assert_eq!(r.result, Err(Failure::Disconnected));
    assert_eq!(c.recovery(), Some(action));
    let b = c.attach().unwrap();
    assert!(c.take_requests().unwrap().is_empty());
    c.receive(a, launched(&m, rpc::LaunchOutcome::Started { terminal: 4 }))
        .unwrap();
    assert!(c.take_result().is_none());
    assert_eq!(c.recover(action), Err(Issue::NotReady));
    let mut current = catalog();
    current.sessions[0].launch_operation = 1;
    current.sessions[0].state = rpc::SessionState::Running;
    current.sessions[0].terminal = Some(4);
    discover(&mut c, b, current);
    assert!(c.take_requests().unwrap().is_empty());
    c.recover(action).unwrap();
    let retry = next(&mut c, rpc::LAUNCH);
    assert_eq!(params(&retry), params(&m));
    c.receive(
        b,
        launched(&retry, rpc::LaunchOutcome::Started { terminal: 4 }),
    )
    .unwrap();
    let r = c.take_result().unwrap();
    assert_eq!(r.action, action);
    assert!(!r.uncertain);
    assert!(c.recovery().is_none());
}
#[test]
fn replacement_restart_and_superseded_heads_never_replay_a_retained_command() {
    for change in 0..4 {
        let (mut c, a) = boot();
        let action = c.launch(launch()).unwrap();
        next(&mut c, rpc::LAUNCH);
        c.connection_lost(a);
        c.take_result();
        let b = c.attach().unwrap();
        let mut current = catalog();
        match change {
            0 => current.sessions[0].id.generation = 2,
            1 => {
                current.epoch = EpochId::new("new").unwrap();
                current.sessions[0].id.epoch = current.epoch.clone();
            }
            2 => current.sessions[0].launch_operation = 2,
            _ => current.sessions.clear(),
        }
        discover(&mut c, b, current);
        assert_eq!(c.recover(action), Err(Issue::NotReady));
        assert!(c.take_requests().unwrap().is_empty());
        assert_eq!(c.launch(launch()), Err(Issue::Capacity));
        assert!(c.forget_recovery(action));
        assert!(c.recovery().is_none());
        assert!(!c.forget_recovery(action));
    }
}
#[test]
fn cancellation_distinguishes_unsubmitted_and_unknown_shared_work_and_keeps_expiry_cancel() {
    for kind in 0..4 {
        let (mut c, a) = boot();
        let action = c.launch(launch()).unwrap();
        if kind > 0 {
            let m = next(&mut c, rpc::LAUNCH);
            if kind == 1 {
                c.receive(a, busy(&m)).unwrap();
            }
            if kind == 3 {
                c.request_expired(a, id(&m)).unwrap();
            }
        }
        assert!(c.cancel(action));
        let r = c.take_result().unwrap();
        assert_eq!(r.result, Err(Failure::Canceled));
        assert_eq!(r.uncertain, kind > 0);
        assert_eq!(c.recovery().is_some(), kind > 0);
        let effects = c.take_requests().unwrap();
        assert_eq!(effects.len(), usize::from(kind >= 2));
        assert!(
            effects
                .into_iter()
                .all(|e| matches!(e.message, Message::Cancel { .. }))
        );
        assert!(c.take_retry().is_none());
    }
}
#[test]
fn pending_stop_uses_exact_polls_and_only_a_valid_final_exit_completes_it() {
    let (mut c, a) = boot();
    let action = c.stop(stop(true)).unwrap();
    let m = next(&mut c, rpc::STOP);
    c.receive(a, stopped(&m, rpc::StopOutcome::Pending))
        .unwrap();
    assert!(c.stop_pending());
    assert!(c.take_result().is_none());
    let stale = c.take_retry().unwrap();
    assert_eq!(stale.delay, std::time::Duration::from_millis(250));
    c.retry_ready(stale);
    let poll = next(&mut c, rpc::STOP);
    assert_eq!(params(&poll), params(&m));
    assert_ne!(id(&poll), id(&m));
    c.receive(a, busy(&poll)).unwrap();
    let timer = c.take_retry().unwrap();
    c.retry_ready(stale);
    assert!(c.is_retry_current(timer));
    c.retry_ready(timer);
    let poll = next(&mut c, rpc::STOP);
    let final_exit = rpc::StopOutcome::Stopped {
        terminal: 4,
        exit: cate_protocol::screen_rpc::ScreenExit {
            code: Some(0),
            signal: None,
        },
    };
    c.receive(a, stopped(&poll, final_exit.clone())).unwrap();
    let r = c.take_result().unwrap();
    assert_eq!(r.action, action);
    assert!(!r.uncertain);
    assert_eq!(r.result, Ok(Outcome::Stop(final_exit)));
    assert!(!c.stop_pending());
}
#[test]
fn retries_and_stop_polling_are_bounded_and_unknown_outcomes_remain_recoverable() {
    for kind in 0..3 {
        let (mut c, a) = boot();
        let action = if kind == 2 {
            c.stop(stop(true)).unwrap()
        } else {
            c.launch(launch()).unwrap()
        };
        let limit = [8, 3, 32][kind];
        let method = if kind == 2 { rpc::STOP } else { rpc::LAUNCH };
        let mut original = None;
        for attempt in 1..=limit {
            let m = next(&mut c, method);
            if let Some(p) = &original {
                assert_eq!(&params(&m), p);
            } else {
                original = Some(params(&m));
            }
            match kind {
                0 => c.receive(a, busy(&m)).unwrap(),
                1 => c.request_expired(a, id(&m)).unwrap(),
                _ => c
                    .receive(a, stopped(&m, rpc::StopOutcome::Pending))
                    .unwrap(),
            }
            if attempt < limit {
                advance(&mut c);
            }
        }
        let r = c.take_result().unwrap();
        assert_eq!(r.action, action);
        assert!(r.uncertain);
        assert!(c.recovery().is_some());
        assert_eq!(
            r.result,
            Err([
                Failure::Backpressure,
                Failure::DeadlineExceeded,
                Failure::PollingExhausted
            ][kind]
                .clone())
        );
        assert!(c.take_retry().is_none());
    }
}
#[test]
fn malformed_receipts_and_regressing_catalogs_fail_without_installing_false_success() {
    for kind in 0..5 {
        let (mut c, a) = boot();
        if kind < 3 {
            c.launch(launch()).unwrap();
            let m = next(&mut c, rpc::LAUNCH);
            let mut r = rpc::LaunchReply {
                session: launch().session,
                operation: 1,
                outcome: rpc::LaunchOutcome::Started { terminal: 4 },
            };
            match kind {
                0 => r.operation = 2,
                1 => r.session.generation = 2,
                _ => r.outcome = rpc::LaunchOutcome::Started { terminal: 0 },
            }
            assert_eq!(
                c.receive(a, reply(&m, rpc::Launch::reply(&r).unwrap())),
                Err(Issue::MalformedReply)
            );
        } else {
            c.stop(stop(kind == 4)).unwrap();
            let m = next(&mut c, rpc::STOP);
            c.receive(a, stopped(&m, rpc::StopOutcome::Pending))
                .map_or_else(
                    |e| assert_eq!(kind, 3, "{e}"),
                    |()| {
                        advance(&mut c);
                        let m = next(&mut c, rpc::STOP);
                        assert_eq!(
                            c.receive(a, stopped(&m, rpc::StopOutcome::NoProcess)),
                            Err(Issue::MalformedReply)
                        );
                    },
                );
        }
        c.connection_lost(a);
        assert!(c.take_result().unwrap().uncertain);
    }
    let (mut c, a) = boot();
    let mut current = catalog();
    current.sessions[0].stop_operation = 3;
    discover(&mut c, a, current.clone());
    c.refresh(current.epoch.clone()).unwrap();
    let m = next(&mut c, rpc::SESSIONS);
    current.sessions[0].stop_operation = 2;
    assert_eq!(
        c.receive(a, reply(&m, rpc::Sessions::reply(&current).unwrap())),
        Err(Issue::MalformedReply)
    );
    assert_eq!(c.catalog().unwrap().sessions[0].stop_operation, 3);
}
#[test]
fn typed_retirement_failure_preserves_execution_uncertainty_without_inventing_success() {
    for reason in [
        rpc::LaunchRejection::Untrusted,
        rpc::LaunchRejection::Gone,
        rpc::LaunchRejection::Internal,
    ] {
        let (mut c, a) = boot();
        c.launch(launch()).unwrap();
        let m = next(&mut c, rpc::LAUNCH);
        c.receive(a, launched(&m, rpc::LaunchOutcome::Rejected { reason }))
            .unwrap();
        let r = c.take_result().unwrap();
        assert_eq!(r.uncertain, reason != rpc::LaunchRejection::Untrusted);
        assert!(c.recovery().is_none());
        assert_eq!(
            r.result,
            Ok(Outcome::Launch(rpc::LaunchOutcome::Rejected { reason }))
        );
    }
}

fn shell_request() -> rpc::ShellLaunchRequest {
    let r = launch();
    rpc::ShellLaunchRequest {
        session: r.session,
        operation: r.operation,
        size: r.size,
        history_lines: r.history_lines,
        palette: r.palette,
    }
}
fn shell_reply(m: &Message) -> rpc::ShellLaunchReply {
    let r = rpc::Shell::decode_params(params(m)).unwrap();
    rpc::ShellLaunchReply {
        login_capture: None,
        resolution: rpc::ShellResolution {
            program: cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into()),
            source: rpc::ShellSource::Fallback { index: 0 },
            preferred_rejection: Some(rpc::ShellRejection::Missing),
        },
        launch: rpc::LaunchReply {
            session: r.session,
            operation: r.operation,
            outcome: rpc::LaunchOutcome::Started { terminal: 7 },
        },
    }
}
#[test]
fn shell_intent_retries_exactly_and_requires_explicit_scope_checked_recovery() {
    let (mut c, a) = boot();
    let action = c.launch_shell(shell_request()).unwrap();
    let first = next(&mut c, rpc::SHELL);
    c.receive(a, busy(&first)).unwrap();
    advance(&mut c);
    let retry = next(&mut c, rpc::SHELL);
    assert_eq!(params(&retry), params(&first));
    c.connection_lost(a);
    let result = c.take_result().unwrap();
    assert_eq!(result.action, action);
    assert!(result.uncertain);
    assert_eq!(c.recovery(), Some(action));
    let b = c.attach().unwrap();
    assert!(c.take_requests().unwrap().is_empty());
    assert_eq!(c.recover(action), Err(Issue::NotReady));
    let mut current = catalog();
    current.sessions[0].state = rpc::SessionState::Running;
    current.sessions[0].terminal = Some(7);
    current.sessions[0].launch_operation = 1;
    discover(&mut c, b, current);
    assert!(c.take_requests().unwrap().is_empty());
    c.recover(action).unwrap();
    let recovered = next(&mut c, rpc::SHELL);
    assert_eq!(params(&recovered), params(&first));
    let receipt = shell_reply(&recovered);
    c.receive(b, reply(&recovered, rpc::Shell::reply(&receipt).unwrap()))
        .unwrap();
    let result = c.take_result().unwrap();
    assert!(!result.uncertain);
    assert_eq!(
        result.result,
        Ok(Outcome::Shell {
            login_capture: receipt.login_capture,
            resolution: receipt.resolution,
            outcome: receipt.launch.outcome
        })
    );
    assert!(c.recovery().is_none());
}
#[test]
fn malformed_shell_resolution_or_generation_never_completes_a_client_launch() {
    for wrong_scope in [false, true] {
        let (mut c, a) = boot();
        let mut invalid = shell_request();
        invalid.operation = 2;
        assert_eq!(c.launch_shell(invalid), Err(Issue::NotReady));
        c.launch_shell(shell_request()).unwrap();
        let sent = next(&mut c, rpc::SHELL);
        let mut receipt = shell_reply(&sent);
        if wrong_scope {
            receipt.launch.session.generation += 1;
        } else {
            receipt.resolution.source = rpc::ShellSource::Fallback { index: 16 };
        }
        assert_eq!(
            c.receive(a, reply(&sent, rpc::Shell::reply(&receipt).unwrap())),
            Err(Issue::MalformedReply)
        );
        c.connection_lost(a);
        assert!(c.take_result().unwrap().uncertain);
    }
}

#[test]
fn shell_capture_summary_is_validated_and_preserved_on_the_shared_lifecycle_result() {
    let (mut c, a) = boot();
    c.launch_shell(shell_request()).unwrap();
    let sent = next(&mut c, rpc::SHELL);
    let mut response = shell_reply(&sent);
    response.login_capture = Some(rpc::LoginCaptureSummary {
        epoch: catalog().epoch,
        operation: 1,
        outcome: rpc::LoginCaptureOutcome::Captured { entries: 9 },
    });
    c.receive(a, reply(&sent, rpc::Shell::reply(&response).unwrap()))
        .unwrap();
    assert!(matches!(
        c.take_result().unwrap().result,
        Ok(Outcome::Shell {
            login_capture: Some(rpc::LoginCaptureSummary {
                outcome: rpc::LoginCaptureOutcome::Captured { entries: 9 },
                ..
            }),
            ..
        })
    ));
    let (mut c, a) = boot();
    c.launch_shell(shell_request()).unwrap();
    let sent = next(&mut c, rpc::SHELL);
    let mut response = shell_reply(&sent);
    response.login_capture = Some(rpc::LoginCaptureSummary {
        epoch: catalog().epoch,
        operation: 1,
        outcome: rpc::LoginCaptureOutcome::Pending,
    });
    assert_eq!(
        c.receive(a, reply(&sent, rpc::Shell::reply(&response).unwrap())),
        Err(Issue::MalformedReply)
    );
    c.connection_lost(a);
    assert!(c.take_result().unwrap().uncertain);
}

fn continuation() -> rpc::ContinueShellRequest {
    rpc::ContinueShellRequest {
        session: launch().session,
        operation: 1,
        source: cate_protocol::terminal_screen::Cursor {
            epoch: catalog().epoch,
            terminal: 7,
            revision: 3,
            viewport: 2,
        },
    }
}
fn continuation_catalog() -> rpc::SessionCatalog {
    let mut c = catalog();
    c.sessions[0].state = rpc::SessionState::Exited;
    c.sessions[0].terminal = Some(7);
    c.sessions[0].launch_operation = 1;
    c.sessions[0].can_continue = true;
    c
}
fn continued(message: &Message, terminal: u64) -> Message {
    reply(
        message,
        rpc::ContinueShell::reply(&rpc::ContinueShellReply {
            request: rpc::ContinueShell::decode_params(params(message)).unwrap(),
            resolution: rpc::ShellResolution {
                program: cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into()),
                source: rpc::ShellSource::Preferred,
                preferred_rejection: None,
            },
            outcome: rpc::LaunchOutcome::Started { terminal },
        })
        .unwrap(),
    )
}

#[test]
fn agent_resume_retries_the_exact_observation_and_accepts_passive_continuation() {
    let (mut client, attachment) = boot();
    let previous = continuation();
    let request = rpc::ResumeAgentRequest {
        session: previous.session,
        operation: previous.operation,
        source: previous.source,
    };
    let mut eligible = continuation_catalog();
    discover(&mut client, attachment, eligible.clone());
    assert_eq!(client.resume_agent(request.clone()), Err(Issue::NotReady));
    eligible.sessions[0].can_resume_agent = true;
    discover(&mut client, attachment, eligible.clone());
    let action = client.resume_agent(request.clone()).unwrap();
    let sent = next(&mut client, rpc::RESUME_AGENT);
    client.receive(attachment, busy(&sent)).unwrap();
    advance(&mut client);
    let retry = next(&mut client, rpc::RESUME_AGENT);
    assert_eq!(params(&sent), params(&retry));

    let mut running = eligible.clone();
    let session = &mut running.sessions[0];
    session.can_resume_agent = false;
    session.can_continue = false;
    session.state = rpc::SessionState::Running;
    session.continue_operation = 1;
    session.terminal = Some(8);

    client.connection_lost(attachment);
    assert!(client.take_result().unwrap().uncertain);
    let attachment = client.attach().unwrap();
    assert!(client.take_requests().unwrap().is_empty());
    discover(&mut client, attachment, running.clone());
    assert!(client.take_requests().unwrap().is_empty());
    client.recover(action).unwrap();
    let recovered = next(&mut client, rpc::RESUME_AGENT);
    assert_eq!(params(&sent), params(&recovered));
    let receipt = rpc::ResumeAgentReply {
        request: request.clone(),
        outcome: rpc::LaunchOutcome::Started { terminal: 8 },
    };
    client
        .receive(
            attachment,
            reply(&recovered, rpc::ResumeAgent::reply(&receipt).unwrap()),
        )
        .unwrap();
    let result = client.take_result().unwrap();
    assert_eq!(result.action, action);
    assert!(!result.uncertain);
    assert_eq!(result.result, Ok(Outcome::ResumeAgent(receipt)));

    let (mut observer, attached) = boot();
    discover(&mut observer, attached, eligible.clone());
    discover(&mut observer, attached, running.clone());
    assert_eq!(observer.catalog(), Some(&running));
    assert_eq!(observer.resume_agent(request), Err(Issue::NotReady));

    let (mut observer, attached) = boot();
    discover(&mut observer, attached, eligible);
    running.sessions[0].continue_operation = 0;
    observer.refresh(running.epoch.clone()).unwrap();
    let listing = next(&mut observer, rpc::SESSIONS);
    assert_eq!(
        observer.receive(
            attached,
            reply(&listing, rpc::Sessions::reply(&running).unwrap())
        ),
        Err(Issue::MalformedReply)
    );
}

#[test]
fn continuation_uses_exact_bounded_retries_and_requires_exited_command_eligibility() {
    let (mut c, a) = boot();
    assert_eq!(c.continue_shell(continuation()), Err(Issue::NotReady));
    discover(&mut c, a, continuation_catalog());
    let action = c.continue_shell(continuation()).unwrap();
    let first = next(&mut c, rpc::CONTINUE_SHELL);
    c.receive(a, busy(&first)).unwrap();
    advance(&mut c);
    let retried = next(&mut c, rpc::CONTINUE_SHELL);
    assert_eq!(params(&retried), params(&first));
    c.receive(a, continued(&retried, 8)).unwrap();
    let result = c.take_result().unwrap();
    assert_eq!(result.action, action);
    assert!(!result.uncertain);
    assert!(
        matches!(result.result, Ok(Outcome::ContinueShell(r)) if r.outcome == rpc::LaunchOutcome::Started { terminal: 8 })
    );
}
#[test]
fn continuation_recovery_is_explicit_and_rejects_aliasing_the_old_resource() {
    let (mut c, a) = boot();
    discover(&mut c, a, continuation_catalog());
    let action = c.continue_shell(continuation()).unwrap();
    let first = next(&mut c, rpc::CONTINUE_SHELL);
    c.connection_lost(a);
    assert!(c.take_result().unwrap().uncertain);
    let attached = c.attach().unwrap();
    assert!(c.take_requests().unwrap().is_empty());
    let mut current = continuation_catalog();
    current.sessions[0].continue_operation = 1;
    current.sessions[0].can_continue = false;
    current.sessions[0].state = rpc::SessionState::Running;
    current.sessions[0].terminal = Some(8);
    discover(&mut c, attached, current);
    c.recover(action).unwrap();
    let recovered = next(&mut c, rpc::CONTINUE_SHELL);
    assert_eq!(params(&recovered), params(&first));
    assert_eq!(
        c.receive(attached, continued(&recovered, 7)),
        Err(Issue::MalformedReply)
    );
    assert!(c.take_result().is_none());
}
