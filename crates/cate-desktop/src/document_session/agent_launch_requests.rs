//! The runtime's launchable agent CLIs, agent starts in new terminals and
//! the per-provider hook policy.

use cate_model::AgentProvider;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    agent_rpc::{
        AgentHookTrust, HookModeChange, HookPolicy, HookPolicySnapshot, HookTrust, Interrupt,
        SetHookMode,
    },
    external_api::TerminalResource,
    terminal_rpc::{
        AgentApproval, AgentApprovals, AgentLaunchRequest, AgentLimits, AgentLimitsProbe,
        AgentProviders, AgentSetup, AgentSetups, LaunchAgent, LaunchReply, valid_agent_limits,
        valid_agent_setups,
    },
};

#[derive(Default)]
pub(super) struct AgentLaunchRequests {
    next: u64,
    queued: Vec<(u64, Message)>,
    providers: Option<u64>,
    launch: Option<(u64, AgentLaunchRequest)>,
    cancel: Vec<u64>,
    provider_result: Option<Result<Vec<AgentProvider>, RpcErrorCode>>,
    launch_result: Option<(AgentLaunchRequest, Result<LaunchReply, RpcErrorCode>)>,
    /// A policy read or change; a change answers with the new policy.
    hooks: Option<u64>,
    hooks_result: Option<Result<HookPolicySnapshot, RpcErrorCode>>,
    interrupt: Option<(u64, TerminalResource)>,
    interrupt_result: Option<(TerminalResource, Result<(), RpcErrorCode>)>,
    /// The install and sign-in probe of every agent CLI.
    setups: Option<u64>,
    setups_result: Option<Result<Vec<AgentSetup>, RpcErrorCode>>,
    /// The subscription limits read of the CLIs that report them.
    limits: Option<u64>,
    limits_result: Option<Result<Vec<AgentLimits>, RpcErrorCode>>,
    /// Whether Codex trusts Cate's hooks for one agent terminal.
    hook_trust: Option<(u64, TerminalResource)>,
    hook_trust_result: Option<(TerminalResource, Result<AgentHookTrust, RpcErrorCode>)>,
    /// How Codex answers permission checks in the workspace checkout.
    approval: Option<u64>,
    approval_result: Option<Result<AgentApproval, RpcErrorCode>>,
}

impl AgentLaunchRequests {
    fn allocate(&mut self) -> Option<u64> {
        let id = self.next.checked_add(1)?;
        self.next = id;
        Some(id)
    }

    /// Ask for the current list; an outstanding query already answers it.
    pub(super) fn refresh_providers(&mut self) -> bool {
        if self.providers.is_some() {
            return true;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = AgentProviders::request(id, &()) else {
            return false;
        };
        self.providers = Some(id);
        self.queued.push((id, message));
        true
    }

    /// Probe the agent CLIs; an outstanding probe already answers it.
    pub(super) fn refresh_setups(&mut self) -> bool {
        if self.setups.is_some() {
            return true;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = AgentSetups::request(id, &()) else {
            return false;
        };
        self.setups = Some(id);
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_setups(&mut self) -> Option<Result<Vec<AgentSetup>, RpcErrorCode>> {
        self.setups_result.take()
    }

    /// Read the subscription limits; an outstanding read already answers it.
    pub(super) fn refresh_limits(&mut self) -> bool {
        if self.limits.is_some() {
            return true;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = AgentLimitsProbe::request(id, &()) else {
            return false;
        };
        self.limits = Some(id);
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_limits(&mut self) -> Option<Result<Vec<AgentLimits>, RpcErrorCode>> {
        self.limits_result.take()
    }

    /// Read Codex's approval mode; an outstanding read already answers it.
    pub(super) fn refresh_approval(&mut self) -> bool {
        if self.approval.is_some() {
            return true;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = AgentApprovals::request(id, &()) else {
            return false;
        };
        self.approval = Some(id);
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_approval(&mut self) -> Option<Result<AgentApproval, RpcErrorCode>> {
        self.approval_result.take()
    }

    /// Read the hook policy, or change one provider's mode against the
    /// policy the user saw. One policy request at a time.
    pub(super) fn hooks(&mut self, change: Option<HookModeChange>) -> bool {
        if self.hooks.is_some() {
            return change.is_none();
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let message = match &change {
            Some(change) => SetHookMode::request(id, change),
            None => HookPolicy::request(id, &()),
        };
        let Ok(message) = message else {
            return false;
        };
        self.hooks = Some(id);
        self.queued.push((id, message));
        true
    }

    /// Stop the agent's running turn; one stop at a time.
    pub(super) fn interrupt(&mut self, target: TerminalResource) -> bool {
        if self.interrupt.is_some() || !target.valid() {
            return false;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = Interrupt::request(id, &target) else {
            return false;
        };
        self.interrupt = Some((id, target));
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_interrupt(
        &mut self,
    ) -> Option<(TerminalResource, Result<(), RpcErrorCode>)> {
        self.interrupt_result.take()
    }

    /// Ask whether Codex trusts Cate's hooks for an agent terminal; one
    /// read at a time.
    pub(super) fn hook_trust(&mut self, target: TerminalResource) -> bool {
        if self.hook_trust.is_some() || !target.valid() {
            return false;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = HookTrust::request(id, &target) else {
            return false;
        };
        self.hook_trust = Some((id, target));
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_hook_trust(
        &mut self,
    ) -> Option<(TerminalResource, Result<AgentHookTrust, RpcErrorCode>)> {
        self.hook_trust_result.take()
    }

    pub(super) fn take_hooks(&mut self) -> Option<Result<HookPolicySnapshot, RpcErrorCode>> {
        self.hooks_result.take()
    }

    /// One start at a time: a second pick waits for the first reply.
    pub(super) fn launch(&mut self, request: AgentLaunchRequest) -> bool {
        if self.launch.is_some() || !request.valid() {
            return false;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = LaunchAgent::request(id, &request) else {
            return false;
        };
        self.launch = Some((id, request));
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.pop() {
            return Some(Message::Cancel { id });
        }
        (!self.queued.is_empty()).then(|| self.queued.remove(0).1)
    }

    /// Disconnect: drop answers that would describe a previous runtime.
    pub(super) fn cancel(&mut self) {
        let sent = |id: u64, queued: &[(u64, Message)]| !queued.iter().any(|(q, _)| *q == id);
        for id in [
            self.providers.take(),
            self.launch.take().map(|(id, _)| id),
            self.hooks.take(),
            self.interrupt.take().map(|(id, _)| id),
            self.setups.take(),
            self.limits.take(),
            self.hook_trust.take().map(|(id, _)| id),
            self.approval.take(),
        ]
        .into_iter()
        .flatten()
        {
            if sent(id, &self.queued) {
                self.cancel.push(id);
            }
        }
        self.queued.clear();
        self.provider_result = None;
        self.launch_result = None;
        self.hooks_result = None;
        self.interrupt_result = None;
        self.setups_result = None;
        self.limits_result = None;
        self.hook_trust_result = None;
        self.approval_result = None;
    }

    pub(super) fn expire(&mut self, id: u64) {
        self.receive(
            id,
            Reply::Error(cate_protocol::RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: String::new(),
            }),
        );
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if self
            .interrupt
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            let (_, target) = self.interrupt.take().expect("pending interrupt");
            let result = match reply {
                Reply::Ok(_) => Ok(()),
                Reply::Error(error) => Err(error.code),
            };
            self.interrupt_result = Some((target, result));
        } else if self
            .hook_trust
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            let (_, target) = self.hook_trust.take().expect("pending hook trust");
            let result = match reply {
                Reply::Ok(value) => {
                    HookTrust::decode_output(value).map_err(|_| RpcErrorCode::Internal)
                }
                Reply::Error(error) => Err(error.code),
            };
            self.hook_trust_result = Some((target, result));
        } else if self.hooks == Some(id) {
            self.hooks = None;
            // Both methods answer with the policy snapshot.
            self.hooks_result = Some(match reply {
                Reply::Ok(value) => {
                    HookPolicy::decode_output(value).map_err(|_| RpcErrorCode::Internal)
                }
                Reply::Error(error) => Err(error.code),
            });
        } else if self.setups == Some(id) {
            self.setups = None;
            self.setups_result = Some(match reply {
                Reply::Ok(value) => AgentSetups::decode_output(value)
                    .ok()
                    .filter(|setups| valid_agent_setups(setups))
                    .ok_or(RpcErrorCode::Internal),
                Reply::Error(error) => Err(error.code),
            });
        } else if self.limits == Some(id) {
            self.limits = None;
            self.limits_result = Some(match reply {
                Reply::Ok(value) => AgentLimitsProbe::decode_output(value)
                    .ok()
                    .filter(|limits| valid_agent_limits(limits))
                    .ok_or(RpcErrorCode::Internal),
                Reply::Error(error) => Err(error.code),
            });
        } else if self.approval == Some(id) {
            self.approval = None;
            self.approval_result = Some(match reply {
                Reply::Ok(value) => AgentApprovals::decode_output(value)
                    .ok()
                    .filter(AgentApproval::valid)
                    .ok_or(RpcErrorCode::Internal),
                Reply::Error(error) => Err(error.code),
            });
        } else if self.providers == Some(id) {
            self.providers = None;
            self.provider_result = Some(match reply {
                Reply::Ok(value) => {
                    AgentProviders::decode_output(value).map_err(|_| RpcErrorCode::Internal)
                }
                Reply::Error(error) => Err(error.code),
            });
        } else if self
            .launch
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            let (_, request) = self.launch.take().expect("pending launch");
            let result = match reply {
                Reply::Ok(value) => LaunchAgent::decode_output(value)
                    .ok()
                    .filter(|reply| {
                        reply.session == request.terminal.session
                            && reply.operation == request.terminal.operation
                    })
                    .ok_or(RpcErrorCode::Internal),
                Reply::Error(error) => Err(error.code),
            };
            self.launch_result = Some((request, result));
        }
    }

    pub(super) fn take_providers(&mut self) -> Option<Result<Vec<AgentProvider>, RpcErrorCode>> {
        self.provider_result.take()
    }

    pub(super) fn take_launch(
        &mut self,
    ) -> Option<(AgentLaunchRequest, Result<LaunchReply, RpcErrorCode>)> {
        self.launch_result.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        terminal_rpc::{LaunchOutcome, LaunchPalette, SessionId, ShellLaunchRequest},
        terminal_screen::Size,
    };

    fn request(operation: u64) -> AgentLaunchRequest {
        AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: ShellLaunchRequest {
                session: SessionId {
                    epoch: EpochId::new("fixture-epoch").unwrap(),
                    panel: PanelId::new("fixture-terminal").unwrap(),
                    generation: 1,
                },
                operation,
                size: Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 256,
                palette: LaunchPalette {
                    ansi: [[0; 3]; 16],
                    foreground: [255; 3],
                    background: [0; 3],
                    cursor: [255; 3],
                },
            },
        }
    }

    fn sent_id(message: Option<Message>) -> u64 {
        match message {
            Some(Message::Request { id, .. }) => id,
            other => panic!("expected a request, got {other:?}"),
        }
    }

    #[test]
    fn provider_query_coalesces_and_reports_the_runtime_list() {
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.refresh_providers());
        assert!(lane.refresh_providers());
        let id = sent_id(lane.take_request());
        assert_eq!(lane.take_request(), None);
        let providers = vec![AgentProvider::ClaudeCode, AgentProvider::Codex];
        lane.receive(id, AgentProviders::reply(&providers).unwrap());
        assert_eq!(lane.take_providers(), Some(Ok(providers)));
        assert!(lane.refresh_providers());
        let id = sent_id(lane.take_request());
        lane.expire(id);
        assert_eq!(
            lane.take_providers(),
            Some(Err(RpcErrorCode::DeadlineExceeded))
        );
    }

    #[test]
    fn approval_read_coalesces_and_rejects_a_detail_with_control_characters() {
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.refresh_approval());
        assert!(lane.refresh_approval());
        let id = sent_id(lane.take_request());
        assert_eq!(lane.take_request(), None);
        let read = AgentApproval {
            mode: cate_model::AgentApprovalMode::Manual,
            detail: "Codex default: approvals_reviewer = user".into(),
        };
        lane.receive(id, AgentApprovals::reply(&read).unwrap());
        assert_eq!(lane.take_approval(), Some(Ok(read.clone())));
        assert!(lane.refresh_approval());
        let id = sent_id(lane.take_request());
        let bad = AgentApproval {
            detail: "line\nbreak".into(),
            ..read
        };
        lane.receive(id, AgentApprovals::reply(&bad).unwrap());
        assert_eq!(lane.take_approval(), Some(Err(RpcErrorCode::Internal)));
    }

    #[test]
    fn limits_read_coalesces_rejects_a_bad_report_and_clears_on_disconnect() {
        use cate_protocol::terminal_rpc::LimitsUnavailable;
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.refresh_limits());
        assert!(lane.refresh_limits());
        let id = sent_id(lane.take_request());
        assert_eq!(lane.take_request(), None);
        let limits = vec![AgentLimits {
            provider: AgentProvider::Codex,
            plan: None,
            windows: Vec::new(),
            reset_credits: None,
            unavailable: Some(LimitsUnavailable::ProbeFailed),
        }];
        lane.receive(id, AgentLimitsProbe::reply(&limits).unwrap());
        assert_eq!(lane.take_limits(), Some(Ok(limits.clone())));
        // Codex before Claude Code is out of order.
        let mut unordered = limits.clone();
        unordered.push(AgentLimits {
            provider: AgentProvider::ClaudeCode,
            ..limits[0].clone()
        });
        assert!(lane.refresh_limits());
        let id = sent_id(lane.take_request());
        lane.receive(id, AgentLimitsProbe::reply(&unordered).unwrap());
        assert_eq!(lane.take_limits(), Some(Err(RpcErrorCode::Internal)));
        // A read sent before a disconnect is cancelled and never answers.
        assert!(lane.refresh_limits());
        let id = sent_id(lane.take_request());
        lane.cancel();
        assert_eq!(lane.take_request(), Some(Message::Cancel { id }));
        lane.receive(id, AgentLimitsProbe::reply(&limits).unwrap());
        assert_eq!(lane.take_limits(), None);
    }

    #[test]
    fn setup_probe_coalesces_and_rejects_an_incomplete_report() {
        use cate_protocol::terminal_rpc::{AgentInstallation, AgentSignIn};
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.refresh_setups());
        assert!(lane.refresh_setups());
        let id = sent_id(lane.take_request());
        assert_eq!(lane.take_request(), None);
        let setups: Vec<_> = AgentProvider::ALL
            .into_iter()
            .map(|provider| AgentSetup {
                provider,
                installation: AgentInstallation::Missing,
                sign_in: AgentSignIn::Unknown,
            })
            .collect();
        lane.receive(id, AgentSetups::reply(&setups).unwrap());
        assert_eq!(lane.take_setups(), Some(Ok(setups.clone())));
        assert!(lane.refresh_setups());
        let id = sent_id(lane.take_request());
        lane.receive(id, AgentSetups::reply(&setups[1..].to_vec()).unwrap());
        assert_eq!(lane.take_setups(), Some(Err(RpcErrorCode::Internal)));
    }

    #[test]
    fn launch_admits_one_start_and_matches_the_receipt() {
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.launch(request(1)));
        assert!(!lane.launch(request(2)));
        let id = sent_id(lane.take_request());
        // A receipt for a different operation is not this start's answer.
        let stray = LaunchReply {
            session: request(1).terminal.session,
            operation: 7,
            outcome: LaunchOutcome::Started { terminal: 3 },
        };
        lane.receive(id, LaunchAgent::reply(&stray).unwrap());
        assert!(lane.take_launch() == Some((request(1), Err(RpcErrorCode::Internal))));
        assert!(lane.launch(request(2)));
        let id = sent_id(lane.take_request());
        let started = LaunchReply {
            session: request(2).terminal.session,
            operation: 2,
            outcome: LaunchOutcome::Started { terminal: 3 },
        };
        lane.receive(id, LaunchAgent::reply(&started).unwrap());
        assert!(lane.take_launch() == Some((request(2), Ok(started))));
    }

    #[test]
    fn hook_policy_reads_and_changes_one_at_a_time() {
        use cate_model::AgentHookMode;
        use cate_protocol::agent_rpc::HookPolicyCursor;
        let cursor = HookPolicyCursor {
            epoch: EpochId::new("fixture-epoch").unwrap(),
            revision: 1,
        };
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.hooks(None));
        let change = HookModeChange {
            expected: cursor.clone(),
            provider: AgentProvider::Codex,
            mode: AgentHookMode::Off,
        };
        assert!(!lane.hooks(Some(change.clone())));
        let id = sent_id(lane.take_request());
        let policy = HookPolicySnapshot {
            cursor: cursor.clone(),
            overrides: Default::default(),
        };
        lane.receive(id, HookPolicy::reply(&policy).unwrap());
        assert_eq!(lane.take_hooks(), Some(Ok(policy)));
        assert!(lane.hooks(Some(change)));
        let id = sent_id(lane.take_request());
        let changed = HookPolicySnapshot {
            cursor: HookPolicyCursor {
                revision: 2,
                ..cursor
            },
            overrides: [(AgentProvider::Codex, AgentHookMode::Off)].into(),
        };
        lane.receive(id, SetHookMode::reply(&changed).unwrap());
        assert_eq!(lane.take_hooks(), Some(Ok(changed)));
    }

    #[test]
    fn refused_hook_change_can_be_retried_from_the_confirmed_sparse_policy() {
        use cate_model::AgentHookMode;
        use cate_protocol::agent_rpc::HookPolicyCursor;

        let epoch = EpochId::new("fixture-epoch").unwrap();
        let policy = HookPolicySnapshot {
            cursor: HookPolicyCursor {
                epoch: epoch.clone(),
                revision: 3,
            },
            overrides: [
                (AgentProvider::Codex, AgentHookMode::Off),
                (AgentProvider::ClaudeCode, AgentHookMode::On),
            ]
            .into(),
        };
        let mut lane = AgentLaunchRequests::default();
        let change = HookModeChange {
            expected: HookPolicyCursor { epoch, revision: 2 },
            provider: AgentProvider::Codex,
            mode: AgentHookMode::Auto,
        };
        assert!(lane.hooks(Some(change.clone())));
        let refused = sent_id(lane.take_request());
        lane.receive(
            refused,
            Reply::Error(cate_protocol::RpcError {
                code: RpcErrorCode::Conflict,
                message: "workspace hook settings changed".into(),
            }),
        );
        assert_eq!(lane.take_hooks(), Some(Err(RpcErrorCode::Conflict)));
        assert_eq!(lane.take_request(), None);

        assert!(lane.hooks(None));
        let read = sent_id(lane.take_request());
        lane.receive(read, HookPolicy::reply(&policy).unwrap());
        assert_eq!(lane.take_hooks(), Some(Ok(policy.clone())));

        let retry = HookModeChange {
            expected: policy.cursor.clone(),
            ..change
        };
        assert!(lane.hooks(Some(retry.clone())));
        let Some(Message::Request { id, method, params }) = lane.take_request() else {
            panic!("expected an exact hook update");
        };
        assert_eq!(method, SetHookMode::SPEC.name);
        assert_eq!(SetHookMode::decode_params(params).unwrap(), retry);
        assert_ne!(id, refused);
        let confirmed = HookPolicySnapshot {
            cursor: HookPolicyCursor {
                revision: 4,
                ..policy.cursor
            },
            overrides: [(AgentProvider::ClaudeCode, AgentHookMode::On)].into(),
        };
        lane.receive(id, SetHookMode::reply(&confirmed).unwrap());
        assert_eq!(lane.take_hooks(), Some(Ok(confirmed)));
    }

    #[test]
    fn every_provider_sign_in_uses_an_exact_terminal_action_without_a_prompt() {
        use cate_protocol::terminal_rpc::AgentSetupAction;

        let mut lane = AgentLaunchRequests::default();
        for (index, provider) in AgentProvider::ALL.into_iter().enumerate() {
            let operation = index as u64 + 1;
            let sign_in = AgentLaunchRequest {
                provider,
                setup: Some(AgentSetupAction::SignIn),
                ..request(operation)
            };
            assert!(!lane.launch(AgentLaunchRequest {
                prompt: Some("not a setup input".into()),
                ..sign_in.clone()
            }));
            assert_eq!(lane.take_request(), None);
            assert!(lane.launch(sign_in.clone()));
            let Some(Message::Request { id, method, params }) = lane.take_request() else {
                panic!("expected an agent setup request");
            };
            assert_eq!(method, LaunchAgent::SPEC.name);
            let decoded = LaunchAgent::decode_params(params).unwrap();
            assert_eq!(decoded.provider, provider);
            assert_eq!(decoded.setup, Some(AgentSetupAction::SignIn));
            assert_eq!(decoded.prompt, None);
            assert_eq!(decoded.terminal.session, sign_in.terminal.session);
            assert_eq!(decoded.terminal.operation, operation);
            let started = LaunchReply {
                session: decoded.terminal.session,
                operation,
                outcome: LaunchOutcome::Started {
                    terminal: operation,
                },
            };
            lane.receive(id, LaunchAgent::reply(&started).unwrap());
            assert!(lane.take_launch() == Some((sign_in, Ok(started))));
        }
    }

    #[test]
    fn interrupt_admits_one_stop_and_reports_its_terminal() {
        let target = TerminalResource {
            session: request(1).terminal.session,
            terminal: 3,
        };
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.interrupt(target.clone()));
        assert!(!lane.interrupt(target.clone()));
        let id = sent_id(lane.take_request());
        lane.receive(id, Interrupt::reply(&()).unwrap());
        assert!(lane.take_interrupt() == Some((target, Ok(()))));
    }

    #[test]
    fn hook_trust_reads_one_terminal_at_a_time_and_reports_it() {
        let target = TerminalResource {
            session: request(1).terminal.session,
            terminal: 3,
        };
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.hook_trust(target.clone()));
        assert!(!lane.hook_trust(target.clone()));
        let id = sent_id(lane.take_request());
        lane.receive(
            id,
            HookTrust::reply(&AgentHookTrust::ApprovalRequired).unwrap(),
        );
        assert_eq!(
            lane.take_hook_trust(),
            Some((target.clone(), Ok(AgentHookTrust::ApprovalRequired)))
        );
        assert!(lane.hook_trust(target.clone()));
        lane.cancel();
        assert!(matches!(
            lane.take_request(),
            Some(Message::Cancel { .. }) | None
        ));
        assert_eq!(lane.take_hook_trust(), None);
    }

    #[test]
    fn disconnect_cancels_sent_requests_and_forgets_answers() {
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.refresh_providers());
        let sent = sent_id(lane.take_request());
        assert!(lane.launch(request(1)));
        lane.cancel();
        assert_eq!(lane.take_request(), Some(Message::Cancel { id: sent }));
        assert_eq!(lane.take_request(), None);
        lane.receive(sent, AgentProviders::reply(&vec![]).unwrap());
        assert_eq!(lane.take_providers(), None);
    }
}
