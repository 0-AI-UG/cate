use crate::TerminalConnectionIssue as Issue;
use cate_model::EpochId;
use cate_protocol::{Message, Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc};
use std::{num::NonZeroU64, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionActionId(NonZeroU64);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionActionOutcome {
    Launch(rpc::LaunchOutcome),
    Shell {
        resolution: rpc::ShellResolution,
        outcome: rpc::LaunchOutcome,
        login_capture: Option<rpc::LoginCaptureSummary>,
    },
    ContinueShell(rpc::ContinueShellReply),
    ResumeAgent(rpc::ResumeAgentReply),
    Stop(rpc::StopOutcome),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionActionFailure {
    Canceled,
    Disconnected,
    Backpressure,
    DeadlineExceeded,
    PollingExhausted,
    Remote(RpcError),
}
/// Uncertainty concerns execution/final exit, not delivery. Even a typed
/// Gone/Internal launch receipt cannot prove that no code ran before retirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionActionResult {
    pub action: SessionActionId,
    pub session: rpc::SessionId,
    pub operation: u64,
    pub uncertain: bool,
    pub result: Result<SessionActionOutcome, SessionActionFailure>,
}
pub struct SessionOutbound {
    pub connection: SessionAttachment,
    pub message: Message,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRetry {
    pub connection: SessionAttachment,
    pub delay: Duration,
    token: u64,
}
struct Retry {
    effect: SessionRetry,
    taken: bool,
}
// No Debug: launch arguments/environment must not leak into diagnostics.
enum Command {
    Launch(Box<rpc::LaunchRequest>),
    Shell(Box<rpc::ShellLaunchRequest>),
    ContinueShell(Box<rpc::ContinueShellRequest>),
    ResumeAgent(Box<rpc::ResumeAgentRequest>),
    Stop(rpc::StopRequest),
}
impl Command {
    fn session(&self) -> &rpc::SessionId {
        match self {
            Self::Launch(r) => &r.session,
            Self::Shell(r) => &r.session,
            Self::ContinueShell(r) => &r.session,
            Self::ResumeAgent(r) => &r.session,
            Self::Stop(r) => &r.session,
        }
    }
    fn operation(&self) -> u64 {
        match self {
            Self::Launch(r) => r.operation,
            Self::Shell(r) => r.operation,
            Self::ContinueShell(r) => r.operation,
            Self::ResumeAgent(r) => r.operation,
            Self::Stop(r) => r.operation,
        }
    }
    fn head(&self, info: &rpc::SessionInfo) -> u64 {
        match self {
            Self::Launch(_) | Self::Shell(_) => info.launch_operation,
            Self::ContinueShell(_) | Self::ResumeAgent(_) => info.continue_operation,
            Self::Stop(_) => info.stop_operation,
        }
    }
    fn request(&self, id: u64) -> Result<Message, Issue> {
        match self {
            Self::Launch(r) => rpc::Launch::request(id, r),
            Self::Shell(r) => rpc::Shell::request(id, r),
            Self::ContinueShell(r) => rpc::ContinueShell::request(id, r),
            Self::ResumeAgent(r) => rpc::ResumeAgent::request(id, r),
            Self::Stop(r) => rpc::Stop::request(id, r),
        }
        .map_err(|_| Issue::MalformedReply)
    }
}
struct Action {
    id: SessionActionId,
    command: Command,
    uncertain: bool,
    stop_pending: bool,
    polls: u8,
}
/// One bounded lifecycle lane, independent of input/resize sequencing. Recovery
/// is explicit and in-memory; attaching never replays a mutation.
#[derive(Default)]
pub struct SessionConnection {
    generation: u64,
    attachment: Option<SessionAttachment>,
    epoch: Option<EpochId>,
    catalog: Option<rpc::SessionCatalog>,
    /// The session an action changed since `catalog` was discovered: the
    /// catalog is kept for observers but no longer admits actions.
    pending: Option<rpc::SessionId>,
    issue: Option<Issue>,
    discovery_issue: Option<Issue>,
    refresh: bool,
    discovering: bool,
    next_rpc: u64,
    next_action: u64,
    next_retry: u64,
    request: Option<u64>,
    cancellation: Option<u64>,
    retry: Option<Retry>,
    busy: u8,
    timeouts: u8,
    active: Option<Action>,
    recovery: Option<Action>,
    result: Option<SessionActionResult>,
}
impl SessionConnection {
    pub fn attach(&mut self) -> Result<SessionAttachment, Issue> {
        if let Some(old) = self.attachment {
            self.connection_lost(old);
        }
        self.generation = self.generation.checked_add(1).ok_or(Issue::IdExhausted)?;
        let id = SessionAttachment(self.generation);
        self.attachment = Some(id);
        self.next_rpc = 0;
        self.issue = None;
        Ok(id)
    }
    pub fn connection_lost(&mut self, connection: SessionAttachment) {
        if self.attachment != Some(connection) {
            return;
        }
        if self.active.is_some() {
            self.fail(SessionActionFailure::Disconnected);
        }
        self.attachment = None;
        self.epoch = None;
        self.catalog = None;
        self.pending = None;
        self.refresh = false;
        self.discovering = false;
        self.discovery_issue = None;
        self.request = None;
        self.cancellation = None;
        self.retry = None;
        self.busy = 0;
        self.timeouts = 0;
    }
    /// The catalog discovered since the last action, which admits actions.
    pub fn catalog(&self) -> Option<&rpc::SessionCatalog> {
        self.catalog.as_ref().filter(|_| self.pending.is_none())
    }
    /// The last discovered catalog, also while an action makes it stale,
    /// with the session that action changed. Views keep showing it until
    /// fresh discovery replaces it; it never admits an action.
    pub fn last_catalog(&self) -> Option<(&rpc::SessionCatalog, Option<&rpc::SessionId>)> {
        Some((self.catalog.as_ref()?, self.pending.as_ref()))
    }
    pub fn issue(&self) -> Option<&Issue> {
        self.issue.as_ref()
    }
    pub fn discovery_issue(&self) -> Option<&Issue> {
        self.discovery_issue.as_ref()
    }
    pub fn take_result(&mut self) -> Option<SessionActionResult> {
        self.result.take()
    }
    pub fn recovery(&self) -> Option<SessionActionId> {
        self.recovery.as_ref().map(|a| a.id)
    }
    pub fn stop_pending(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.stop_pending)
    }
    pub fn forget_recovery(&mut self, id: SessionActionId) -> bool {
        if self.recovery() != Some(id) {
            return false;
        }
        self.recovery = None;
        true
    }
    fn ready(&self) -> Result<SessionAttachment, Issue> {
        if let Some(issue) = &self.issue {
            return Err(issue.clone());
        }
        self.attachment.ok_or(Issue::NotConnected)
    }
    fn fatal<T>(&mut self, issue: Issue) -> Result<T, Issue> {
        self.issue = Some(issue.clone());
        Err(issue)
    }
    pub fn refresh(&mut self, epoch: EpochId) -> Result<(), Issue> {
        self.ready()?;
        if self.epoch.as_ref().is_some_and(|old| old != &epoch) {
            return self.fatal(Issue::MalformedReply);
        }
        if self.active.is_some() {
            return Err(Issue::NotReady);
        }
        self.epoch = Some(epoch);
        self.discovery_issue = None;
        self.refresh = true;
        if self.request.is_none() {
            self.reset_retry();
        }
        Ok(())
    }
    fn vacant(&self) -> Result<(), Issue> {
        self.ready()?;
        if self.active.is_some() || self.result.is_some() || self.recovery.is_some() {
            return Err(Issue::Capacity);
        }
        if self.discovering || self.refresh || self.cancellation.is_some() {
            return Err(Issue::NotReady);
        }
        Ok(())
    }
    fn info(&self, id: &rpc::SessionId) -> Result<&rpc::SessionInfo, Issue> {
        self.catalog()
            .filter(|c| c.epoch == id.epoch)
            .and_then(|c| c.sessions.iter().find(|s| s.id == *id))
            .ok_or(Issue::NotReady)
    }
    /// The caller supplies explicit command data and the next observed operation.
    /// No shell/environment discovery or destructive confirmation occurs here.
    pub fn launch(&mut self, request: rpc::LaunchRequest) -> Result<SessionActionId, Issue> {
        self.vacant()?;
        if !request.valid() {
            return Err(Issue::InvalidCommand);
        }
        let info = self.info(&request.session)?;
        if info.state != rpc::SessionState::Idle
            || info.launch_operation.checked_add(1) != Some(request.operation)
        {
            return Err(Issue::NotReady);
        }
        self.begin(Command::Launch(Box::new(request)))
    }
    pub fn launch_shell(
        &mut self,
        request: rpc::ShellLaunchRequest,
    ) -> Result<SessionActionId, Issue> {
        self.vacant()?;
        if !request.valid() {
            return Err(Issue::InvalidCommand);
        }
        let info = self.info(&request.session)?;
        if info.state != rpc::SessionState::Idle
            || info.launch_operation.checked_add(1) != Some(request.operation)
        {
            return Err(Issue::NotReady);
        }
        self.begin(Command::Shell(Box::new(request)))
    }
    pub fn continue_shell(
        &mut self,
        request: rpc::ContinueShellRequest,
    ) -> Result<SessionActionId, Issue> {
        self.vacant()?;
        if !request.valid() {
            return Err(Issue::InvalidCommand);
        }
        let info = self.info(&request.session)?;
        if !info.can_continue
            || info.state != rpc::SessionState::Exited
            || info.terminal != Some(request.source.terminal)
            || info.continue_operation.checked_add(1) != Some(request.operation)
        {
            return Err(Issue::NotReady);
        }
        self.begin(Command::ContinueShell(Box::new(request)))
    }
    pub fn resume_agent(
        &mut self,
        request: rpc::ResumeAgentRequest,
    ) -> Result<SessionActionId, Issue> {
        self.vacant()?;
        if !request.valid() {
            return Err(Issue::InvalidCommand);
        }
        let info = self.info(&request.session)?;
        if !info.can_resume_agent
            || info.state != rpc::SessionState::Exited
            || info.terminal != Some(request.source.terminal)
            || info.continue_operation.checked_add(1) != Some(request.operation)
        {
            return Err(Issue::NotReady);
        }
        self.begin(Command::ResumeAgent(Box::new(request)))
    }
    pub fn stop(&mut self, request: rpc::StopRequest) -> Result<SessionActionId, Issue> {
        self.vacant()?;
        if !request.valid() {
            return Err(Issue::InvalidCommand);
        }
        let info = self.info(&request.session)?;
        if info.stop_operation.checked_add(1) != Some(request.operation) {
            return Err(Issue::NotReady);
        }
        self.begin(Command::Stop(request))
    }
    fn begin(&mut self, command: Command) -> Result<SessionActionId, Issue> {
        let next = self
            .next_action
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(Issue::IdExhausted)?;
        self.next_action = next.get();
        let id = SessionActionId(next);
        self.pending = Some(command.session().clone());
        self.active = Some(Action {
            id,
            command,
            uncertain: false,
            stop_pending: false,
            polls: 0,
        });
        self.reset_retry();
        Ok(id)
    }
    /// Explicitly recover the exact retained body after fresh discovery. A
    /// missing/replaced/superseded session leaves recovery untouched for review.
    pub fn recover(&mut self, id: SessionActionId) -> Result<(), Issue> {
        self.ready()?;
        if self.active.is_some() || self.result.is_some() {
            return Err(Issue::Capacity);
        }
        if self.discovering || self.refresh || self.cancellation.is_some() {
            return Err(Issue::NotReady);
        }
        let old = self
            .recovery
            .as_ref()
            .filter(|a| a.id == id)
            .ok_or(Issue::NotReady)?;
        let info = self.info(old.command.session())?;
        let head = old.command.head(info);
        let operation = old.command.operation();
        if head > operation || (head < operation && head.checked_add(1) != Some(operation)) {
            return Err(Issue::NotReady);
        }
        self.active = self.recovery.take();
        let action = self.active.as_mut().expect("recovery action");
        action.polls = 0;
        self.pending = Some(action.command.session().clone());
        self.reset_retry();
        Ok(())
    }
    /// Abandon observation; already admitted work remains runtime owned.
    pub fn cancel(&mut self, id: SessionActionId) -> bool {
        if self.active.as_ref().is_none_or(|a| a.id != id) {
            return false;
        }
        if let Some(request) = self.request.take() {
            self.cancellation = Some(request);
        }
        self.fail(SessionActionFailure::Canceled);
        true
    }
    fn reset_retry(&mut self) {
        self.busy = 0;
        self.timeouts = 0;
        self.retry = None;
    }
    fn fail(&mut self, failure: SessionActionFailure) {
        let action = self.active.take().expect("active session action");
        self.result = Some(SessionActionResult {
            action: action.id,
            session: action.command.session().clone(),
            operation: action.command.operation(),
            uncertain: action.uncertain,
            result: Err(failure),
        });
        if action.uncertain {
            self.recovery = Some(action);
        }
        self.reset_retry();
    }
    fn complete(&mut self, outcome: SessionActionOutcome, uncertain: bool) {
        let action = self.active.take().expect("active session action");
        self.result = Some(SessionActionResult {
            action: action.id,
            session: action.command.session().clone(),
            operation: action.command.operation(),
            uncertain,
            result: Ok(outcome),
        });
        self.reset_retry();
    }
    fn schedule(&mut self, delay: Duration) -> Result<(), Issue> {
        self.next_retry = self.next_retry.checked_add(1).ok_or(Issue::IdExhausted)?;
        self.retry = Some(Retry {
            effect: SessionRetry {
                connection: self.ready()?,
                delay,
                token: self.next_retry,
            },
            taken: false,
        });
        Ok(())
    }
    pub fn take_retry(&mut self) -> Option<SessionRetry> {
        let retry = self.retry.as_mut()?;
        if retry.taken {
            return None;
        }
        retry.taken = true;
        Some(retry.effect)
    }
    pub fn is_retry_current(&self, effect: SessionRetry) -> bool {
        self.attachment == Some(effect.connection)
            && self.retry.as_ref().is_some_and(|r| r.effect == effect)
    }
    pub fn retry_ready(&mut self, effect: SessionRetry) {
        if self.is_retry_current(effect) {
            self.retry = None;
        }
    }
    pub fn take_requests(&mut self) -> Result<Vec<SessionOutbound>, Issue> {
        let Some(connection) = self.attachment else {
            return Ok(Vec::new());
        };
        self.ready()?;
        let mut messages = Vec::new();
        if let Some(id) = self.cancellation.take() {
            messages.push(Message::Cancel { id });
        }
        if self.request.is_none() && self.retry.is_none() && (self.active.is_some() || self.refresh)
        {
            self.next_rpc = self.next_rpc.checked_add(1).ok_or(Issue::IdExhausted)?;
            let id = self.next_rpc;
            let message = if let Some(action) = &mut self.active {
                let message = action.command.request(id)?;
                action.uncertain = true;
                message
            } else {
                self.discovering = true;
                self.refresh = false;
                rpc::Sessions::request(id, &()).map_err(|_| Issue::MalformedReply)?
            };
            self.request = Some(id);
            messages.push(message);
        }
        Ok(messages
            .into_iter()
            .map(|message| SessionOutbound {
                connection,
                message,
            })
            .collect())
    }
    pub fn receive(
        &mut self,
        connection: SessionAttachment,
        message: Message,
    ) -> Result<(), Issue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return self.fatal(Issue::MalformedReply);
        };
        if self.request != Some(id) {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                self.fatal(Issue::MalformedReply)
            };
        }
        self.request = None;
        match reply {
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                // Session operation identities are shared across clients. Busy
                // can mean this exact operation is already running, not merely
                // that this observer's request failed native admission.
                self.busy += 1;
                if self.busy >= 8 {
                    self.failed_request(SessionActionFailure::Backpressure, Issue::Remote(error));
                    return Ok(());
                }
                if self.discovering {
                    self.refresh = true;
                }
                self.schedule(Duration::from_millis(100 << (self.busy - 1).min(6)))
            }
            Reply::Error(error) => {
                self.failed_request(
                    SessionActionFailure::Remote(error.clone()),
                    Issue::Remote(error),
                );
                Ok(())
            }
            Reply::Ok(value) if self.discovering => {
                let Ok(catalog) = rpc::Sessions::decode_output(value) else {
                    return self.fatal(Issue::MalformedReply);
                };
                if !catalog.valid() || self.epoch.as_ref() != Some(&catalog.epoch) {
                    return self.fatal(Issue::MalformedReply);
                }
                // Monotonic only against a catalog no action changed since.
                if let Some(old) = self.catalog() {
                    for new in &catalog.sessions {
                        if let Some(old) = old.sessions.iter().find(|s| s.id.panel == new.id.panel)
                            && (new.id.generation < old.id.generation
                                || (new.id == old.id
                                    && (new.launch_operation < old.launch_operation
                                        || new.stop_operation < old.stop_operation
                                        || new.continue_operation < old.continue_operation
                                        || (old.terminal.is_some()
                                            && new.terminal != old.terminal
                                            && (new.terminal.is_none()
                                                || new.continue_operation
                                                    == old.continue_operation)))))
                        {
                            return self.fatal(Issue::MalformedReply);
                        }
                    }
                }
                self.catalog = Some(catalog);
                self.pending = None;
                self.discovering = false;
                self.refresh = false;
                self.discovery_issue = None;
                self.reset_retry();
                Ok(())
            }
            Reply::Ok(value) => {
                let action = self.active.as_ref().expect("session request owner");
                match &action.command {
                    Command::Launch(request) => {
                        let Ok(reply) = rpc::Launch::decode_output(value) else {
                            return self.fatal(Issue::MalformedReply);
                        };
                        if !reply.matches(request) {
                            return self.fatal(Issue::MalformedReply);
                        }
                        let uncertain = matches!(
                            reply.outcome,
                            rpc::LaunchOutcome::Rejected {
                                reason: rpc::LaunchRejection::Gone | rpc::LaunchRejection::Internal
                            }
                        );
                        self.complete(SessionActionOutcome::Launch(reply.outcome), uncertain);
                    }
                    Command::Shell(request) => {
                        let Ok(reply) = rpc::Shell::decode_output(value) else {
                            return self.fatal(Issue::MalformedReply);
                        };
                        if !reply.matches(request) {
                            return self.fatal(Issue::MalformedReply);
                        }
                        let uncertain = matches!(
                            reply.launch.outcome,
                            rpc::LaunchOutcome::Rejected {
                                reason: rpc::LaunchRejection::Gone | rpc::LaunchRejection::Internal
                            }
                        );
                        self.complete(
                            SessionActionOutcome::Shell {
                                resolution: reply.resolution,
                                outcome: reply.launch.outcome,
                                login_capture: reply.login_capture,
                            },
                            uncertain,
                        );
                    }
                    Command::ContinueShell(request) => {
                        let Ok(reply) = rpc::ContinueShell::decode_output(value) else {
                            return self.fatal(Issue::MalformedReply);
                        };
                        if !reply.matches(request) {
                            return self.fatal(Issue::MalformedReply);
                        }
                        let uncertain = matches!(
                            reply.outcome,
                            rpc::LaunchOutcome::Rejected {
                                reason: rpc::LaunchRejection::Gone | rpc::LaunchRejection::Internal
                            }
                        );
                        self.complete(SessionActionOutcome::ContinueShell(reply), uncertain);
                    }
                    Command::ResumeAgent(request) => {
                        let Ok(reply) = rpc::ResumeAgent::decode_output(value) else {
                            return self.fatal(Issue::MalformedReply);
                        };
                        if !reply.matches(request) {
                            return self.fatal(Issue::MalformedReply);
                        }
                        let uncertain = matches!(
                            reply.outcome,
                            rpc::LaunchOutcome::Rejected {
                                reason: rpc::LaunchRejection::Gone | rpc::LaunchRejection::Internal
                            }
                        );
                        self.complete(SessionActionOutcome::ResumeAgent(reply), uncertain);
                    }
                    Command::Stop(request) => {
                        let Ok(reply) = rpc::Stop::decode_output(value) else {
                            return self.fatal(Issue::MalformedReply);
                        };
                        if !reply.matches(request)
                            || (!request.discard && reply.outcome == rpc::StopOutcome::Pending)
                            || (action.stop_pending
                                && matches!(
                                    reply.outcome,
                                    rpc::StopOutcome::NoProcess | rpc::StopOutcome::DiscardRequired
                                ))
                        {
                            return self.fatal(Issue::MalformedReply);
                        }
                        if reply.outcome == rpc::StopOutcome::Pending {
                            let action = self.active.as_mut().expect("pending stop");
                            action.stop_pending = true;
                            action.polls += 1;
                            if action.polls >= 32 {
                                self.fail(SessionActionFailure::PollingExhausted);
                            } else {
                                self.busy = 0;
                                self.timeouts = 0;
                                self.schedule(Duration::from_millis(250))?;
                            }
                        } else {
                            self.complete(SessionActionOutcome::Stop(reply.outcome), false);
                        }
                    }
                }
                Ok(())
            }
        }
    }
    fn failed_request(&mut self, failure: SessionActionFailure, issue: Issue) {
        if self.discovering {
            self.discovering = false;
            self.refresh = false;
            self.discovery_issue = Some(issue);
            self.reset_retry();
        } else {
            self.fail(failure);
        }
    }
    pub fn request_expired(&mut self, connection: SessionAttachment, id: u64) -> Result<(), Issue> {
        if self.attachment != Some(connection) || self.request != Some(id) {
            return Ok(());
        }
        self.request = None;
        self.cancellation = Some(id);
        self.timeouts += 1;
        if self.timeouts >= 3 {
            self.failed_request(
                SessionActionFailure::DeadlineExceeded,
                Issue::DeadlineExceeded,
            );
            return Ok(());
        }
        if self.discovering {
            self.refresh = true;
        }
        self.schedule(Duration::from_millis(100 << (self.timeouts - 1)))
    }
}
