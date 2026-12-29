//! The runtime's launchable agent CLIs, agent starts in new terminals and
//! which agents work with Cate.

use cate_model::AgentProvider;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    runtime_rpc::{
        ComputerAgentsQuery, ComputerAgentsState, ComputerLimitsProbe, ComputerLimitsQuery,
        MachineSettingChange, MachineSettings, MachineSettingsFeed, SetMachineSetting,
    },
    terminal_rpc::{
        AgentApproval, AgentApprovals, AgentLaunchRequest, AgentLimits, AgentProviders, AgentSetup,
        LaunchAgent, LaunchReply, valid_agent_limits, valid_agent_setups,
    },
};
use serde_json::Value;

const HOOKS: &str = "agentHookInjection";

#[derive(Default)]
pub(super) struct AgentLaunchRequests {
    next: u64,
    queued: Vec<(u64, Message)>,
    providers: Option<u64>,
    launch: Option<(u64, AgentLaunchRequest)>,
    cancel: Vec<u64>,
    provider_result: Option<Result<Vec<AgentProvider>, RpcErrorCode>>,
    launch_result: Option<(AgentLaunchRequest, Result<LaunchReply, RpcErrorCode>)>,
    /// A read or change of `agentHookInjection`, with the value a change
    /// asked for.
    hooks: Option<(u64, Option<Value>)>,
    hooks_result: Option<Result<Value, RpcErrorCode>>,
    /// The install and sign-in probe of every agent CLI.
    setups: Option<u64>,
    setups_result: Option<Result<Vec<AgentSetup>, RpcErrorCode>>,
    /// The subscription limits read of the CLIs that report them.
    limits: Option<u64>,
    limits_result: Option<Result<Vec<AgentLimits>, RpcErrorCode>>,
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

    /// The computer's agent CLIs; an outstanding question already answers it.
    pub(super) fn refresh_setups(&mut self) -> bool {
        if self.setups.is_some() {
            return true;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = ComputerAgentsState::request(id, &ComputerAgentsQuery { refresh: false })
        else {
            return false;
        };
        self.setups = Some(id);
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_setups(&mut self) -> Option<Result<Vec<AgentSetup>, RpcErrorCode>> {
        self.setups_result.take()
    }

    /// The computer's subscription limits; an outstanding read already answers
    /// it. `refresh` asks the CLIs again.
    pub(super) fn refresh_limits(&mut self, refresh: bool) -> bool {
        if self.limits.is_some() {
            return true;
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let Ok(message) = ComputerLimitsProbe::request(id, &ComputerLimitsQuery { refresh }) else {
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

    /// Read which agents work with Cate, or save another choice. One such
    /// request at a time.
    pub(super) fn hooks(&mut self, change: Option<Value>) -> bool {
        if self.hooks.is_some() {
            return change.is_none();
        }
        let Some(id) = self.allocate() else {
            return false;
        };
        let message = match &change {
            Some(value) => SetMachineSetting::request(
                id,
                &MachineSettingChange {
                    key: HOOKS.into(),
                    value: value.clone(),
                },
            ),
            None => MachineSettings::request(id, &()),
        };
        let Ok(message) = message else {
            return false;
        };
        self.hooks = Some((id, change));
        self.queued.push((id, message));
        true
    }

    pub(super) fn take_hooks(&mut self) -> Option<Result<Value, RpcErrorCode>> {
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
            self.hooks.take().map(|(id, _)| id),
            self.setups.take(),
            self.limits.take(),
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
        self.setups_result = None;
        self.limits_result = None;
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
        if let Some((_, asked)) = self.hooks.take_if(|(hooks, _)| *hooks == id) {
            // Both methods answer with a feed of the settings.
            self.hooks_result = Some(match reply {
                Reply::Ok(value) => match (asked, MachineSettings::decode_output(value)) {
                    (Some(asked), Ok(_)) => Ok(asked),
                    (None, Ok(MachineSettingsFeed::Snapshot { mut values, .. })) => {
                        values.remove(HOOKS).ok_or(RpcErrorCode::Internal)
                    }
                    _ => Err(RpcErrorCode::Internal),
                },
                Reply::Error(error) => Err(error.code),
            });
        } else if self.setups == Some(id) {
            self.setups = None;
            self.setups_result = Some(match reply {
                Reply::Ok(value) => ComputerAgentsState::decode_output(value)
                    .ok()
                    .and_then(|answer| answer.agents)
                    .filter(|setups| valid_agent_setups(setups))
                    .ok_or(RpcErrorCode::Internal),
                Reply::Error(error) => Err(error.code),
            });
        } else if self.limits == Some(id) {
            self.limits = None;
            self.limits_result = Some(match reply {
                Reply::Ok(value) => ComputerLimitsProbe::decode_output(value)
                    .ok()
                    .map(|answer| answer.limits)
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
    use cate_protocol::runtime_rpc::{ComputerAgents, ComputerLimits};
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

    fn limits_reply(limits: &[AgentLimits]) -> ComputerLimits {
        ComputerLimits {
            epoch: cate_model::EpochId::new("computer").unwrap(),
            limits: limits.to_vec(),
        }
    }

    fn setups_reply(setups: &[AgentSetup]) -> ComputerAgents {
        ComputerAgents {
            epoch: cate_model::EpochId::new("computer").unwrap(),
            revision: 1,
            agents: Some(setups.to_vec()),
            setups: Vec::new(),
        }
    }

    #[test]
    fn limits_read_coalesces_rejects_a_bad_report_and_clears_on_disconnect() {
        use cate_protocol::terminal_rpc::LimitsUnavailable;
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.refresh_limits(false));
        assert!(lane.refresh_limits(false));
        let id = sent_id(lane.take_request());
        assert_eq!(lane.take_request(), None);
        let limits = vec![AgentLimits {
            account: None,
            provider: AgentProvider::Codex,
            plan: None,
            windows: Vec::new(),
            reset_credits: None,
            unavailable: Some(LimitsUnavailable::ProbeFailed),
        }];
        lane.receive(
            id,
            ComputerLimitsProbe::reply(&limits_reply(&limits)).unwrap(),
        );
        assert_eq!(lane.take_limits(), Some(Ok(limits.clone())));
        // Codex before Claude Code is out of order.
        let mut unordered = limits.clone();
        unordered.push(AgentLimits {
            account: None,
            provider: AgentProvider::ClaudeCode,
            ..limits[0].clone()
        });
        assert!(lane.refresh_limits(false));
        let id = sent_id(lane.take_request());
        lane.receive(
            id,
            ComputerLimitsProbe::reply(&limits_reply(&unordered)).unwrap(),
        );
        assert_eq!(lane.take_limits(), Some(Err(RpcErrorCode::Internal)));
        // A read sent before a disconnect is cancelled and never answers.
        assert!(lane.refresh_limits(false));
        let id = sent_id(lane.take_request());
        lane.cancel();
        assert_eq!(lane.take_request(), Some(Message::Cancel { id }));
        lane.receive(
            id,
            ComputerLimitsProbe::reply(&limits_reply(&limits)).unwrap(),
        );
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
        lane.receive(
            id,
            ComputerAgentsState::reply(&setups_reply(&setups)).unwrap(),
        );
        assert_eq!(lane.take_setups(), Some(Ok(setups.clone())));
        assert!(lane.refresh_setups());
        let id = sent_id(lane.take_request());
        lane.receive(
            id,
            ComputerAgentsState::reply(&setups_reply(&setups[1..])).unwrap(),
        );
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
    fn the_agents_that_work_with_cate_are_read_and_saved_one_at_a_time() {
        use serde_json::json;
        let epoch = EpochId::new("fixture-epoch").unwrap();
        let mut lane = AgentLaunchRequests::default();
        assert!(lane.hooks(None));
        assert!(!lane.hooks(Some(json!({"codex": "off"}))));
        let id = sent_id(lane.take_request());
        let snapshot = MachineSettingsFeed::Snapshot {
            epoch: epoch.clone(),
            revision: 1,
            values: [(HOOKS.to_owned(), json!({"pi": "off"}))]
                .into_iter()
                .collect(),
        };
        lane.receive(id, MachineSettings::reply(&snapshot).unwrap());
        assert_eq!(lane.take_hooks(), Some(Ok(json!({"pi": "off"}))));

        // A change that moved nothing still answers with what was asked.
        assert!(lane.hooks(Some(json!({"codex": "off"}))));
        let id = sent_id(lane.take_request());
        let unchanged = MachineSettingsFeed::Change {
            epoch,
            revision: 1,
            patch: Default::default(),
        };
        lane.receive(id, SetMachineSetting::reply(&unchanged).unwrap());
        assert_eq!(lane.take_hooks(), Some(Ok(json!({"codex": "off"}))));

        assert!(lane.hooks(Some(json!({}))));
        let id = sent_id(lane.take_request());
        lane.receive(
            id,
            Reply::Error(cate_protocol::RpcError {
                code: RpcErrorCode::Conflict,
                message: "machine settings changed outside the runtime".into(),
            }),
        );
        assert_eq!(lane.take_hooks(), Some(Err(RpcErrorCode::Conflict)));
        assert!(lane.hooks(None), "it can be asked again");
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
