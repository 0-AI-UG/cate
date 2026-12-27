use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Shell,
    ResumeAgent,
}

pub(super) struct Record {
    request: rpc::ContinueShellRequest,
    kind: Kind,
    reply: Option<Completion>,
    previous_operation: u64,
}

#[derive(Clone)]
struct Completion {
    resolution: Option<rpc::ShellResolution>,
    outcome: rpc::LaunchOutcome,
}
pub(super) fn pending(slot: &Slot) -> bool {
    slot.continuation
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .is_some_and(|r| r.reply.is_none())
}
pub(super) fn head(slot: &Slot) -> u64 {
    slot.continuation
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map_or(0, |r| {
            if r.reply.is_some() {
                r.request.operation
            } else {
                r.previous_operation
            }
        })
}
pub(super) fn eligible(slot: &Slot) -> bool {
    let command = slot
        .launch
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map_or(slot.restored_command, |r| {
            !matches!(r.kind, super::LaunchKind::Shell)
                && r.reply.as_ref().is_some_and(|reply| {
                    matches!(reply.outcome, rpc::LaunchOutcome::Started { .. })
                })
        });
    let resumed = slot
        .continuation
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .is_some_and(|r| {
            r.kind == Kind::ResumeAgent
                && r.reply.as_ref().is_some_and(|reply| {
                    matches!(reply.outcome, rpc::LaunchOutcome::Started { .. })
                })
        });
    (command || resumed)
        && !slot
            .continuation
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|r| {
                r.reply.as_ref().is_none_or(|reply| {
                    r.kind == Kind::Shell
                        && matches!(reply.outcome, rpc::LaunchOutcome::Started { .. })
                })
            })
}
/// Whether the last start of a shell in place of the command was refused.
pub(super) fn refused(slot: &Slot) -> bool {
    slot.continuation
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .is_some_and(|r| {
            r.kind == Kind::Shell
                && r.reply.as_ref().is_some_and(|reply| {
                    matches!(reply.outcome, rpc::LaunchOutcome::Rejected { .. })
                })
        })
}
struct Job {
    slot: Arc<Slot>,
    request: rpc::ContinueShellRequest,
    resolution: Option<rpc::ShellResolution>,
    previous: Option<Record>,
    committed: bool,
}
impl Job {
    fn complete(mut self, result: Result<TrustedProcess, TrustedProcessError>) -> Completion {
        use rpc::{LaunchOutcome as O, LaunchRejection as R};
        let mut status = self.slot.status.lock().unwrap_or_else(|p| p.into_inner());
        let outcome = match result {
            Ok(process) if self.slot.open.load(Ordering::Acquire) => {
                if self.slot.stop_requested.load(Ordering::Acquire) {
                    process.request_stop();
                }
                let terminal = process.id().number();
                self.slot.transfer_screen(&process);
                *status = Status::Resource(process);
                O::Started { terminal }
            }
            Ok(_) => O::Rejected { reason: R::Gone },
            Err(e) => O::Rejected {
                reason: match e {
                    TrustedProcessError::StaleScreen => R::Stale,
                    TrustedProcessError::Untrusted
                    | TrustedProcessError::RootChanged
                    | TrustedProcessError::Trust(TrustError::Storage) => R::Untrusted,
                    TrustedProcessError::Capacity => R::Capacity,
                    TrustedProcessError::InvalidCommand => R::InvalidCommand,
                    TrustedProcessError::Closing
                    | TrustedProcessError::Unknown
                    | TrustedProcessError::Trust(TrustError::Stopped) => R::Gone,
                    _ => R::Internal,
                },
            },
        };
        let reply = Completion {
            resolution: self.resolution.clone(),
            outcome,
        };
        let mut receipt = self
            .slot
            .continuation
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        receipt.as_mut().expect("owned continuation receipt").reply = Some(reply.clone());
        self.committed = true;
        reply
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if !self.committed {
            let mut receipt = self
                .slot
                .continuation
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if receipt
                .as_ref()
                .is_some_and(|r| r.request == self.request && r.reply.is_none())
            {
                *receipt = self.previous.take();
            }
        }
    }
}
impl TerminalSessions {
    pub(crate) async fn continue_shell(
        &self,
        request: rpc::ContinueShellRequest,
    ) -> Result<rpc::ContinueShellReply, TerminalSessionError> {
        self.continue_shell_ready(request, None).await
    }
    pub(crate) async fn continue_shell_ready(
        &self,
        request: rpc::ContinueShellRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<rpc::ContinueShellReply, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state)?;
            if state
                .sessions
                .get(&request.session.panel)
                .is_none_or(|s| s.id != request.session)
            {
                return Err(TerminalSessionError::Stale);
            }
        }
        self.wait_shell_ready(
            &request.session.epoch,
            authorized_by.clone(),
            cate_protocol::external_api::TERMINAL_CONTINUE,
        )
        .await?;
        self.continue_shell_authorized(request, authorized_by).await
    }
    pub(crate) async fn continue_shell_authorized(
        &self,
        request: rpc::ContinueShellRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<rpc::ContinueShellReply, TerminalSessionError> {
        let reply = self
            .continue_authorized(request.clone(), Kind::Shell, authorized_by)
            .await?;
        Ok(rpc::ContinueShellReply {
            request,
            resolution: reply
                .resolution
                .expect("shell continuation has a resolution"),
            outcome: reply.outcome,
        })
    }

    pub(crate) async fn resume_agent(
        &self,
        request: rpc::ResumeAgentRequest,
    ) -> Result<rpc::ResumeAgentReply, TerminalSessionError> {
        let target = rpc::ContinueShellRequest {
            session: request.session.clone(),
            operation: request.operation,
            source: request.source.clone(),
        };
        let reply = self
            .continue_authorized(target, Kind::ResumeAgent, None)
            .await?;
        Ok(rpc::ResumeAgentReply {
            request,
            outcome: reply.outcome,
        })
    }

    /// Resumes the agent of a terminal that Undo brought back.
    pub(super) async fn resume_agent_from(
        &self,
        request: rpc::ContinueShellRequest,
    ) -> Result<rpc::LaunchOutcome, TerminalSessionError> {
        let reply = self
            .continue_authorized(request, Kind::ResumeAgent, None)
            .await?;
        Ok(reply.outcome)
    }

    async fn continue_authorized(
        &self,
        request: rpc::ContinueShellRequest,
        kind: Kind,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<Completion, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        let (trust, spec, agent, job) = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state)?.clone();
            let slot = state
                .sessions
                .get(&request.session.panel)
                .filter(|s| s.id == request.session)
                .cloned()
                .ok_or(TerminalSessionError::Stale)?;
            let status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
            {
                let receipt = slot.continuation.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(last) = receipt.as_ref() {
                    if last.request.operation == request.operation {
                        if last.request != request || last.kind != kind {
                            return Err(TerminalSessionError::Conflict);
                        }
                        return last.reply.clone().ok_or(TerminalSessionError::Busy);
                    }
                    if last.reply.is_none() {
                        return Err(TerminalSessionError::Busy);
                    }
                }
                if receipt
                    .as_ref()
                    .map_or(Some(1), |r| r.request.operation.checked_add(1))
                    != Some(request.operation)
                {
                    return Err(TerminalSessionError::Conflict);
                }
            }
            if state.busy {
                return Err(TerminalSessionError::Busy);
            }
            if slot.stop_requested.load(Ordering::Acquire)
                || (kind == Kind::Shell && !eligible(&slot))
            {
                return Err(TerminalSessionError::Conflict);
            }
            let Status::Resource(process) = &*status else {
                return Err(TerminalSessionError::NotReady);
            };
            if process.id().number() != request.source.terminal {
                return Err(TerminalSessionError::Conflict);
            }
            if trust
                .cached_terminal_finished(process.id())
                .map_err(|_| TerminalSessionError::Busy)?
                != Some(true)
            {
                return Err(TerminalSessionError::NotReady);
            }
            let (spec, resolution, agent) = match kind {
                Kind::Shell => {
                    if state
                        .login
                        .as_ref()
                        .is_some_and(login::CaptureRecord::pending)
                    {
                        return Err(TerminalSessionError::Busy);
                    }
                    let shell = state
                        .shell
                        .clone()
                        .ok_or(TerminalSessionError::ShellUnavailable)?;
                    let spec = shell
                        .process_spec()
                        .map_err(|_| TerminalSessionError::InvalidCommand)?;
                    state.shell_sealed = true;
                    (spec, Some(shell.resolution), None)
                }
                Kind::ResumeAgent => {
                    let provider = trust
                        .cached_terminal_resume_provider(process.id())
                        .map_err(|_| TerminalSessionError::Busy)?
                        .ok_or(TerminalSessionError::Conflict)?;
                    let profile = state
                        .agent_profiles()
                        .and_then(|profiles| profiles.get(&provider))
                        .ok_or(TerminalSessionError::NotReady)?;
                    let spec = TrustedProcessSpec {
                        program: profile.executable.clone(),
                        args: Vec::new(),
                        environment: profile
                            .environment
                            .iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                    };
                    (spec, None, Some((provider, profile.hook_bridge.clone())))
                }
            };
            let mut receipt = slot.continuation.lock().unwrap_or_else(|p| p.into_inner());
            let previous = receipt.take();
            *receipt = Some(Record {
                request: request.clone(),
                kind,
                reply: None,
                previous_operation: previous.as_ref().map_or(0, |r| r.request.operation),
            });
            drop(receipt);
            drop(status);
            (
                trust,
                spec,
                agent,
                Job {
                    slot,
                    request: request.clone(),
                    resolution,
                    previous,
                    committed: false,
                },
            )
        };
        let caller = if matches!(kind, Kind::ResumeAgent | Kind::Shell) {
            self.durable_caller(&job.slot, false).await
        } else {
            job.slot.caller()
        };
        let worktree = self.bind_launch_worktree(&job.slot).await?;
        let scope = crate::workspace::TerminalLaunchScope {
            open: job.slot.launch_open.clone(),
            caller: Some(caller),
            authorized_by,
            worktree,
        };
        let complete = move |result| job.complete(result);
        let result = match agent {
            None => {
                trust
                    .continue_terminal_owned(spec, request.source, scope, complete)
                    .await
            }
            Some((provider, hook_bridge)) => {
                trust
                    .resume_agent_terminal_owned(
                        spec,
                        request.source,
                        scope,
                        provider,
                        hook_bridge,
                        complete,
                    )
                    .await
            }
        };
        result.map_err(|e| match e {
            TrustedProcessError::Trust(TrustError::Capacity) => TerminalSessionError::Busy,
            e => TerminalSessionError::Native(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_sessions::tests::{doc, options, run};
    use cate_model::{Change, Document};
    use cate_protocol::trust_rpc::TrustChange;
    use std::{path::Path, time::Duration};
    #[test]
    fn continuation_owned_completion_survives_cancellation_and_stop_or_retirement_fences() {
        run(async {
            for retire in [false, true] {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                    .open_trust(crate::workspace::SettingsView::defaults())
                    .await
                    .unwrap();
                let trust = owner.handle();
                trust
                    .change(TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                let shell = crate::TerminalShellProfile {
                    preferred: Some(crate::ShellCandidate {
                        program: "/bin/sh".into(),
                        args: vec!["-c".into(), "exec /bin/cat".into()],
                    }),
                    fallbacks: vec![],
                    home: fixture.root().to_owned(),
                    terminal_type: "xterm-256color".into(),
                    environment: BTreeMap::new(),
                }
                .resolve()
                .unwrap();
                let sessions = TerminalSessions::with_shell(Some(shell.clone()));
                let before = doc();
                sessions.bind(trust.clone(), &before);
                let info = sessions.snapshot().unwrap().remove(0);
                let launched = sessions
                    .launch(rpc::LaunchRequest {
                        session: info.id.clone(),
                        operation: 1,
                        program: cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into()),
                        args: vec!["-c".into(), "printf COMMAND".into()],
                        environment: BTreeMap::new(),
                        size: cate_protocol::terminal_screen::Size {
                            rows: 4,
                            cols: 20,
                            pixel_width: 0,
                            pixel_height: 0,
                        },
                        history_lines: 10,
                        palette: options().palette,
                    })
                    .await
                    .unwrap();
                assert!(matches!(
                    launched.outcome,
                    rpc::LaunchOutcome::Started { .. }
                ));
                let slot = sessions.0.lock().unwrap().sessions[&info.id.panel].clone();
                let process = match &*slot.status.lock().unwrap() {
                    Status::Resource(p) => p.id(),
                    _ => panic!("resource"),
                };
                loop {
                    trust.reap_processes().await.unwrap();
                    if trust.cached_terminal_finished(process).unwrap() == Some(true) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let source = trust.terminal_frame(process).await.unwrap().cursor;
                let request = rpc::ContinueShellRequest {
                    session: info.id.clone(),
                    operation: 1,
                    source: source.clone(),
                };
                *slot.continuation.lock().unwrap() = Some(Record {
                    request: request.clone(),
                    kind: Kind::Shell,
                    reply: None,
                    previous_operation: 0,
                });
                let job = Job {
                    slot: slot.clone(),
                    request: request.clone(),
                    resolution: Some(shell.resolution.clone()),
                    previous: None,
                    committed: false,
                };
                let scope = crate::workspace::TerminalLaunchScope {
                    open: slot.launch_open.clone(),
                    caller: Some(slot.caller()),
                    authorized_by: None,
                    worktree: None,
                };
                let (entered, entry) = std::sync::mpsc::channel();
                let (release, released) = std::sync::mpsc::channel();
                let worker = trust.clone();
                let observer = tokio::spawn(async move {
                    worker
                        .continue_terminal_owned(
                            shell.process_spec().unwrap(),
                            source,
                            scope,
                            move |result| {
                                entered.send(()).unwrap();
                                released.recv_timeout(Duration::from_secs(10)).unwrap();
                                job.complete(result)
                            },
                        )
                        .await
                });
                tokio::task::spawn_blocking(move || {
                    entry.recv_timeout(Duration::from_secs(10)).unwrap()
                })
                .await
                .unwrap();
                observer.abort();
                assert!(matches!(observer.await, Err(error) if error.is_cancelled()));
                assert_eq!(
                    sessions.snapshot().unwrap()[0].state,
                    rpc::SessionState::Continuing
                );
                assert!(matches!(
                    sessions.continue_shell(request.clone()).await,
                    Err(TerminalSessionError::Busy)
                ));
                let after = Document::default();
                let removed = std::collections::BTreeSet::from([info.id.panel.clone()]);
                let empty = Default::default();
                let change = Change {
                    before: &before,
                    after: &after,
                    removed: &removed,
                    replaced: &empty,
                    discard: &Default::default(),
                };
                assert!(matches!(
                    sessions.prepare(change),
                    Err(cate_model::DocumentError::GuardRejected)
                ));
                let stop = rpc::StopRequest {
                    session: info.id,
                    operation: 1,
                    discard: true,
                };
                if retire {
                    sessions
                        .prepare(Change {
                            discard: &removed
                                .iter()
                                .map(|id| (id.clone(), cate_model::Discard::Anything))
                                .collect(),
                            ..change
                        })
                        .unwrap()
                        .commit();
                } else {
                    assert_eq!(
                        sessions
                            .stop_with(stop.clone(), |_| panic!(
                                "pending continuation must not inspect retired resource"
                            ))
                            .unwrap()
                            .outcome,
                        rpc::StopOutcome::Pending
                    );
                }
                release.send(()).unwrap();
                let reply = loop {
                    if let Some(reply) = slot
                        .continuation
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|r| r.reply.clone())
                    {
                        break reply;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                };
                if retire {
                    assert_eq!(
                        reply.outcome,
                        rpc::LaunchOutcome::Rejected {
                            reason: rpc::LaunchRejection::Gone
                        }
                    );
                } else {
                    assert!(matches!(reply.outcome, rpc::LaunchOutcome::Started { .. }));
                    loop {
                        match trust.reap_processes().await {
                            Ok(()) | Err(TrustError::Capacity) => {}
                            other => panic!("reap: {other:?}"),
                        }
                        match sessions.stop(stop.clone()) {
                            Ok(reply)
                                if matches!(reply.outcome, rpc::StopOutcome::Stopped { .. }) =>
                            {
                                break;
                            }
                            Ok(reply) => assert_eq!(reply.outcome, rpc::StopOutcome::Pending),
                            Err(TerminalSessionError::Busy) => {}
                            other => panic!("stop: {other:?}"),
                        }
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                }
                sessions.shutdown();
                loop {
                    match trust.reap_processes().await {
                        Ok(()) | Err(TrustError::Capacity) => {}
                        other => panic!("reap: {other:?}"),
                    }
                    if trust.tracked_processes().unwrap() == 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                owner.shutdown().await.unwrap();
            }
        });
    }
    #[test]
    fn caller_continuation_reauthorizes_on_native_spawn_without_rpc_admission() {
        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            let settings = crate::workspace::MachineSettings::open(
                endpoint.paths().directory(),
                endpoint.epoch().clone(),
            )
            .await
            .unwrap();
            let owner = endpoint.open_trust(settings.view()).await.unwrap();
            let trust = owner.handle();
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let marker = fixture.root().join("must-not-spawn");
            let shell = crate::TerminalShellProfile {
                preferred: Some(crate::ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![
                        "-c".into(),
                        "printf forbidden > \"$1\"; exec /bin/cat".into(),
                        "fixture".into(),
                        marker.to_str().unwrap().into(),
                    ],
                }),
                fallbacks: vec![],
                home: fixture.root().to_owned(),
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            }
            .resolve()
            .unwrap();
            let sessions = TerminalSessions::with_shell(Some(shell));
            sessions.bind(trust.clone(), &doc());
            let id = sessions.snapshot().unwrap().remove(0).id;
            sessions
                .launch(rpc::LaunchRequest {
                    session: id.clone(),
                    operation: 1,
                    program: cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into()),
                    args: vec!["-c".into(), "printf COMMAND".into()],
                    environment: BTreeMap::new(),
                    size: cate_protocol::terminal_screen::Size {
                        rows: 4,
                        cols: 20,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 10,
                    palette: options().palette,
                })
                .await
                .unwrap();
            let slot = sessions.0.lock().unwrap().sessions[&id.panel].clone();
            let process = match &*slot.status.lock().unwrap() {
                Status::Resource(p) => p.id(),
                _ => panic!("resource"),
            };
            loop {
                trust.reap_processes().await.unwrap();
                if trust.cached_terminal_finished(process).unwrap() == Some(true) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let frame = trust.terminal_frame(process).await.unwrap();
            for (operation, control) in [(1, false), (2, true)] {
                let mut changed = settings.view().cli_policy();
                changed.enabled = control;
                settings.set_cli_policy(&changed).await;
                let reply = sessions
                    .continue_shell_authorized(
                        rpc::ContinueShellRequest {
                            session: id.clone(),
                            operation,
                            source: frame.cursor.clone(),
                        },
                        Some(cate_protocol::CallerToken::new(&"0".repeat(32), [7; 32]).unwrap()),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    reply.outcome,
                    rpc::LaunchOutcome::Rejected {
                        reason: if control {
                            rpc::LaunchRejection::Gone
                        } else {
                            rpc::LaunchRejection::Untrusted
                        }
                    }
                );
                assert!(!marker.exists());
                assert_eq!(trust.terminal_frame(process).await.unwrap(), frame);
            }
            sessions.shutdown();
            owner.shutdown().await.unwrap();
        });
    }
}
