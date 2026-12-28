use crate::{DocumentHandle, TrustError, TrustHandle, TrustedProcessError, workspace::HookPeer};
use cate_protocol::{CallerToken, Reply, RpcError, RpcErrorCode, RpcMethod, external_api as api};
use cate_transport::{RpcRequest, RpcService};
use std::{io, sync::Arc, time::Duration};
mod agent_start;
pub(crate) use agent_start::{agent_types, start_agent_for_client};
mod agent_wait;
mod browser_drive;
mod browser_edit;
mod canvas;
mod editor_open;
mod panels;
mod store_output;
mod tab_notices;
pub(crate) use tab_notices::TabsSeen;
mod terminal_read;

#[derive(Clone)]
pub(crate) struct CallerAdmission {
    trust: TrustHandle,
    document: DocumentHandle,
    presence: crate::PresenceOwner,
    sessions: Option<crate::TerminalSessions>,
    pages: Option<crate::browser_data_rpc::PageOperationRouter>,
    texts: crate::TextBuffers,
    skills: Arc<crate::skills::Skills>,
}
impl CallerAdmission {
    pub fn new(
        trust: TrustHandle,
        document: DocumentHandle,
        presence: crate::PresenceOwner,
        sessions: Option<crate::TerminalSessions>,
        pages: Option<crate::browser_data_rpc::PageOperationRouter>,
        texts: crate::TextBuffers,
        skills: Arc<crate::skills::Skills>,
    ) -> Self {
        Self {
            trust,
            document,
            presence,
            sessions,
            pages,
            texts,
            skills,
        }
    }
    pub async fn admit(
        &self,
        token: CallerToken,
        peer: Option<HookPeer>,
    ) -> io::Result<Arc<CallerService>> {
        // The server owns the absolute five-second admission deadline.
        let hook_only = loop {
            match self.trust.authorize_cli_caller(&token, None).await {
                Ok(_) => break false,
                Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                Err(_) => {
                    if let Some(peer) = peer {
                        match self.trust.authorize_agent_caller(&token, peer).await {
                            Ok(()) => break true,
                            Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                                tokio::time::sleep(Duration::from_millis(5)).await;
                                continue;
                            }
                            Err(_) => {}
                        }
                    }
                    // With the CLI off a terminal's own caller is still
                    // heard, so that each call names the setting refusing it.
                    let off = !self.trust.cli_policy().enabled;
                    if off
                        && self
                            .trust
                            .authenticate_terminal_caller(&token)
                            .await
                            .is_ok()
                    {
                        break false;
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "caller admission refused",
                    ));
                }
            }
        };
        Ok(Arc::new(CallerService {
            trust: self.trust.clone(),
            document: self.document.clone(),
            token,
            peer,
            hook_only,
            presence: self.presence.clone(),
            sessions: self.sessions.clone(),
            pages: self.pages.clone(),
            texts: self.texts.clone(),
            skills: self.skills.clone(),
            agent_wait: tokio::sync::Mutex::new(()),
        }))
    }
}
pub(crate) struct CallerService {
    trust: TrustHandle,
    document: DocumentHandle,
    token: CallerToken,
    peer: Option<HookPeer>,
    hook_only: bool,
    presence: crate::PresenceOwner,
    sessions: Option<crate::TerminalSessions>,
    pages: Option<crate::browser_data_rpc::PageOperationRouter>,
    texts: crate::TextBuffers,
    skills: Arc<crate::skills::Skills>,
    agent_wait: tokio::sync::Mutex<()>,
}
impl CallerService {
    async fn terminal_selection(
        &self,
        request: &api::TerminalResolve,
        command: api::ApiCommand,
    ) -> Result<(api::PanelReply, api::TargetCursor), Reply> {
        let request = api::PanelRequest {
            target: request.selector.clone(),
            kind: Some(cate_model::PanelKind::Terminal),
        };
        self.panel_selection(&request, command).await
    }
    async fn panel_selection(
        &self,
        request: &api::PanelRequest,
        command: api::ApiCommand,
    ) -> Result<(api::PanelReply, api::TargetCursor), Reply> {
        let state = self
            .trust
            .caller_target(&self.token, command)
            .await
            .map_err(auth_error)?;
        let document = self
            .document
            .snapshot()
            .await
            .map_err(|_| error(RpcErrorCode::Gone))?;
        let focus = self
            .presence
            .target_focus()
            .map_err(|_| error(RpcErrorCode::Gone))?;
        if document.epoch != state.cursor.caller.epoch || focus.cursor.epoch != document.epoch {
            return Err(error(RpcErrorCode::Gone));
        }
        let resolution = api::resolve_panel(
            &document.document,
            &state.cursor.caller.panel,
            state.target.as_ref(),
            &focus,
            request,
            command.arguments == api::ApiArguments::TerminalType,
        )
        .map_err(|_| error(RpcErrorCode::Internal))?;
        Ok((
            api::PanelReply {
                caller: state.cursor.caller.clone(),
                sequence: document.sequence,
                focus: focus.cursor,
                observed_at_ms: focus.observed_at_ms,
                resolution,
            },
            state.cursor,
        ))
    }
    async fn agent_target(
        &self,
        selector: String,
        command: api::ApiCommand,
    ) -> Result<
        (
            api::TargetCursor,
            crate::terminal_sessions::CallerTerminalBinding,
        ),
        Reply,
    > {
        if !api::valid_selector(&selector) {
            return Err(error(RpcErrorCode::InvalidRequest));
        }
        let (selection, observed) = self
            .terminal_selection(
                &api::TerminalResolve {
                    selector: Some(selector),
                },
                command,
            )
            .await?;
        let panel = match selection.resolution {
            api::PanelResolution::Resolved { panel, .. } => panel,
            api::PanelResolution::Rejected { rejection } => {
                return Err(Reply::Error(
                    if rejection.reason == api::TargetFailure::Ambiguous {
                        RpcError {
                            code: RpcErrorCode::Conflict,
                            message: "ambiguous agent panel prefix".into(),
                        }
                    } else {
                        no_agent_panel()
                    },
                ));
            }
        };
        let binding = self.bind_terminal(&panel.id, None)?.map_err(|cause| {
            Reply::Error(match cause {
                api::ControlRejection::NotRunning => no_agent_in_terminal(&panel.id),
                _ => no_agent_panel(),
            })
        })?;
        Ok((observed, binding))
    }

    fn bind_terminal(
        &self,
        panel: &cate_model::PanelId,
        expected: Option<&api::TerminalResource>,
    ) -> Result<Result<crate::terminal_sessions::CallerTerminalBinding, api::ControlRejection>, Reply>
    {
        let Some(sessions) = &self.sessions else {
            return Ok(Err(api::ControlRejection::Gone));
        };
        Ok(match sessions.bind_caller_control(panel, expected) {
            Ok(binding) => Ok(binding),
            Err(crate::TerminalSessionError::Busy | crate::TerminalSessionError::Capacity) => {
                return Err(error(RpcErrorCode::ResourceExhausted));
            }
            Err(crate::TerminalSessionError::NotReady) => Err(api::ControlRejection::NotRunning),
            Err(_) => Err(api::ControlRejection::Gone),
        })
    }
}
fn error(code: RpcErrorCode) -> Reply {
    Reply::Error(RpcError {
        code,
        message: api::UNAVAILABLE_MESSAGE.into(),
    })
}
fn no_agent_panel() -> RpcError {
    RpcError {
        code: RpcErrorCode::Gone,
        message: "agent-panel-not-found".into(),
    }
}
/// A terminal where no agent runs, and what the caller can do with it.
pub(crate) fn no_agent_in_terminal(panel: &cate_model::PanelId) -> RpcError {
    let panel = panel.as_str();
    RpcError {
        code: RpcErrorCode::Gone,
        message: format!(
            "no-agent-in-terminal: start one there with cate agent start --panel {panel}, or use cate terminal read, type and press on it"
        ),
    }
}
/// The refusal naming the setting that would allow `command`, when the
/// current Cate API policy refuses it.
fn policy_denial(trust: &TrustHandle, command: api::ApiCommand) -> Option<Reply> {
    trust.cli_policy().denial(command.opt_in).map(|message| {
        Reply::Error(RpcError {
            code: RpcErrorCode::Unauthorized,
            message: message.into(),
        })
    })
}
fn auth_error(cause: TrustedProcessError) -> Reply {
    error(match cause {
        TrustedProcessError::Trust(TrustError::Capacity) => RpcErrorCode::ResourceExhausted,
        _ => RpcErrorCode::Unauthorized,
    })
}
fn agent_reply<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| error(RpcErrorCode::Internal)),
        Err(cause) => Reply::Error(cause),
    }
}
fn lifecycle_reply<M: RpcMethod>(result: Result<M::Output, crate::TerminalSessionError>) -> Reply {
    use crate::TerminalSessionError as E;
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| error(RpcErrorCode::Internal)),
        Err(E::Native(cause)) => auth_error(cause),
        Err(cause) => error(match cause {
            E::Busy | E::Capacity => RpcErrorCode::ResourceExhausted,
            E::Stale | E::Stopped | E::NotReady | E::ShellUnavailable => RpcErrorCode::Gone,
            E::Conflict => RpcErrorCode::Conflict,
            E::InvalidCommand => RpcErrorCode::InvalidRequest,
            E::Native(_) => unreachable!(),
        }),
    }
}
impl RpcService for CallerService {
    fn methods(&self) -> &'static [cate_protocol::MethodSpec] {
        api::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        if self.hook_only && request.method != api::REPORT_AGENT_HOOK {
            return error(RpcErrorCode::Unauthorized);
        }
        let method = request.method;
        let request = match api::Call::decode(method, request.params) {
            Ok(request) => request,
            Err(error) => return Reply::Error(error),
        };
        // Names the setting to change. Each operation authorizes again when
        // it takes effect, and one whose commands differ in access does so here.
        let denials: Option<Vec<_>> = api::COMMANDS
            .iter()
            .filter(|command| command.method.name == method)
            .map(|command| policy_denial(&self.trust, *command))
            .collect();
        if let Some(denied) = denials.and_then(|denials| denials.into_iter().next()) {
            return denied;
        }
        match request {
            api::Call::ListAgents(()) => agent_reply::<api::ListAgents>(
                self.agent_runs(api::AGENT_LIST)
                    .await
                    .map(|runs| runs.into_iter().map(|(_, run)| run).collect()),
            ),
            api::Call::StartAgent(request) => {
                agent_reply::<api::StartAgent>(self.start_agent(request).await)
            }
            api::Call::ListAgentTypes(()) => {
                agent_reply::<api::ListAgentTypes>(self.agent_types().await)
            }
            api::Call::WaitForAgents(request) => {
                agent_reply::<api::WaitForAgents>(self.wait_for_agents(request).await)
            }
            api::Call::ReadAgentConversation(request) => {
                let (observed, binding) = match self
                    .agent_target(request.target_panel_id, api::AGENT_READ)
                    .await
                {
                    Ok(target) => target,
                    Err(reply) => return reply,
                };
                agent_reply::<api::ReadAgentConversation>(
                    self.trust
                        .caller_agent_conversation(&self.token, observed, binding)
                        .await,
                )
            }
            api::Call::SendAgentPrompt(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let (observed, binding) = match self
                    .agent_target(request.target_panel_id, api::AGENT_SEND)
                    .await
                {
                    Ok(target) => target,
                    Err(reply) => return reply,
                };
                agent_reply::<api::SendAgentPrompt>(
                    self.trust
                        .caller_send_agent_prompt(
                            &self.token,
                            observed,
                            binding,
                            request.prompt,
                            request.now,
                        )
                        .await,
                )
            }
            api::Call::ListAgentPrompts(request) => {
                let (observed, binding) = match self
                    .agent_target(request.target_panel_id, api::AGENT_PROMPTS)
                    .await
                {
                    Ok(target) => target,
                    Err(reply) => return reply,
                };
                agent_reply::<api::ListAgentPrompts>(
                    self.trust
                        .caller_list_agent_prompts(&self.token, observed, binding)
                        .await,
                )
            }
            api::Call::WithdrawAgentPrompt(request) => {
                let (observed, binding) = match self
                    .agent_target(request.target_panel_id, api::AGENT_WITHDRAW)
                    .await
                {
                    Ok(target) => target,
                    Err(reply) => return reply,
                };
                agent_reply::<api::WithdrawAgentPrompt>(
                    self.trust
                        .caller_withdraw_agent_prompt(
                            &self.token,
                            observed,
                            binding,
                            request.prompt_id,
                        )
                        .await,
                )
            }
            api::Call::InterruptAgent(request) => {
                let (observed, binding) = match self
                    .agent_target(request.target_panel_id, api::AGENT_INTERRUPT)
                    .await
                {
                    Ok(target) => target,
                    Err(reply) => return reply,
                };
                agent_reply::<api::InterruptAgent>(
                    self.trust
                        .caller_interrupt_agent(&self.token, observed, binding)
                        .await,
                )
            }
            api::Call::ReportAgentHook(report) => {
                let Some(peer) = self.peer else {
                    return error(RpcErrorCode::Unauthorized);
                };
                match self
                    .trust
                    .observe_agent_hook(
                        &self.token,
                        peer,
                        report.provider,
                        serde_json::Value::Object(report.payload),
                        &self.document,
                    )
                    .await
                {
                    Ok(reply) => api::ReportAgentHook::reply(&reply)
                        .expect("agent hook acknowledgement serializes"),
                    Err(TrustedProcessError::Trust(TrustError::Storage)) => {
                        error(RpcErrorCode::Internal)
                    }
                    Err(cause) => auth_error(cause),
                }
            }
            api::Call::PrepareTerminal(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let (selection, observed) = match self
                    .terminal_selection(&request, api::TERMINAL_PREPARE)
                    .await
                {
                    Ok(result) => result,
                    Err(error) => return error,
                };
                let outcome = match selection.resolution {
                    api::PanelResolution::Rejected { rejection } => {
                        api::SessionPreparationOutcome::Rejected { rejection }
                    }
                    api::PanelResolution::Resolved { panel, .. } => {
                        let Some(sessions) = &self.sessions else {
                            return error(RpcErrorCode::Gone);
                        };
                        let states = match sessions.snapshot() {
                            Ok(states) => states,
                            Err(crate::TerminalSessionError::Busy) => {
                                return error(RpcErrorCode::ResourceExhausted);
                            }
                            Err(_) => return error(RpcErrorCode::Gone),
                        };
                        let Some(session) = states.into_iter().find(|s| s.id.panel == panel.id)
                        else {
                            return error(RpcErrorCode::Gone);
                        };
                        api::SessionPreparationOutcome::Bound { session }
                    }
                };
                let source = match &outcome {
                    api::SessionPreparationOutcome::Bound { session } => {
                        if let Some(terminal) = session.terminal {
                            let catalog = match self.trust.caller_terminal_catalog().await {
                                Ok(c) => c,
                                Err(e) => return auth_error(e),
                            };
                            catalog
                                .terminals
                                .into_iter()
                                .find(|t| t.cursor.terminal == terminal)
                                .map(|t| t.cursor)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                let state = match self
                    .trust
                    .caller_target(&self.token, api::TERMINAL_PREPARE)
                    .await
                {
                    Ok(state) => state,
                    Err(error) => return auth_error(error),
                };
                if state.cursor != observed {
                    return error(RpcErrorCode::Conflict);
                }
                let reply = api::SessionPreparation {
                    caller: state.cursor.caller,
                    source,
                    outcome,
                };
                if !reply.matches(&request) {
                    return error(RpcErrorCode::Internal);
                }
                api::PrepareTerminal::reply(&reply)
                    .unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::LoginStatus(()) => {
                let before = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_LOGIN_STATUS))
                    .await
                {
                    Ok(c) => c,
                    Err(e) => return auth_error(e),
                };
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                let result = match sessions.login_capture_state() {
                    Ok(s) => s,
                    Err(e) => return lifecycle_reply::<api::LoginStatus>(Err(e)),
                };
                let after = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_LOGIN_STATUS))
                    .await
                {
                    Ok(c) => c,
                    Err(e) => return auth_error(e),
                };
                if before != after || result.epoch != after.epoch || !result.valid() {
                    return error(RpcErrorCode::Gone);
                }
                api::LoginStatus::reply(&result).unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::CaptureLogin(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let caller = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_LOGIN_CAPTURE))
                    .await
                {
                    Ok(c) => c,
                    Err(e) => return auth_error(e),
                };
                if caller.epoch != request.epoch {
                    return error(RpcErrorCode::Gone);
                }
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                lifecycle_reply::<api::CaptureLogin>(
                    sessions
                        .capture_login_authorized(request.into(), Some(self.token.clone()))
                        .await,
                )
            }
            api::Call::ShellProfile(()) => {
                let before = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_SHELL_PROFILE))
                    .await
                {
                    Ok(caller) => caller,
                    Err(error) => return auth_error(error),
                };
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                let reply = match sessions.shell_profile() {
                    Ok(reply) => reply,
                    Err(error) => return lifecycle_reply::<api::ShellProfile>(Err(error)),
                };
                let after = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_SHELL_PROFILE))
                    .await
                {
                    Ok(caller) => caller,
                    Err(error) => return auth_error(error),
                };
                if before != after || reply.epoch != after.epoch || !reply.valid() {
                    return error(RpcErrorCode::Gone);
                }
                api::ShellProfile::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::ContinueShell(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let caller = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_CONTINUE))
                    .await
                {
                    Ok(caller) => caller,
                    Err(e) => return auth_error(e),
                };
                if caller.epoch != request.session.epoch {
                    return error(RpcErrorCode::Gone);
                }
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                lifecycle_reply::<api::ContinueShell>(
                    sessions
                        .continue_shell_ready(request, Some(self.token.clone()))
                        .await,
                )
            }
            api::Call::LaunchShell(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let caller = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_SHELL))
                    .await
                {
                    Ok(caller) => caller,
                    Err(error) => return auth_error(error),
                };
                if caller.epoch != request.session.epoch {
                    return error(RpcErrorCode::Gone);
                }
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                lifecycle_reply::<api::LaunchShell>(
                    sessions
                        .launch_shell_ready(request, Some(self.token.clone()))
                        .await,
                )
            }
            api::Call::LaunchTerminal(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let caller = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::TERMINAL_LAUNCH))
                    .await
                {
                    Ok(caller) => caller,
                    Err(error) => return auth_error(error),
                };
                if caller.epoch != request.session.epoch {
                    return error(RpcErrorCode::Gone);
                }
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                lifecycle_reply::<api::LaunchTerminal>(
                    sessions
                        .launch_authorized(request, Some(self.token.clone()))
                        .await,
                )
            }
            api::Call::StopTerminal(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let Some(sessions) = &self.sessions else {
                    return error(RpcErrorCode::Gone);
                };
                lifecycle_reply::<api::StopTerminal>(
                    self.trust
                        .caller_terminal_stop(&self.token, sessions.clone(), request)
                        .await,
                )
            }
            api::Call::TerminalCursor(()) => {
                match self.trust.caller_control_cursor(&self.token).await {
                    Ok(cursor) => api::TerminalCursor::reply(&cursor)
                        .unwrap_or_else(|_| error(RpcErrorCode::Internal)),
                    Err(error) => auth_error(error),
                }
            }
            api::Call::ControlTerminal(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let prepared = match &request.target {
                    api::TerminalTarget::Bound { resource } => {
                        match self.bind_terminal(&resource.session.panel, Some(resource)) {
                            Ok(target) => crate::terminal_sessions::PreparedCallerControl {
                                observed: None,
                                target,
                            },
                            Err(error) => return error,
                        }
                    }
                    api::TerminalTarget::Resolve { selector } => {
                        let (selection, observed) = match self
                            .terminal_selection(
                                &api::TerminalResolve {
                                    selector: selector.clone(),
                                },
                                match request.action {
                                    cate_protocol::terminal_rpc::TerminalAction::Input {
                                        ..
                                    } => api::TERMINAL_TYPE,
                                    _ => api::TERMINAL_RESIZE,
                                },
                            )
                            .await
                        {
                            Ok(selected) => selected,
                            Err(error) => return error,
                        };
                        let target = match selection.resolution {
                            api::PanelResolution::Resolved { panel, .. } => {
                                match self.bind_terminal(&panel.id, None) {
                                    Ok(target) => target,
                                    Err(error) => return error,
                                }
                            }
                            api::PanelResolution::Rejected { rejection } => {
                                Err(api::ControlRejection::Target { rejection })
                            }
                        };
                        crate::terminal_sessions::PreparedCallerControl {
                            observed: Some(observed),
                            target,
                        }
                    }
                };
                match self
                    .trust
                    .caller_terminal_control(&self.token, request.clone(), prepared)
                    .await
                {
                    Ok(reply) if reply.matches(&request) => api::ControlTerminal::reply(&reply)
                        .unwrap_or_else(|_| error(RpcErrorCode::Internal)),
                    Ok(_) => error(RpcErrorCode::Internal),
                    Err(crate::workspace::CallerTargetError::Native(cause)) => auth_error(cause),
                    Err(crate::workspace::CallerTargetError::Conflict) => {
                        error(RpcErrorCode::Conflict)
                    }
                    Err(crate::workspace::CallerTargetError::Exhausted) => {
                        error(RpcErrorCode::ResourceExhausted)
                    }
                }
            }
            api::Call::ReadTerminal(request) => self.read_terminal(request).await,
            api::Call::OpenEditorFile(request) => self.open_editor_file(request).await,
            api::Call::ActiveEditor(request) => {
                agent_reply::<api::ActiveEditor>(self.active_editor(request).await)
            }
            api::Call::InspectTerminal(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let (selection, observed) = match self
                    .terminal_selection(&request, api::TERMINAL_INSPECT)
                    .await
                {
                    Ok(selected) => selected,
                    Err(error) => return error,
                };
                let mut session = None;
                let mut native = None;
                if let api::PanelResolution::Resolved { panel, .. } = &selection.resolution {
                    let Some(sessions) = &self.sessions else {
                        return error(RpcErrorCode::Gone);
                    };
                    let states = match sessions.snapshot() {
                        Ok(states) => states,
                        Err(crate::TerminalSessionError::Busy) => {
                            return error(RpcErrorCode::ResourceExhausted);
                        }
                        Err(_) => return error(RpcErrorCode::Gone),
                    };
                    session = states.into_iter().find(|s| s.id.panel == panel.id);
                    let Some(state) = &session else {
                        return error(RpcErrorCode::Gone);
                    };
                    if let Some(terminal) = state.terminal {
                        native = match self.trust.caller_terminal_catalog().await {
                            Ok(catalog) => catalog
                                .terminals
                                .into_iter()
                                .find(|t| t.cursor.terminal == terminal),
                            Err(error) => return auth_error(error),
                        };
                    }
                }
                let state = match self
                    .trust
                    .caller_target(&self.token, api::TERMINAL_INSPECT)
                    .await
                {
                    Ok(state) => state,
                    Err(error) => return auth_error(error),
                };
                if state.cursor != observed {
                    return error(RpcErrorCode::Conflict);
                }
                let reply = api::TerminalInspection {
                    selection,
                    session,
                    native,
                };
                if !reply.matches(&request) {
                    return error(RpcErrorCode::Internal);
                }
                api::InspectTerminal::reply(&reply)
                    .unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::Target(()) => match self
                .trust
                .caller_target(&self.token, api::TARGET_READ)
                .await
            {
                Ok(mut state) => {
                    let Ok(document) = self.document.snapshot().await else {
                        return error(RpcErrorCode::Gone);
                    };
                    // A selected panel that closed since is no selection.
                    state
                        .target
                        .take_if(|panel| !document.document.panels.contains_key(panel));
                    api::Target::reply(&state).unwrap_or_else(|_| error(RpcErrorCode::Internal))
                }
                Err(error) => auth_error(error),
            },
            api::Call::Panel(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let state = match self.trust.caller_target(&self.token, api::PANEL_GET).await {
                    Ok(state) => state,
                    Err(error) => return auth_error(error),
                };
                let document = match self.document.snapshot().await {
                    Ok(document) => document,
                    Err(_) => return error(RpcErrorCode::Gone),
                };
                let focus = match self.presence.target_focus() {
                    Ok(focus) => focus,
                    Err(_) => return error(RpcErrorCode::Gone),
                };
                if focus.cursor.epoch != document.epoch
                    || focus.cursor.epoch != state.cursor.caller.epoch
                {
                    return error(RpcErrorCode::Gone);
                }
                let resolution = match api::resolve_panel(
                    &document.document,
                    &state.cursor.caller.panel,
                    state.target.as_ref(),
                    &focus,
                    &request,
                    false,
                ) {
                    Ok(resolution) => resolution,
                    Err(_) => return error(RpcErrorCode::Internal),
                };
                let confirmed = match self.trust.caller_target(&self.token, api::PANEL_GET).await {
                    Ok(state) => state,
                    Err(error) => return auth_error(error),
                };
                if confirmed != state {
                    return error(RpcErrorCode::Conflict);
                }
                let reply = api::PanelReply {
                    caller: state.cursor.caller,
                    sequence: document.sequence,
                    focus: focus.cursor,
                    observed_at_ms: focus.observed_at_ms,
                    resolution,
                };
                if !reply.matches(&request) {
                    return error(RpcErrorCode::Internal);
                }
                api::Panel::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::BrowserEdit(request) => self.edit_browser(request).await,
            api::Call::BrowserDrive(request) => self.drive_browser(request).await,
            api::Call::StoreOutput(request) => self.store_output(request).await,
            api::Call::BrowserTabs(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let command = api::BROWSER_TABS_LIST;
                let state = match self.trust.caller_target(&self.token, command).await {
                    Ok(state) => state,
                    Err(error) => return auth_error(error),
                };
                let document = match self.document.snapshot().await {
                    Ok(document) => document,
                    Err(_) => return error(RpcErrorCode::Gone),
                };
                let focus = match self.presence.target_focus() {
                    Ok(focus) => focus,
                    Err(_) => return error(RpcErrorCode::Gone),
                };
                if focus.cursor.epoch != document.epoch
                    || focus.cursor.epoch != state.cursor.caller.epoch
                {
                    return error(RpcErrorCode::Gone);
                }
                let mut notices = Vec::new();
                let outcome = match api::resolve_panel(
                    &document.document,
                    &state.cursor.caller.panel,
                    state.target.as_ref(),
                    &focus,
                    &request.panel_request(),
                    false,
                ) {
                    Ok(api::PanelResolution::Resolved { panel, source }) => {
                        let Ok(tabs) = cate_model::BrowserPanelState::from_panel(
                            &document.document.panels[&panel.id],
                        ) else {
                            return error(RpcErrorCode::Internal);
                        };
                        let caller = &state.cursor.caller.panel;
                        notices = self.tab_news(caller, &panel.id, &tabs, &tabs, true);
                        api::BrowserTabsOutcome::Listed {
                            panel,
                            source,
                            active_tab: tabs.active_tab,
                            tabs: tabs.tabs,
                        }
                    }
                    Ok(api::PanelResolution::Rejected { rejection }) => {
                        api::BrowserTabsOutcome::Rejected { rejection }
                    }
                    Err(_) => return error(RpcErrorCode::Internal),
                };
                let confirmed = match self.trust.caller_target(&self.token, command).await {
                    Ok(state) => state,
                    Err(error) => return auth_error(error),
                };
                if confirmed != state {
                    return error(RpcErrorCode::Conflict);
                }
                let reply = api::BrowserTabsReply {
                    caller: state.cursor.caller,
                    sequence: document.sequence,
                    focus: focus.cursor,
                    outcome,
                    notices,
                };
                if !reply.matches(&request) {
                    return error(RpcErrorCode::Internal);
                }
                api::BrowserTabs::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::CreatePanel(request) => {
                agent_reply::<api::CreatePanel>(self.create_panel(request).await)
            }
            api::Call::ClosePanel(request) => {
                agent_reply::<api::ClosePanel>(self.close_panel(request).await)
            }
            api::Call::RenamePanel(request) => {
                agent_reply::<api::RenamePanel>(self.rename_panel(request).await)
            }
            api::Call::ListNotes(()) => agent_reply::<api::ListNotes>(self.note_list().await),
            api::Call::AddNote(request) => {
                agent_reply::<api::AddNote>(self.add_note(request).await)
            }
            api::Call::EditNote(request) => {
                agent_reply::<api::EditNote>(self.edit_note(request).await)
            }
            api::Call::RemoveNote(request) => {
                agent_reply::<api::RemoveNote>(self.remove_note(request).await)
            }
            api::Call::ListCanvasSkills(()) => {
                agent_reply::<api::ListCanvasSkills>(self.skill_list().await)
            }
            api::Call::AddCanvasSkill(request) => {
                agent_reply::<api::AddCanvasSkill>(self.add_skill(request).await)
            }
            api::Call::RemoveCanvasSkill(request) => {
                agent_reply::<api::RemoveCanvasSkill>(self.remove_skill(request).await)
            }
            api::Call::ListAreas(()) => agent_reply::<api::ListAreas>(self.area_list().await),
            api::Call::ChangeTarget(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let resolved = if let Some(selector) = &request.selector {
                    let state = match self
                        .trust
                        .caller_target(&self.token, api::TARGET_CHANGE)
                        .await
                    {
                        Ok(state) => state,
                        Err(error) => return auth_error(error),
                    };
                    let document = match self.document.snapshot().await {
                        Ok(document) => document,
                        Err(_) => return error(RpcErrorCode::Gone),
                    };
                    if document.epoch != state.cursor.caller.epoch {
                        return error(RpcErrorCode::Gone);
                    }
                    let focus = api::FocusSnapshot {
                        cursor: cate_protocol::presence_rpc::PresenceCursor {
                            epoch: document.epoch.clone(),
                            revision: 0,
                        },
                        observed_at_ms: 0,
                        entries: vec![],
                    };
                    match api::resolve_panel(
                        &document.document,
                        &state.cursor.caller.panel,
                        None,
                        &focus,
                        &api::PanelRequest {
                            target: Some(selector.clone()),
                            kind: None,
                        },
                        false,
                    ) {
                        Ok(api::PanelResolution::Resolved { panel, .. }) => Ok(Some(panel.id)),
                        Ok(api::PanelResolution::Rejected { rejection }) => Err(rejection),
                        Err(_) => return error(RpcErrorCode::Internal),
                    }
                } else {
                    Ok(None)
                };
                match self
                    .trust
                    .change_caller_target(&self.token, request.clone(), resolved)
                    .await
                {
                    Ok(reply) if reply.matches(&request) => api::ChangeTarget::reply(&reply)
                        .unwrap_or_else(|_| error(RpcErrorCode::Internal)),
                    Ok(_) => error(RpcErrorCode::Internal),
                    Err(crate::workspace::CallerTargetError::Native(cause)) => auth_error(cause),
                    Err(crate::workspace::CallerTargetError::Conflict) => {
                        error(RpcErrorCode::Conflict)
                    }
                    Err(crate::workspace::CallerTargetError::Exhausted) => {
                        error(RpcErrorCode::ResourceExhausted)
                    }
                }
            }
            api::Call::Version(()) => {
                cate_protocol::api::Version::reply(&cate_protocol::VersionInfo::default())
                    .unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            api::Call::Panels(request) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                let caller = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::PANEL_LIST))
                    .await
                {
                    Ok(id) => id,
                    Err(error) => return auth_error(error),
                };
                let snapshot = match self.document.snapshot().await {
                    Ok(s) => s,
                    Err(cate_protocol::DocumentCommandError::LimitExceeded) => {
                        return error(RpcErrorCode::ResourceExhausted);
                    }
                    Err(_) => return error(RpcErrorCode::Gone),
                };
                let focused = match self.presence.target_focus() {
                    Ok(focus) => focus
                        .entries
                        .into_iter()
                        .max_by_key(|seen| seen.order)
                        .map(|seen| seen.panel),
                    Err(_) => return error(RpcErrorCode::Gone),
                };
                let mut panels = snapshot
                    .document
                    .panels
                    .iter()
                    .filter(|(id, _)| request.after.as_ref().is_none_or(|after| *id > after));
                let page: Vec<_> = panels
                    .by_ref()
                    .take(usize::from(request.limit))
                    .map(|(id, panel)| {
                        let root = self.trust.workspace_root();
                        panels::row(root, &snapshot.document, id, panel, focused.as_ref())
                    })
                    .collect();
                let next = panels
                    .next()
                    .and_then(|_| page.last().map(|p| p.id.clone()));
                let confirmed = match self
                    .trust
                    .authorize_cli_caller(&self.token, Some(api::PANEL_LIST))
                    .await
                {
                    Ok(id) => id,
                    Err(error) => return auth_error(error),
                };
                if confirmed != caller || snapshot.epoch != caller.epoch {
                    return error(RpcErrorCode::Gone);
                }
                let reply = api::PanelsReply {
                    caller,
                    epoch: snapshot.epoch.clone(),
                    sequence: snapshot.sequence,
                    panels: page,
                    next,
                };
                if !reply.matches(&request) {
                    return error(RpcErrorCode::Internal);
                }
                api::Panels::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
        }
    }
}
