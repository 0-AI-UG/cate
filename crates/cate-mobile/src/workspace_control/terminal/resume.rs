use cate_client::{
    SessionActionId, SessionActionOutcome, SessionActionResult, SessionAttachment,
    SessionConnection, SessionRetry,
};
use cate_protocol::{
    Message, Reply,
    terminal_rpc::{
        ContinueShellRequest, LaunchOutcome, ResumeAgentRequest, SessionId, SessionInfo,
        SessionState,
    },
    terminal_screen::Cursor,
};
use std::io;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileTerminalResumeState {
    Pending,
    Rejected,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Continuation {
    Agent,
    Shell,
}

enum Phase {
    Discovering,
    Ready,
    Pending(SessionActionId),
    Recovery {
        action: SessionActionId,
        operation: u64,
    },
    Verifying {
        terminal: u64,
        operation: u64,
    },
    Unavailable,
}

struct Scope {
    selection: u64,
    session: SessionId,
    terminal: u64,
    phase: Phase,
    failure: Option<MobileTerminalResumeState>,
    action: Option<Continuation>,
    source: Option<Cursor>,
}

#[derive(Default)]
pub(super) struct MobileTerminalResume {
    connection: SessionConnection,
    attachment: Option<SessionAttachment>,
    scope: Option<Scope>,
    pending: Option<(u64, u64)>,
    cancellation: bool,
    retry: Option<(SessionRetry, Instant)>,
}

impl MobileTerminalResume {
    pub(super) fn attach(&mut self) -> io::Result<()> {
        self.attachment = Some(self.connection.attach().map_err(io::Error::other)?);
        Ok(())
    }

    pub(super) fn connection_lost(&mut self) {
        self.retire();
        if let Some(attachment) = self.attachment.take() {
            self.connection.connection_lost(attachment);
        }
        self.pending = None;
        self.cancellation = false;
    }

    pub(super) fn retire(&mut self) {
        match self.scope.take().map(|scope| scope.phase) {
            Some(Phase::Pending(action)) if self.connection.cancel(action) => {
                self.pending = None;
                self.cancellation = true;
                self.connection.take_result();
                self.connection.forget_recovery(action);
            }
            Some(Phase::Recovery { action, .. }) => {
                self.connection.forget_recovery(action);
            }
            _ => {}
        }
        self.retry = None;
    }

    pub(super) fn observe(&mut self, selection: u64, session: &SessionId, terminal: u64) {
        if self.scope.as_ref().is_some_and(|scope| {
            scope.selection == selection && &scope.session == session && scope.terminal == terminal
        }) {
            return;
        }
        self.retire();
        let ready = self.connection.refresh(session.epoch.clone()).is_ok();
        self.scope = Some(Scope {
            selection,
            session: session.clone(),
            terminal,
            phase: if ready {
                Phase::Discovering
            } else {
                Phase::Unavailable
            },
            failure: None,
            action: None,
            source: None,
        });
    }

    pub(super) fn pending(&self, selection: u64) -> bool {
        self.scope.as_ref().is_some_and(|scope| {
            scope.selection == selection
                && matches!(scope.phase, Phase::Pending(_) | Phase::Verifying { .. })
        })
    }

    pub(super) fn status(
        &self,
        selection: u64,
        action: Continuation,
    ) -> Option<MobileTerminalResumeState> {
        let scope = self
            .scope
            .as_ref()
            .filter(|scope| scope.selection == selection && scope.action == Some(action))?;
        if self.pending(selection) {
            Some(MobileTerminalResumeState::Pending)
        } else {
            scope.failure
        }
    }

    fn request(
        &self,
        selection: u64,
        cursor: &Cursor,
        action: Continuation,
    ) -> Option<ContinueShellRequest> {
        let scope = self.scope.as_ref().filter(|scope| {
            scope.selection == selection
                && matches!(scope.phase, Phase::Ready)
                && scope.session.epoch == cursor.epoch
                && scope.terminal == cursor.terminal
                && (action != Continuation::Shell || cursor.viewport == 0)
        })?;
        let info = self.connection.catalog()?.sessions.iter().find(|info| {
            matches_exit(info, scope)
                && match action {
                    Continuation::Agent => info.can_resume_agent,
                    Continuation::Shell => info.can_continue,
                }
        })?;
        Some(ContinueShellRequest {
            session: scope.session.clone(),
            operation: info.continue_operation.checked_add(1)?,
            source: cursor.clone(),
        })
    }

    fn shell_recovery(&self, selection: u64, cursor: &Cursor) -> Option<SessionActionId> {
        let scope = self.scope.as_ref().filter(|scope| {
            scope.selection == selection && scope.source.as_ref() == Some(cursor)
        })?;
        let Phase::Recovery { action, operation } = scope.phase else {
            return None;
        };
        let info = self
            .connection
            .catalog()?
            .sessions
            .iter()
            .find(|info| info.id == scope.session)?;
        (self.connection.recovery() == Some(action)
            && (info.continue_operation == operation
                || info.continue_operation.checked_add(1) == Some(operation)))
        .then_some(action)
    }

    pub(super) fn can_continue(
        &self,
        selection: u64,
        cursor: &Cursor,
        action: Continuation,
    ) -> bool {
        self.request(selection, cursor, action).is_some()
            || (action == Continuation::Shell && self.shell_recovery(selection, cursor).is_some())
    }

    pub(super) fn submit(&mut self, selection: u64, cursor: &Cursor, kind: Continuation) -> bool {
        if kind == Continuation::Shell
            && let Some(action) = self.shell_recovery(selection, cursor)
        {
            if self.connection.recover(action).is_err() {
                return false;
            }
            let scope = self.scope.as_mut().expect("scoped shell recovery");
            scope.phase = Phase::Pending(action);
            scope.failure = None;
            return true;
        }
        let Some(request) = self.request(selection, cursor, kind) else {
            return false;
        };
        let action = match kind {
            Continuation::Agent => self.connection.resume_agent(ResumeAgentRequest {
                session: request.session,
                operation: request.operation,
                source: request.source,
            }),
            Continuation::Shell => self.connection.continue_shell(request),
        };
        let Ok(action) = action else {
            return false;
        };
        let scope = self.scope.as_mut().expect("scoped continuation action");
        scope.phase = Phase::Pending(action);
        scope.failure = None;
        scope.action = Some(kind);
        scope.source = Some(cursor.clone());
        true
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        if self.scope.is_none() && !self.cancellation {
            return Vec::new();
        }
        self.cancellation = false;
        match self.connection.take_requests() {
            Ok(outbound) => outbound
                .into_iter()
                .filter_map(|outbound| {
                    if let Message::Request { id, .. } = &outbound.message {
                        self.pending = Some((*id, self.scope.as_ref()?.selection));
                    }
                    Some(outbound.message)
                })
                .collect(),
            Err(_) => {
                self.fail();
                Vec::new()
            }
        }
    }

    pub(super) fn receive(&mut self, message: Message) -> Option<(u64, SessionId, u64)> {
        let attachment = self.attachment?;
        let Message::Response { id, ref reply } = message else {
            return None;
        };
        let (pending, selection) = self.pending?;
        if id != pending {
            return None;
        }
        self.pending = None;
        let succeeded = matches!(reply, Reply::Ok(_));
        if self.connection.receive(attachment, message).is_err() {
            self.fail();
            return None;
        }
        let scope = self.scope.as_mut()?;
        if scope.selection != selection {
            if matches!(scope.phase, Phase::Discovering)
                && self
                    .connection
                    .refresh(scope.session.epoch.clone())
                    .is_err()
            {
                scope.phase = Phase::Unavailable;
            }
            return None;
        }
        if let Phase::Pending(action) = scope.phase {
            let result = self.connection.take_result()?;
            if result.action != action || result.session != scope.session {
                self.fail();
                return None;
            }
            if self.retain_shell_recovery(&result) {
                return None;
            }
            self.connection.forget_recovery(action);
            let scope = self.scope.as_mut()?;
            let outcome = match (scope.action, result.result) {
                (Some(Continuation::Agent), Ok(SessionActionOutcome::ResumeAgent(reply))) => {
                    Some(reply.outcome)
                }
                (Some(Continuation::Shell), Ok(SessionActionOutcome::ContinueShell(reply))) => {
                    Some(reply.outcome)
                }
                _ => None,
            };
            match outcome {
                Some(LaunchOutcome::Started { terminal }) => {
                    scope.phase = Phase::Verifying {
                        terminal,
                        operation: result.operation,
                    };
                    if self
                        .connection
                        .refresh(scope.session.epoch.clone())
                        .is_err()
                    {
                        self.fail();
                    }
                }
                _ if result.uncertain => self.fail(),
                _ => {
                    scope.failure = Some(MobileTerminalResumeState::Rejected);
                    scope.phase = if self.connection.refresh(scope.session.epoch.clone()).is_ok() {
                        Phase::Discovering
                    } else {
                        Phase::Unavailable
                    };
                }
            }
            return None;
        }
        if self.connection.discovery_issue().is_some() {
            self.fail();
        } else if succeeded {
            let info = self
                .connection
                .catalog()?
                .sessions
                .iter()
                .find(|info| info.id == scope.session);
            match scope.phase {
                Phase::Discovering => {
                    scope.phase = if info.is_some_and(|info| {
                        matches_exit(info, scope) && (info.can_resume_agent || info.can_continue)
                    }) {
                        Phase::Ready
                    } else {
                        Phase::Unavailable
                    };
                }
                Phase::Verifying {
                    terminal,
                    operation,
                } => {
                    if info.is_some_and(|info| {
                        info.terminal == Some(terminal)
                            && info.continue_operation == operation
                            && matches!(info.state, SessionState::Running | SessionState::Exited)
                    }) {
                        return Some((selection, scope.session.clone(), terminal));
                    }
                    self.fail();
                }
                _ => {}
            }
        }
        None
    }

    fn retain_shell_recovery(&mut self, result: &SessionActionResult) -> bool {
        let Some(scope) = &mut self.scope else {
            return false;
        };
        if !result.uncertain
            || scope.action != Some(Continuation::Shell)
            || scope.session != result.session
            || !matches!(scope.phase, Phase::Pending(action) if action == result.action)
            || self.connection.recovery() != Some(result.action)
            || self
                .connection
                .refresh(scope.session.epoch.clone())
                .is_err()
        {
            return false;
        }
        scope.phase = Phase::Recovery {
            action: result.action,
            operation: result.operation,
        };
        scope.failure = Some(MobileTerminalResumeState::Unknown);
        true
    }

    fn fail(&mut self) {
        if let Some(scope) = &mut self.scope {
            if let Phase::Pending(action) = scope.phase {
                if self.connection.cancel(action) {
                    self.pending = None;
                    self.cancellation = true;
                }
                self.connection.take_result();
                self.connection.forget_recovery(action);
            }
            if let Phase::Recovery { action, .. } = scope.phase {
                self.connection.forget_recovery(action);
            }
            if matches!(scope.phase, Phase::Pending(_) | Phase::Verifying { .. }) {
                scope.failure = Some(MobileTerminalResumeState::Unknown);
            }
            scope.phase = Phase::Unavailable;
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        let Some(attachment) = self.attachment else {
            return;
        };
        if self.pending.is_none_or(|(pending, _)| pending != id) {
            return;
        }
        self.pending = None;
        self.cancellation = true;
        if self.connection.request_expired(attachment, id).is_err()
            || self.connection.discovery_issue().is_some()
        {
            self.fail();
        }
        if let Some(result) = self.connection.take_result()
            && !self.retain_shell_recovery(&result)
        {
            self.connection.forget_recovery(result.action);
            self.fail();
        }
    }

    pub(super) fn retry_at(&mut self, now: Instant) -> Option<Instant> {
        self.scope.as_ref()?;
        if let Some((retry, at)) = self.retry
            && (!self.connection.is_retry_current(retry) || at <= now)
        {
            self.connection.retry_ready(retry);
            self.retry = None;
        }
        if self.retry.is_none() {
            self.retry = self
                .connection
                .take_retry()
                .map(|retry| (retry, now + retry.delay));
        }
        self.retry.map(|(_, at)| at)
    }
}

fn matches_exit(info: &SessionInfo, scope: &Scope) -> bool {
    info.id == scope.session
        && info.state == SessionState::Exited
        && info.terminal == Some(scope.terminal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        RpcMethod,
        terminal_rpc::{self as rpc, LaunchRejection, ResumeAgentReply, SessionCatalog},
    };

    fn initial() -> (MobileTerminalResume, SessionInfo, Cursor) {
        initial_for(Continuation::Agent)
    }

    fn initial_for(kind: Continuation) -> (MobileTerminalResume, SessionInfo, Cursor) {
        let epoch = EpochId::new("resume").unwrap();
        let session = SessionInfo {
            id: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("codex").unwrap(),
                generation: 1,
            },
            state: SessionState::Exited,
            terminal: Some(7),
            launch_operation: 1,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: kind == Continuation::Shell,
            can_resume_agent: kind == Continuation::Agent,
        };
        let cursor = Cursor {
            epoch,
            terminal: 7,
            revision: 2,
            viewport: 0,
        };
        let mut resume = MobileTerminalResume::default();
        resume.attach().unwrap();
        resume.observe(1, &session.id, cursor.terminal);
        assert!(!resume.can_continue(1, &cursor, kind));
        assert_eq!(send_catalog(&mut resume, session.clone()), None);
        assert!(resume.can_continue(1, &cursor, kind));
        (resume, session, cursor)
    }

    fn send_catalog(
        resume: &mut MobileTerminalResume,
        info: SessionInfo,
    ) -> Option<(u64, SessionId, u64)> {
        let requests: [Message; 1] = resume.requests().try_into().unwrap();
        let [Message::Request { id, method, .. }] = requests else {
            panic!("expected a single catalog request");
        };
        assert_eq!(method, rpc::SESSIONS);
        let catalog = SessionCatalog {
            epoch: info.id.epoch.clone(),
            sessions: vec![info],
        };
        resume.receive(Message::Response {
            id,
            reply: rpc::Sessions::reply(&catalog).unwrap(),
        })
    }

    fn request(
        resume: &mut MobileTerminalResume,
        session: &SessionId,
        cursor: &Cursor,
    ) -> (u64, ResumeAgentRequest) {
        assert!(!resume.submit(2, cursor, Continuation::Agent));
        assert!(resume.submit(1, cursor, Continuation::Agent));
        assert!(!resume.submit(1, cursor, Continuation::Agent));
        let requests: [Message; 1] = resume.requests().try_into().unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected a single resume request");
        };
        assert_eq!(method, rpc::RESUME_AGENT);
        let request = rpc::ResumeAgent::decode_params(params).unwrap();
        assert_eq!(request.session, *session);
        assert_eq!(request.source, *cursor);
        assert_eq!(request.operation, 1);
        (id, request)
    }

    fn reply(id: u64, request: ResumeAgentRequest, outcome: LaunchOutcome) -> Message {
        Message::Response {
            id,
            reply: rpc::ResumeAgent::reply(&ResumeAgentReply { request, outcome }).unwrap(),
        }
    }

    fn take_shell_request(resume: &mut MobileTerminalResume) -> (u64, ContinueShellRequest) {
        let requests: [Message; 1] = resume.requests().try_into().unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected one shell continuation request");
        };
        assert_eq!(method, rpc::CONTINUE_SHELL);
        (id, rpc::ContinueShell::decode_params(params).unwrap())
    }

    #[test]
    fn mobile_shell_continuation_verifies_the_exact_live_exit_and_replacement() {
        use cate_protocol::file_rpc::FilePath;
        use rpc::{ContinueShellReply, ShellResolution, ShellSource};

        let (mut resume, mut session, cursor) = initial_for(Continuation::Shell);
        assert!(!resume.can_continue(1, &cursor, Continuation::Agent));
        let mut historical = cursor.clone();
        historical.viewport = 1;
        assert!(!resume.submit(1, &historical, Continuation::Shell));
        assert!(!resume.submit(2, &cursor, Continuation::Shell));
        assert!(resume.submit(1, &cursor, Continuation::Shell));
        assert!(!resume.submit(1, &cursor, Continuation::Shell));
        assert_eq!(resume.status(1, Continuation::Agent), None);
        let (id, request) = take_shell_request(&mut resume);
        assert_eq!(request.session, session.id);
        assert_eq!(request.source, cursor);
        assert_eq!(request.operation, 1);
        let response = Message::Response {
            id,
            reply: rpc::ContinueShell::reply(&ContinueShellReply {
                request,
                resolution: ShellResolution {
                    program: FilePath::Utf8("/bin/sh".into()),
                    source: ShellSource::Preferred,
                    preferred_rejection: None,
                },
                outcome: LaunchOutcome::Started { terminal: 8 },
            })
            .unwrap(),
        };
        assert_eq!(resume.receive(response), None);
        assert_eq!(
            resume.status(1, Continuation::Shell),
            Some(MobileTerminalResumeState::Pending)
        );
        session.terminal = Some(8);
        session.state = SessionState::Running;
        session.can_continue = false;
        session.continue_operation = 1;
        assert_eq!(
            send_catalog(&mut resume, session.clone()),
            Some((1, session.id, 8))
        );
    }

    #[test]
    fn mobile_shell_recovery_retries_only_the_original_selected_exit() {
        use cate_protocol::{RpcError, RpcErrorCode};

        for retire in [false, true] {
            let (mut resume, session, cursor) = initial_for(Continuation::Shell);
            assert!(resume.submit(1, &cursor, Continuation::Shell));
            let (id, original) = take_shell_request(&mut resume);
            assert_eq!(
                resume.receive(Message::Response {
                    id,
                    reply: Reply::Error(RpcError {
                        code: RpcErrorCode::DeadlineExceeded,
                        message: "fixture lost the receipt".into(),
                    }),
                }),
                None
            );
            assert_eq!(
                resume.status(1, Continuation::Shell),
                Some(MobileTerminalResumeState::Unknown)
            );
            assert!(!resume.can_continue(1, &cursor, Continuation::Shell));
            assert_eq!(send_catalog(&mut resume, session), None);
            assert!(resume.requests().is_empty());
            assert!(resume.can_continue(1, &cursor, Continuation::Shell));
            let mut stale = cursor.clone();
            stale.revision += 1;
            assert!(!resume.submit(1, &stale, Continuation::Shell));
            if retire {
                resume.retire();
                assert!(!resume.submit(1, &cursor, Continuation::Shell));
                assert!(resume.requests().is_empty());
            } else {
                assert!(resume.submit(1, &cursor, Continuation::Shell));
                let (retry, request) = take_shell_request(&mut resume);
                assert_ne!(retry, id);
                assert_eq!(request, original);
            }
        }
    }

    #[test]
    fn mobile_resume_requires_exact_receipt_and_a_fresh_catalog_before_switching() {
        let (mut resume, mut session, cursor) = initial();
        let (id, request) = request(&mut resume, &session.id, &cursor);
        assert_eq!(
            resume.receive(reply(id, request, LaunchOutcome::Started { terminal: 8 })),
            None
        );
        assert_eq!(
            resume.status(1, Continuation::Agent),
            Some(MobileTerminalResumeState::Pending)
        );
        assert!(!resume.can_continue(1, &cursor, Continuation::Agent));
        session.terminal = Some(8);
        session.state = SessionState::Running;
        session.can_resume_agent = false;
        session.continue_operation = 1;
        assert_eq!(
            send_catalog(&mut resume, session.clone()),
            Some((1, session.id, 8))
        );
    }

    #[test]
    fn mobile_resume_never_switches_to_an_unverified_replacement() {
        let (mut resume, mut session, cursor) = initial();
        let (id, request) = request(&mut resume, &session.id, &cursor);
        assert_eq!(
            resume.receive(reply(id, request, LaunchOutcome::Started { terminal: 8 })),
            None
        );
        session.terminal = Some(9);
        session.continue_operation = 2;
        assert_eq!(send_catalog(&mut resume, session), None);
        assert_eq!(
            resume.status(1, Continuation::Agent),
            Some(MobileTerminalResumeState::Unknown)
        );
        assert!(!resume.submit(1, &cursor, Continuation::Agent));
        assert!(resume.requests().is_empty());
    }

    #[test]
    fn mobile_resume_retirement_cancels_and_ignores_the_old_receipt() {
        let (mut resume, session, cursor) = initial();
        let (id, request) = request(&mut resume, &session.id, &cursor);
        resume.retire();
        let requests: [Message; 1] = resume.requests().try_into().unwrap();
        let [Message::Cancel { id: canceled }] = requests else {
            panic!("expected cancellation of the retired request");
        };
        assert_eq!(id, canceled);
        assert_eq!(
            resume.receive(reply(id, request, LaunchOutcome::Started { terminal: 8 })),
            None
        );
        assert_eq!(resume.status(1, Continuation::Agent), None);
        assert!(resume.requests().is_empty());
    }

    #[test]
    fn mobile_resume_rejection_keeps_source_and_requires_explicit_retry() {
        let (mut resume, mut session, cursor) = initial();
        let (id, request) = request(&mut resume, &session.id, &cursor);
        assert_eq!(
            resume.receive(reply(
                id,
                request,
                LaunchOutcome::Rejected {
                    reason: LaunchRejection::Capacity
                }
            )),
            None
        );
        assert_eq!(
            resume.status(1, Continuation::Agent),
            Some(MobileTerminalResumeState::Rejected)
        );
        assert!(!resume.can_continue(1, &cursor, Continuation::Agent));
        session.continue_operation = 1;
        assert_eq!(send_catalog(&mut resume, session), None);
        assert!(resume.can_continue(1, &cursor, Continuation::Agent));
        assert!(resume.requests().is_empty());
    }
}
