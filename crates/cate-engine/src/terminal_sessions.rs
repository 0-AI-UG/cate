use crate::{
    DocumentCommit, DocumentGuard, TerminalOptions, TerminalWork, TrustError, TrustHandle,
    TrustedProcess, TrustedProcessError, TrustedProcessSpec, workspace::GUARD_BUSY,
};
use cate_foundation::NativePtySize;
use cate_model::{
    AgentProvider, Change, Discard, Document, DocumentError, Panel, PanelId, PanelKind,
    TERMINAL_DEFINITION, WorktreeId, WorktreeStatus,
};
use cate_protocol::{CloseBlocker, ClosingAgent, ClosingWork, trust_rpc::TrustHealth};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
mod agent_approval;
pub(crate) use agent_approval::{ApprovalCache, codex_approval_mode};
pub use agent_approval::{CodexApproval, read_codex_approval};
pub(crate) mod agent_discovery;
mod agent_hook_trust;
pub(crate) use agent_hook_trust::{AgentHookTrust, CodexHookProbe, codex_hook_trust};
pub(crate) mod agent_limits;
pub(crate) mod agent_setup;
mod continuation;
pub(crate) mod login;
mod moves;
mod retention;
mod returns;
pub use login::{
    LoginCaptureFailure, LoginCaptureOutcome, LoginCaptureRequest, LoginCaptureSummary,
};
pub const MAX_TERMINAL_SESSIONS: usize = cate_protocol::terminal_rpc::MAX_SESSIONS;
pub(crate) const RESUME_PROVIDERS: [AgentProvider; 4] = [
    AgentProvider::ClaudeCode,
    AgentProvider::Codex,
    AgentProvider::OpenCode,
    AgentProvider::Pi,
];
use cate_protocol::terminal_rpc as rpc;
pub use cate_protocol::terminal_rpc::{
    SessionId as TerminalSessionId, SessionInfo as TerminalSessionInfo,
    SessionState as TerminalSessionState,
};

/// Provider executable and environment selected by the trusted host.
pub struct AgentLaunch {
    pub provider: cate_model::AgentProvider,
    pub executable: std::path::PathBuf,
    pub environment: BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    pub prompt: Option<String>,
    /// Native bridge path for installing hooks under the saved workspace policy.
    pub hook_bridge: Option<std::path::PathBuf>,
}
/// A launch target supplied by the runtime's host configuration.
#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentLaunchProfile {
    pub executable: std::path::PathBuf,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    pub hook_bridge: Option<std::path::PathBuf>,
}
#[derive(Debug)]
pub enum TerminalSessionError {
    NotReady,
    Stopped,
    Busy,
    Stale,
    Conflict,
    InvalidCommand,
    ShellUnavailable,
    Capacity,
    Native(TrustedProcessError),
}
impl std::fmt::Display for TerminalSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("terminal session unavailable")
    }
}
impl std::error::Error for TerminalSessionError {}
enum Status {
    Idle,
    Starting,
    Resource(TrustedProcess),
    Unsupported,
}
struct Slot {
    id: TerminalSessionId,
    worktree: Option<WorktreeId>,
    open: Arc<AtomicBool>,
    screen_open: Mutex<tokio::sync::watch::Sender<bool>>,
    status: Mutex<Status>,
    launch_open: Arc<AtomicBool>,
    stop_requested: AtomicBool,
    launch: Mutex<Option<LaunchRecord>>,
    continuation: Mutex<Option<continuation::Record>>,
    stop: Mutex<Option<StopRecord>>,
    restored_from: Option<cate_model::TerminalCloseReceipt>,
    restored_command: bool,
    /// Created by `cate agent start`: only its agent may launch here, so a
    /// viewer's automatic shell start cannot take the new terminal first.
    agent_reserved: AtomicBool,
    /// The panel came back, by Undo or with the runtime, and the agent that
    /// ran in it continues.
    returning: AtomicBool,
    /// An agent's installer or sign-in, whose end Settings reads.
    setup: AtomicBool,
    setup_ended: AtomicBool,
    /// An agent that ran in the panel's previous checkout and starts here.
    moving: Mutex<Option<moves::Moving>>,
}
impl Slot {
    fn caller(&self) -> crate::workspace::CallerScope {
        crate::workspace::CallerScope {
            session: self.id.clone(),
            open: self.open.clone(),
            screen_open: Some(self.screen_subscription()),
            durable_incarnation: None,
        }
    }
    fn new(id: TerminalSessionId, panel: &Panel, document: &Document) -> Self {
        let unsupported = (TERMINAL_DEFINITION.validate_fields)(&panel.fields).is_err()
            || terminal_binding(document, panel).is_some_and(|(_, path)| path.is_none());
        Self {
            id,
            worktree: panel.worktree.clone(),
            open: Arc::new(AtomicBool::new(true)),
            screen_open: Mutex::new(tokio::sync::watch::channel(true).0),
            launch_open: Arc::new(AtomicBool::new(true)),
            stop_requested: AtomicBool::new(false),
            launch: Mutex::new(None),
            continuation: Mutex::new(None),
            stop: Mutex::new(None),
            restored_from: None,
            restored_command: false,
            agent_reserved: AtomicBool::new(false),
            returning: AtomicBool::new(false),
            setup: AtomicBool::new(false),
            setup_ended: AtomicBool::new(false),
            moving: Mutex::new(None),
            status: Mutex::new(if unsupported {
                Status::Unsupported
            } else {
                Status::Idle
            }),
        }
    }
    fn retire(&self) {
        drop(self.take_retired());
    }
    fn take_retired(&self) -> Status {
        self.open.store(false, Ordering::Release);
        self.screen_open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send_replace(false);
        self.launch_open.store(false, Ordering::Release);
        self.stop_requested.store(true, Ordering::Release);
        std::mem::replace(
            &mut *self.status.lock().unwrap_or_else(|p| p.into_inner()),
            Status::Idle,
        )
    }

    fn screen_subscription(&self) -> tokio::sync::watch::Receiver<bool> {
        self.screen_open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .subscribe()
    }

    fn transfer_screen(&self, process: &TrustedProcess) {
        let mut lifetime = self.screen_open.lock().unwrap_or_else(|p| p.into_inner());
        lifetime.send_replace(false);
        let (open, subscription) = tokio::sync::watch::channel(self.open.load(Ordering::Acquire));
        *lifetime = open;
        process.reopen_screen(subscription);
    }
}
struct State {
    open: Arc<AtomicBool>,
    shell_sealed: bool,
    login: Option<login::CaptureRecord>,
    startup_login: Option<(std::path::PathBuf, std::time::Duration)>,
    shell: Option<crate::terminal_shell::ResolvedTerminalShell>,
    /// The computer whose login environment the shell still has to take.
    computer: Option<crate::computer_agents::ComputerAgentsOwner>,
    computer_login_merged: bool,
    agent_launches: Option<BTreeMap<cate_model::AgentProvider, AgentLaunchProfile>>,
    agent_discovery: Option<agent_discovery::Discovery>,
    discovery_capture_started: bool,
    agent_setup_running: bool,
    agent_limits_running: bool,
    trust: Option<TrustHandle>,
    document: Option<crate::DocumentHandle>,
    sessions: BTreeMap<PanelId, Arc<Slot>>,
    removed: BTreeMap<PanelId, retention::RemovedTerminal>,
    /// When each panel was closed with an agent running in it.
    closed_agents: BTreeMap<PanelId, std::time::Instant>,
    next: u64,
    busy: bool,
    stopped: bool,
    overflow: bool,
    /// A shell follows every command and agent that ends.
    continues: bool,
    notifications: Option<crate::workspace_notifications::WorkspaceNotifications>,
}
impl State {
    /// The host catalog, or the providers last discovered on the shell's PATH.
    fn agent_profiles(&self) -> Option<&BTreeMap<AgentProvider, AgentLaunchProfile>> {
        self.agent_launches.as_ref().or(self
            .agent_discovery
            .as_ref()
            .map(|discovery| &discovery.found))
    }

    /// Discovery whose startup login capture has not settled. A capture
    /// that failed for good leaves the shell's own environment in place.
    fn discovery_awaits_login(&self) -> bool {
        if self.agent_launches.is_none()
            && self.agent_discovery.is_some()
            && self.computer.is_some()
            && !self.computer_login_merged
        {
            return true;
        }
        self.agent_launches.is_none()
            && self.agent_discovery.is_some()
            && self.startup_login.is_some()
            && !self
                .login
                .as_ref()
                .is_some_and(|record| match record.outcome() {
                    LoginCaptureOutcome::Captured { .. } => true,
                    LoginCaptureOutcome::Failed { reason } => !matches!(
                        reason,
                        LoginCaptureFailure::Untrusted
                            | LoginCaptureFailure::Gone
                            | LoginCaptureFailure::Stopped
                    ),
                    LoginCaptureOutcome::Pending => false,
                })
    }

    /// The agent CLIs a terminal that starts now sets its checkout up for.
    fn agent_clis(&mut self) -> crate::workspace::AgentClis {
        self.refresh_agent_discovery();
        let profiles = self.agent_profiles().into_iter().flatten();
        crate::workspace::AgentClis {
            // A folder alone puts an agent in use, with no CLI found at all.
            bridge: self
                .agent_discovery
                .as_ref()
                .and_then(agent_discovery::Discovery::hook_bridge)
                .or_else(|| {
                    profiles
                        .clone()
                        .find_map(|(_, profile)| profile.hook_bridge.clone())
                }),
            codex: profiles
                .clone()
                .find(|(provider, _)| **provider == AgentProvider::Codex)
                .map(|(_, profile)| profile.executable.clone()),
            installed: profiles.map(|(provider, _)| *provider).collect(),
        }
    }

    fn refresh_agent_discovery(&mut self) {
        if let Some(discovery) = &mut self.agent_discovery {
            discovery.refresh(self.shell.as_ref().map(|shell| shell.environment()));
        }
    }
}
/// Runtime panel ownership, independent of views and control connections.
#[derive(Clone)]
pub struct TerminalSessions(Arc<Mutex<State>>);
pub(crate) struct CallerTerminalBinding {
    pub resource: cate_protocol::external_api::TerminalResource,
    pub open: Arc<AtomicBool>,
}
pub(crate) struct PreparedCallerControl {
    pub observed: Option<cate_protocol::external_api::TargetCursor>,
    pub target: Result<CallerTerminalBinding, cate_protocol::external_api::ControlRejection>,
}
/// Composition-root lifetime, separate from clonable observation/action ports.
pub(crate) struct TerminalOwner(pub(crate) TerminalSessions);
impl Drop for TerminalOwner {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

impl TerminalSessions {
    pub(crate) fn configure_agent_launches(
        &self,
        profiles: BTreeMap<cate_model::AgentProvider, AgentLaunchProfile>,
    ) -> Result<(), TerminalSessionError> {
        let executable = |path: &std::path::Path| {
            crate::terminal_shell::absolute(path)
                && std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
                && rustix::fs::accessat(
                    rustix::fs::CWD,
                    path,
                    rustix::fs::Access::EXEC_OK,
                    rustix::fs::AtFlags::EACCESS,
                )
                .is_ok()
        };
        for (provider, profile) in &profiles {
            let spec = TrustedProcessSpec {
                program: profile.executable.clone(),
                args: Vec::new(),
                environment: profile
                    .environment
                    .iter()
                    .map(|(key, value)| (key.into(), value.into()))
                    .collect(),
            };
            if profile
                .executable
                .file_name()
                .and_then(|name| name.to_str())
                != Some(provider.definition().executable)
                || !executable(&profile.executable)
                || profile
                    .hook_bridge
                    .as_deref()
                    .is_some_and(|bridge| !executable(bridge))
                || profile.environment.contains_key("CATE_SOCKET")
                || profile.environment.contains_key("CATE_TOKEN")
                || !spec.valid()
            {
                return Err(TerminalSessionError::InvalidCommand);
            }
        }
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        if state.agent_launches.is_some() || state.agent_discovery.is_some() {
            return Err(TerminalSessionError::Conflict);
        }
        state.agent_launches = Some(profiles);
        Ok(())
    }

    /// Without a host catalog, offer the provider CLIs on the shell's PATH.
    /// Use the computer's login environment instead of capturing one here.
    pub(crate) fn use_computer(&self, computer: crate::computer_agents::ComputerAgentsOwner) {
        {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            state.computer = Some(computer);
            state.computer_login_merged = false;
        }
        let sessions = self.clone();
        tokio::spawn(async move { sessions.merge_computer_login().await });
    }

    /// Waits for the computer's capture and takes it into this shell, once.
    pub(super) async fn merge_computer_login(&self) {
        let computer = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            state
                .computer
                .clone()
                .filter(|_| !state.computer_login_merged)
        };
        let Some(computer) = computer else {
            return;
        };
        let captured = computer.captured().await;
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if std::mem::replace(&mut state.computer_login_merged, true) || state.shell_sealed {
            return;
        }
        if let (Some(captured), Some(shell)) = (captured, state.shell.as_mut()) {
            // Too much for a process: the shell's own environment stays.
            let _ = shell.merge_login(captured.as_ref().clone());
        }
    }

    pub(crate) fn enable_agent_discovery(
        &self,
        hook_bridge: Option<std::path::PathBuf>,
    ) -> Result<(), TerminalSessionError> {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        if state.agent_launches.is_some() || state.agent_discovery.is_some() {
            return Err(TerminalSessionError::Conflict);
        }
        state.agent_discovery = Some(agent_discovery::Discovery::new(hook_bridge));
        Ok(())
    }

    /// Discovered providers come from the captured login PATH: until that
    /// capture completed the list would be the pre-login PATH's, so the
    /// caller hears Busy and the capture starts once the workspace is trusted.
    pub(crate) fn agent_providers(
        &self,
    ) -> Result<Vec<cate_model::AgentProvider>, TerminalSessionError> {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let trust = ready(&state)?.clone();
        if state.discovery_awaits_login() {
            if trust.current().trusted && !state.discovery_capture_started {
                state.discovery_capture_started = true;
                let sessions = self.clone();
                let epoch = trust.current().cursor.epoch;
                tokio::spawn(async move {
                    let _ = sessions
                        .wait_shell_ready(&epoch, None, cate_protocol::external_api::TERMINAL_SHELL)
                        .await;
                    let mut state = sessions.0.lock().unwrap_or_else(|p| p.into_inner());
                    state.discovery_capture_started = false;
                });
            }
            return Err(TerminalSessionError::Busy);
        }
        state.refresh_agent_discovery();
        Ok(state
            .agent_profiles()
            .iter()
            .flat_map(|profiles| profiles.keys().copied())
            .collect())
    }

    /// The discovered providers, once the login PATH they come from is known.
    pub(crate) async fn agent_providers_after_login(
        &self,
    ) -> Result<Vec<cate_model::AgentProvider>, TerminalSessionError> {
        let (awaits_login, epoch) = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state)?;
            (state.discovery_awaits_login(), trust.current().cursor.epoch)
        };
        if awaits_login {
            self.wait_shell_ready(&epoch, None, cate_protocol::external_api::TERMINAL_SHELL)
                .await?;
        }
        self.agent_providers()
    }

    /// The viewport a panel's terminal last launched with: a terminal that
    /// starts an agent gives it the same size, history and colours.
    pub(crate) fn launch_viewport(
        &self,
        panel: &PanelId,
    ) -> Option<(
        cate_protocol::terminal_screen::Size,
        u16,
        rpc::LaunchPalette,
    )> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let slot = state.sessions.get(panel)?;
        let launch = slot.launch.lock().unwrap_or_else(|p| p.into_inner());
        let request = &launch.as_ref()?.request;
        Some((request.size, request.history_lines, request.palette.clone()))
    }

    /// Whether an agent may replace what this panel runs: `Stale` without a
    /// terminal, `Conflict` while it starts or runs anything but its shell.
    pub(crate) fn idle_for_agent(&self, panel: &PanelId) -> Result<(), TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let trust = ready(&state)?;
        let slot = state
            .sessions
            .get(panel)
            .ok_or(TerminalSessionError::Stale)?;
        if continuation::pending(slot) || slot.agent_reserved.load(Ordering::Acquire) {
            return Err(TerminalSessionError::Conflict);
        }
        match &*slot.status.lock().unwrap_or_else(|p| p.into_inner()) {
            Status::Starting => Err(TerminalSessionError::Conflict),
            Status::Resource(process) => match trust.terminal_work(process.id()) {
                Ok(TerminalWork::None) => Ok(()),
                Ok(_) => Err(TerminalSessionError::Conflict),
                Err(_) => Err(TerminalSessionError::Busy),
            },
            Status::Idle | Status::Unsupported => Ok(()),
        }
    }

    /// A started agent's terminal is an ordinary one again.
    pub(crate) fn release_agent_reservation(&self, panel: &PanelId) {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = state.sessions.get(panel) {
            slot.agent_reserved.store(false, Ordering::Release);
        }
    }

    /// Probe every agent CLI's installation and sign-in (legacy agent
    /// setup). Runs the CLIs, so the workspace must be trusted; one probe at
    /// a time.
    pub(crate) async fn agent_setups(&self) -> Result<Vec<rpc::AgentSetup>, TerminalSessionError> {
        self.agent_providers()?;
        let profiles: Vec<_> = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            if !ready(&state)?.current().trusted {
                return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted));
            }
            if state.agent_setup_running {
                return Err(TerminalSessionError::Busy);
            }
            state.agent_setup_running = true;
            AgentProvider::ALL
                .into_iter()
                .map(|provider| {
                    let profile = state
                        .agent_profiles()
                        .and_then(|profiles| profiles.get(&provider).cloned());
                    (provider, profile)
                })
                .collect()
        };
        struct Running<'a>(&'a TerminalSessions);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                let mut state = self.0.0.lock().unwrap_or_else(|p| p.into_inner());
                state.agent_setup_running = false;
            }
        }
        let _running = Running(self);
        let mut probes = tokio::task::JoinSet::new();
        for (index, (provider, profile)) in profiles.into_iter().enumerate() {
            probes.spawn(async move { (index, agent_setup::inspect(provider, profile).await) });
        }
        let mut setups = Vec::with_capacity(AgentProvider::ALL.len());
        while let Some(probe) = probes.join_next().await {
            setups.push(probe.map_err(|_| TerminalSessionError::Busy)?);
        }
        setups.sort_by_key(|(index, _)| *index);
        Ok(setups.into_iter().map(|(_, setup)| setup).collect())
    }

    /// The `gh` of the user's shell, for a trusted workspace only.
    pub(crate) async fn github_cli(
        &self,
    ) -> Result<Option<crate::repository::github::GitHubCli>, TerminalSessionError> {
        let program = self.shell_program("gh").await?;
        Ok(program.and_then(|(executable, environment)| {
            Some(crate::repository::github::GitHubCli {
                executable: executable?,
                environment,
            })
        }))
    }

    /// The program `name`, if it is on the shell's PATH, and the shell's
    /// environment, once the login PATH is known. None without a shell. Only
    /// a trusted workspace gets one.
    pub(crate) async fn shell_program(
        &self,
        name: &str,
    ) -> Result<Option<(Option<std::path::PathBuf>, BTreeMap<String, String>)>, TerminalSessionError>
    {
        self.agent_providers_after_login().await?;
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if !ready(&state)?.current().trusted {
            return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted));
        }
        Ok(state.shell.as_ref().map(|shell| {
            let environment = shell.environment();
            (
                agent_discovery::find(environment, name),
                environment.clone(),
            )
        }))
    }

    /// Read the subscription limits of the installed CLIs that report them
    /// (legacy usage limits). Runs the CLIs, so the workspace must be
    /// trusted; one read at a time.
    pub(crate) async fn agent_limits(&self) -> Result<Vec<rpc::AgentLimits>, TerminalSessionError> {
        self.agent_providers()?;
        let profiles: Vec<_> = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            if !ready(&state)?.current().trusted {
                return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted));
            }
            if state.agent_limits_running {
                return Err(TerminalSessionError::Busy);
            }
            state.agent_limits_running = true;
            rpc::LIMIT_PROVIDERS
                .into_iter()
                .map(|provider| {
                    let profile = state
                        .agent_profiles()
                        .and_then(|profiles| profiles.get(&provider).cloned());
                    (provider, profile)
                })
                .collect()
        };
        struct Running<'a>(&'a TerminalSessions);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                let mut state = self.0.0.lock().unwrap_or_else(|p| p.into_inner());
                state.agent_limits_running = false;
            }
        }
        let _running = Running(self);
        let mut probes = tokio::task::JoinSet::new();
        for (index, (provider, profile)) in profiles.into_iter().enumerate() {
            probes.spawn(async move { (index, agent_limits::probe(provider, profile).await) });
        }
        let mut limits = Vec::with_capacity(rpc::LIMIT_PROVIDERS.len());
        while let Some(probe) = probes.join_next().await {
            limits.push(probe.map_err(|_| TerminalSessionError::Busy)?);
        }
        limits.sort_by_key(|(index, _)| *index);
        Ok(limits
            .into_iter()
            .filter_map(|(_, limits)| limits)
            .collect())
    }

    /// How Codex answers permission checks in the workspace checkout
    /// (legacy Providers inspection with approvals): read fresh from its
    /// resolved config each time. Runs the CLI, so the workspace must be
    /// trusted.
    pub(crate) async fn agent_approval(&self) -> Result<rpc::AgentApproval, TerminalSessionError> {
        self.agent_providers()?;
        let (profile, cwd) = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state)?;
            if !trust.current().trusted {
                return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted));
            }
            let profile = state
                .agent_profiles()
                .and_then(|profiles| profiles.get(&AgentProvider::Codex).cloned());
            (profile, trust.workspace_root().to_owned())
        };
        let approval = match profile {
            Some(profile) => agent_approval::read_codex_approval(&profile, &cwd).await,
            None => CodexApproval {
                mode: cate_model::AgentApprovalMode::Unknown,
                detail: "Codex is not installed.".into(),
            },
        };
        let reply = rpc::AgentApproval {
            mode: approval.mode,
            detail: approval.detail,
        };
        Ok(if reply.valid() {
            reply
        } else {
            rpc::AgentApproval {
                mode: reply.mode,
                detail: "Codex resolved configuration".into(),
            }
        })
    }

    pub(crate) fn configured_usage_profile(
        &self,
        provider: AgentProvider,
    ) -> Option<AgentLaunchProfile> {
        let state = self.0.lock().ok()?;
        ready(&state).ok()?;
        state.agent_profiles()?.get(&provider).cloned()
    }

    pub(crate) async fn launch_configured_agent(
        &self,
        request: rpc::AgentLaunchRequest,
    ) -> Result<rpc::LaunchReply, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        if let Some(action) = request.setup {
            return self.launch_agent_setup(request, action).await;
        }
        self.launch_agent_with(request, Vec::new()).await
    }

    /// Starts the agent with `args` after its command.
    async fn launch_agent_with(
        &self,
        request: rpc::AgentLaunchRequest,
        args: Vec<String>,
    ) -> Result<rpc::LaunchReply, TerminalSessionError> {
        let awaits_login = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state)?;
            state.discovery_awaits_login()
        };
        if awaits_login {
            // Resolve the provider on the PATH the user's login shell sets up.
            self.wait_shell_ready(
                &request.terminal.session.epoch,
                None,
                cate_protocol::external_api::TERMINAL_SHELL,
            )
            .await?;
        }
        let profile = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state)?;
            state.refresh_agent_discovery();
            state
                .agent_profiles()
                .and_then(|profiles| profiles.get(&request.provider))
                .cloned()
                .ok_or(TerminalSessionError::NotReady)?
        };
        let wire = rpc::LaunchRequest {
            session: request.terminal.session,
            operation: request.terminal.operation,
            program: cate_protocol::file_rpc::FilePath::Utf8(
                profile
                    .executable
                    .to_str()
                    .expect("validated provider executable")
                    .into(),
            ),
            args,
            environment: profile.environment,
            size: request.terminal.size,
            history_lines: request.terminal.history_lines,
            palette: request.terminal.palette,
        };
        self.launch_authorized_kind(
            wire,
            None,
            LaunchKind::Agent {
                provider: request.provider,
                prompt: request.prompt,
                hook_bridge: profile.hook_bridge,
            },
        )
        .await
    }

    /// A setup terminal for an agent CLI (legacy `agents.setup` launch): its
    /// installer, or its sign-in command once it is on the PATH. Runs in the
    /// login environment a terminal gets, as a plain command.
    async fn launch_agent_setup(
        &self,
        request: rpc::AgentLaunchRequest,
        action: rpc::AgentSetupAction,
    ) -> Result<rpc::LaunchReply, TerminalSessionError> {
        self.wait_shell_ready(
            &request.terminal.session.epoch,
            None,
            cate_protocol::external_api::TERMINAL_SHELL,
        )
        .await?;
        let (program, args, environment) = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state)?;
            match action {
                rpc::AgentSetupAction::SignIn => {
                    state.refresh_agent_discovery();
                    let profile = state
                        .agent_profiles()
                        .and_then(|profiles| profiles.get(&request.provider))
                        .cloned()
                        .ok_or(TerminalSessionError::NotReady)?;
                    let program = profile
                        .executable
                        .to_str()
                        .ok_or(TerminalSessionError::InvalidCommand)?
                        .to_owned();
                    let args = agent_setup::sign_in_args(request.provider)
                        .iter()
                        .map(|arg| (*arg).to_owned())
                        .collect();
                    (program, args, profile.environment)
                }
                rpc::AgentSetupAction::Install => {
                    let environment = state
                        .shell
                        .as_ref()
                        .map(|shell| shell.environment().clone())
                        .ok_or(TerminalSessionError::ShellUnavailable)?;
                    let script = agent_setup::install_script(request.provider);
                    let args = ["-o", "pipefail", "-c", script].map(str::to_owned).to_vec();
                    ("/bin/bash".to_owned(), args, environment)
                }
            }
        };
        let wire = rpc::LaunchRequest {
            session: request.terminal.session,
            operation: request.terminal.operation,
            program: cate_protocol::file_rpc::FilePath::Utf8(program),
            args,
            environment,
            size: request.terminal.size,
            history_lines: request.terminal.history_lines,
            palette: request.terminal.palette,
        };
        if let Some(slot) = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(&wire.session.panel)
            .filter(|slot| slot.id == wire.session)
        {
            slot.setup.store(true, Ordering::Release);
        }
        self.launch_authorized_kind(wire, None, LaunchKind::Command)
            .await
    }

    pub(crate) fn bind_caller_control(
        &self,
        panel: &PanelId,
        expected: Option<&cate_protocol::external_api::TerminalResource>,
    ) -> Result<CallerTerminalBinding, TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        if state.busy {
            return Err(TerminalSessionError::Busy);
        }
        let slot = state
            .sessions
            .get(panel)
            .ok_or(TerminalSessionError::Stale)?;
        if expected.is_some_and(|r| r.session != slot.id) {
            return Err(TerminalSessionError::Stale);
        }
        let status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
        let Status::Resource(process) = &*status else {
            return Err(TerminalSessionError::NotReady);
        };
        let resource = cate_protocol::external_api::TerminalResource {
            session: slot.id.clone(),
            terminal: process.id().number(),
        };
        if expected.is_some_and(|expected| expected != &resource) {
            return Err(TerminalSessionError::Stale);
        }
        Ok(CallerTerminalBinding {
            resource,
            open: slot.open.clone(),
        })
    }
    #[cfg(test)]
    pub(crate) fn unbound() -> Self {
        Self::with_shell(None)
    }
    pub(crate) fn with_shell(shell: Option<crate::terminal_shell::ResolvedTerminalShell>) -> Self {
        Self(Arc::new(Mutex::new(State {
            open: Arc::new(AtomicBool::new(true)),
            shell_sealed: false,
            login: None,
            startup_login: None,
            computer: None,
            computer_login_merged: false,
            shell,
            agent_launches: None,
            agent_discovery: None,
            discovery_capture_started: false,
            agent_setup_running: false,
            agent_limits_running: false,
            trust: None,
            document: None,
            sessions: BTreeMap::new(),
            removed: BTreeMap::new(),
            closed_agents: BTreeMap::new(),
            next: 0,
            busy: false,
            stopped: false,
            overflow: false,
            continues: false,
            notifications: None,
        })))
    }
    pub(crate) fn bind(&self, trust: TrustHandle, document: &Document) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        assert!(state.trust.is_none());
        let epoch = trust.current().cursor.epoch;
        let count = document
            .panels
            .values()
            .filter(|p| p.kind == PanelKind::Terminal)
            .count();
        state.overflow = count > MAX_TERMINAL_SESSIONS;
        if !state.overflow {
            for (panel, record) in &document.panels {
                if record.kind == PanelKind::Terminal {
                    state.next += 1;
                    let id = TerminalSessionId {
                        epoch: epoch.clone(),
                        panel: panel.clone(),
                        generation: state.next,
                    };
                    state
                        .sessions
                        .insert(panel.clone(), Arc::new(Slot::new(id, record, document)));
                }
            }
        }
        state.trust = Some(trust);
    }
    pub(crate) fn report_to(
        &self,
        notifications: crate::workspace_notifications::WorkspaceNotifications,
    ) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .notifications = Some(notifications);
    }
    pub(crate) fn continue_automatically(&self) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).continues = true;
    }
    pub(crate) fn bind_document_handle(&self, document: crate::DocumentHandle) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).document = Some(document);
    }

    async fn bind_launch_worktree(
        &self,
        slot: &Slot,
    ) -> Result<Option<crate::WorktreeBindingReservation>, TerminalSessionError> {
        let Some(worktree) = &slot.worktree else {
            return Ok(None);
        };
        let document = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .document
            .clone()
            .ok_or(TerminalSessionError::NotReady)?;
        let binding = document
            .use_worktree(worktree)
            .await
            .map_err(|cause| match cause {
                cate_protocol::DocumentCommandError::LimitExceeded => TerminalSessionError::Busy,
                _ => TerminalSessionError::NotReady,
            })?;
        if !binding
            .document()
            .panels
            .get(&slot.id.panel)
            .is_some_and(|panel| {
                panel.kind == PanelKind::Terminal
                    && terminal_binding(binding.document(), panel)
                        .is_some_and(|(observed, path)| observed == worktree && path.is_some())
            })
        {
            return Err(TerminalSessionError::Stale);
        }
        Ok(Some(binding))
    }
    async fn durable_caller(
        &self,
        slot: &Slot,
        flush_if_pending: bool,
    ) -> crate::workspace::CallerScope {
        let document = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .document
            .clone();
        let mut caller = slot.caller();
        if let Some(document) = document {
            caller.durable_incarnation = document
                .durable_terminal_incarnation(slot.id.panel.clone())
                .await
                .ok()
                .flatten();
            if flush_if_pending
                && caller.durable_incarnation.is_none()
                && document.flush().await.is_ok()
            {
                caller.durable_incarnation = document
                    .durable_terminal_incarnation(slot.id.panel.clone())
                    .await
                    .ok()
                    .flatten();
            }
        }
        caller
    }

    /// `wait`: how long a checkout may take to be known.
    pub(crate) async fn recover_agent_sources(&self, wait: std::time::Duration) {
        let Some((trust, profiles, slots)) = ({
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            state
                .trust
                .clone()
                .zip(
                    state
                        .agent_profiles()
                        .map(|profiles| {
                            profiles
                                .iter()
                                .filter(|(provider, _)| RESUME_PROVIDERS.contains(provider))
                                .map(|(provider, profile)| (*provider, profile.clone()))
                                .collect::<BTreeMap<_, _>>()
                        })
                        .filter(|profiles| !profiles.is_empty()),
                )
                .map(|(trust, profiles)| {
                    (
                        trust,
                        profiles,
                        state.sessions.values().cloned().collect::<Vec<_>>(),
                    )
                })
        }) else {
            return;
        };
        if !trust.current().trusted {
            return;
        }
        let mut callers = Vec::new();
        let deadline = std::time::Instant::now() + wait;
        for slot in &slots {
            let idle = matches!(
                *slot.status.lock().unwrap_or_else(|p| p.into_inner()),
                Status::Idle
            );
            if !idle {
                continue;
            }
            let binding = loop {
                match self.bind_launch_worktree(slot).await {
                    // Worktrees are read right after a start.
                    Err(TerminalSessionError::Busy) if std::time::Instant::now() < deadline => {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                    binding => break binding,
                }
            };
            let Ok(binding) = binding else {
                continue;
            };
            let caller = self.durable_caller(slot, false).await;
            if caller.durable_incarnation.is_some() {
                callers.push((caller, binding));
            }
        }
        if callers.is_empty() {
            return;
        }
        let recovered = trust.recover_agent_sources(profiles, callers).await;
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        for (session, process) in recovered {
            let Some(slot) = state
                .sessions
                .get(&session.panel)
                .filter(|slot| slot.id == session)
            else {
                continue;
            };
            let mut status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
            if matches!(*status, Status::Idle) && !slot.stop_requested.load(Ordering::Acquire) {
                *status = Status::Resource(process);
            }
        }
    }
    pub fn snapshot(&self) -> Result<Vec<TerminalSessionInfo>, TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let trust = ready(&state)?;
        state
            .sessions
            .values()
            .map(|slot| {
                let status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
                let mut terminal = None;
                let returning = slot.returning.load(Ordering::Acquire)
                    && !slot.stop_requested.load(Ordering::Acquire);
                let kind = match &*status {
                    _ if returning => TerminalSessionState::Starting,
                    Status::Idle => {
                        if slot.stop_requested.load(Ordering::Acquire) {
                            TerminalSessionState::Stopped
                        } else {
                            TerminalSessionState::Idle
                        }
                    }
                    Status::Starting => {
                        if slot.stop_requested.load(Ordering::Acquire) {
                            TerminalSessionState::Stopping
                        } else {
                            TerminalSessionState::Starting
                        }
                    }
                    Status::Unsupported => TerminalSessionState::Unsupported,
                    Status::Resource(process) => {
                        terminal = Some(process.id().number());
                        if continuation::pending(slot) {
                            if slot.stop_requested.load(Ordering::Acquire) {
                                TerminalSessionState::Stopping
                            } else {
                                TerminalSessionState::Continuing
                            }
                        } else {
                            match trust
                                .cached_terminal_finished(process.id())
                                .map_err(|_| TerminalSessionError::Busy)?
                            {
                                Some(true) => TerminalSessionState::Exited,
                                Some(false) => {
                                    if slot.stop_requested.load(Ordering::Acquire) {
                                        TerminalSessionState::Stopping
                                    } else {
                                        TerminalSessionState::Running
                                    }
                                }
                                None => TerminalSessionState::Unavailable,
                            }
                        }
                    }
                };
                // Not for a viewer to start a shell in.
                let kind = match kind {
                    TerminalSessionState::Idle if slot.is_moving() => {
                        TerminalSessionState::Starting
                    }
                    kind => kind,
                };
                let can_continue = kind == TerminalSessionState::Exited
                    && !slot.stop_requested.load(Ordering::Acquire)
                    && state.shell.is_some()
                    && !state
                        .login
                        .as_ref()
                        .is_some_and(login::CaptureRecord::pending)
                    && continuation::eligible(slot);
                let can_resume_agent = kind == TerminalSessionState::Exited
                    && !slot.stop_requested.load(Ordering::Acquire)
                    && trust.current().trusted
                    && match &*status {
                        Status::Resource(process) if state.agent_profiles().is_some() => trust
                            .cached_terminal_resume_provider(process.id())
                            .map_err(|_| TerminalSessionError::Busy)?
                            .is_some_and(|provider| {
                                state
                                    .agent_profiles()
                                    .is_some_and(|profiles| profiles.contains_key(&provider))
                            }),
                        _ => false,
                    };
                let continue_operation = continuation::head(slot);
                let launch_operation = slot
                    .launch
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .map_or(0, |r| {
                        if r.reply.is_some() {
                            r.request.operation
                        } else {
                            r.previous_operation
                        }
                    });
                let stop_operation = slot
                    .stop
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .map_or(0, |r| r.request.operation);
                Ok(TerminalSessionInfo {
                    id: slot.id.clone(),
                    state: kind,
                    terminal,
                    launch_operation,
                    stop_operation,
                    continue_operation,
                    can_continue,
                    can_resume_agent,
                })
            })
            .collect()
    }
    /// Explicit native launch port. The session, rather than this observing
    /// future, adopts the process lease on the actual native worker.
    pub async fn start(
        &self,
        id: TerminalSessionId,
        spec: TrustedProcessSpec,
        size: NativePtySize,
        options: TerminalOptions,
    ) -> Result<u64, TerminalSessionError> {
        self.start_kind(
            id,
            spec,
            size,
            options,
            crate::workspace::TerminalProcessLaunch::Other,
        )
        .await
    }
    pub async fn start_agent(
        &self,
        id: TerminalSessionId,
        launch: AgentLaunch,
        size: NativePtySize,
        options: TerminalOptions,
    ) -> Result<u64, TerminalSessionError> {
        let definition = launch.provider.definition();
        if launch.executable.file_name().and_then(|name| name.to_str())
            != Some(definition.executable)
        {
            return Err(TerminalSessionError::InvalidCommand);
        }
        if launch
            .prompt
            .as_deref()
            .is_some_and(|prompt| !cate_protocol::agent_rpc::valid_prompt_text(prompt))
        {
            return Err(TerminalSessionError::InvalidCommand);
        }
        self.start_kind(
            id,
            TrustedProcessSpec {
                program: launch.executable,
                args: Vec::new(),
                environment: launch.environment,
            },
            size,
            options,
            crate::workspace::TerminalProcessLaunch::Agent {
                provider: launch.provider,
                prompt: launch.prompt,
                hook_bridge: launch.hook_bridge,
            },
        )
        .await
    }

    async fn start_kind(
        &self,
        id: TerminalSessionId,
        spec: TrustedProcessSpec,
        size: NativePtySize,
        options: TerminalOptions,
        launch: crate::workspace::TerminalProcessLaunch,
    ) -> Result<u64, TerminalSessionError> {
        let (trust, job) = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state)?.clone();
            if state.busy {
                return Err(TerminalSessionError::Busy);
            }
            let slot = state
                .sessions
                .get(&id.panel)
                .filter(|slot| slot.id == id)
                .cloned()
                .ok_or(TerminalSessionError::Stale)?;
            {
                let mut status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
                if slot.stop_requested.load(Ordering::Acquire) {
                    return Err(TerminalSessionError::NotReady);
                }
                if !matches!(*status, Status::Idle) {
                    return Err(TerminalSessionError::Busy);
                }
                *status = Status::Starting;
            }
            (trust, StartJob(slot))
        };
        let caller = if match &launch {
            crate::workspace::TerminalProcessLaunch::Agent { provider, .. } => {
                RESUME_PROVIDERS.contains(provider)
            }
            // A CLI typed into it continues like a started one.
            crate::workspace::TerminalProcessLaunch::Shell => true,
            _ => false,
        } {
            self.durable_caller(&job.0, true).await
        } else {
            job.0.caller()
        };
        let worktree = self.bind_launch_worktree(&job.0).await?;
        trust
            .start_terminal_authorized(
                spec,
                size,
                options,
                crate::workspace::TerminalLaunchScope {
                    open: job.0.launch_open.clone(),
                    caller: Some(caller),
                    authorized_by: None,
                    worktree,
                },
                launch,
                move |result| job.complete(result),
            )
            .await
            .map_err(|error| match error {
                TrustedProcessError::Trust(TrustError::Capacity) => TerminalSessionError::Busy,
                error => TerminalSessionError::Native(error),
            })?
    }
    pub(crate) fn catalog(&self) -> Result<rpc::SessionCatalog, TerminalSessionError> {
        let sessions = self.snapshot()?;
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let epoch = ready(&state)?.current().cursor.epoch;
        let catalog = rpc::SessionCatalog { epoch, sessions };
        if !catalog.valid() {
            return Err(TerminalSessionError::Stale);
        }
        Ok(catalog)
    }
    pub fn shell_resolution(&self) -> Result<crate::ShellResolution, TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        state
            .shell
            .as_ref()
            .map(|s| s.resolution.clone())
            .ok_or(TerminalSessionError::ShellUnavailable)
    }
    pub(crate) fn shell_profile(&self) -> Result<rpc::ShellProfileState, TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let epoch = ready(&state)?.current().cursor.epoch;
        Ok(rpc::ShellProfileState {
            epoch,
            resolution: state.shell.as_ref().map(|s| s.resolution.clone()),
        })
    }
    pub async fn launch_shell(
        &self,
        request: crate::ShellLaunchRequest,
    ) -> Result<crate::ShellLaunchReply, TerminalSessionError> {
        self.launch_shell_authorized(request, None).await
    }
    pub(crate) async fn launch_shell_authorized(
        &self,
        request: crate::ShellLaunchRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<crate::ShellLaunchReply, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        let (shell, workspace_shell) = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let workspace_shell = ready(&state)?.default_shell_path();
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
            state.shell_sealed = true;
            (shell, workspace_shell)
        };
        let shell = shell.preferring(workspace_shell.as_deref());
        let launch = self
            .launch_authorized_kind(shell.request(request), authorized_by, LaunchKind::Shell)
            .await?;
        Ok(crate::ShellLaunchReply {
            resolution: shell.resolution,
            launch,
            login_capture: self.login_capture_status()?,
        })
    }
    pub(crate) async fn launch(
        &self,
        request: rpc::LaunchRequest,
    ) -> Result<rpc::LaunchReply, TerminalSessionError> {
        self.launch_authorized(request, None).await
    }
    pub(crate) async fn launch_authorized(
        &self,
        request: rpc::LaunchRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<rpc::LaunchReply, TerminalSessionError> {
        self.launch_authorized_kind(request, authorized_by, LaunchKind::Command)
            .await
    }
    async fn launch_authorized_kind(
        &self,
        request: rpc::LaunchRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
        kind: LaunchKind,
    ) -> Result<rpc::LaunchReply, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        let spec = launch_spec(&request)?;
        let (trust, job) = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state)?.clone();
            trust.set_agent_clis(state.agent_clis());
            let slot = state
                .sessions
                .get(&request.session.panel)
                .filter(|slot| slot.id == request.session)
                .cloned()
                .ok_or(TerminalSessionError::Stale)?;
            let mut status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
            let mut receipt = slot.launch.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(last) = &*receipt {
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
            if state.busy {
                return Err(TerminalSessionError::Busy);
            }
            if receipt
                .as_ref()
                .map_or(Some(1), |last| last.request.operation.checked_add(1))
                != Some(request.operation)
            {
                return Err(TerminalSessionError::Conflict);
            }
            if matches!(*status, Status::Unsupported) {
                return Err(TerminalSessionError::NotReady);
            }
            if slot.returning.load(Ordering::Acquire) {
                return Err(TerminalSessionError::Busy);
            }
            if slot.agent_reserved.load(Ordering::Acquire)
                && !matches!(kind, LaunchKind::Agent { .. })
            {
                return Err(TerminalSessionError::Conflict);
            }
            if slot.stop_requested.load(Ordering::Acquire) || !matches!(*status, Status::Idle) {
                return Err(TerminalSessionError::Conflict);
            }
            *status = Status::Starting;
            let previous = receipt.take();
            let previous_operation = previous.as_ref().map_or(0, |r| r.request.operation);
            *receipt = Some(LaunchRecord {
                kind: kind.clone(),
                request: request.clone(),
                reply: None,
                previous_operation,
            });
            drop(receipt);
            drop(status);
            (
                trust,
                LaunchJob {
                    start: Some(StartJob(slot.clone())),
                    slot,
                    request: request.clone(),
                    previous,
                    committed: false,
                },
            )
        };
        let options = TerminalOptions {
            history_lines: usize::from(request.history_lines),
            palette: request.palette,
        };
        let caller = if match &kind {
            LaunchKind::Agent { provider, .. } => RESUME_PROVIDERS.contains(provider),
            // A CLI typed into it continues like a started one.
            LaunchKind::Shell => true,
            _ => false,
        } {
            self.durable_caller(&job.slot, true).await
        } else {
            job.slot.caller()
        };
        let worktree = self.bind_launch_worktree(&job.slot).await?;
        trust
            .start_terminal_authorized(
                spec,
                NativePtySize {
                    rows: request.size.rows,
                    cols: request.size.cols,
                    pixel_width: request.size.pixel_width,
                    pixel_height: request.size.pixel_height,
                },
                options,
                crate::workspace::TerminalLaunchScope {
                    open: job.slot.launch_open.clone(),
                    caller: Some(caller),
                    authorized_by,
                    worktree,
                },
                kind.into_process_launch(),
                move |result| job.complete(result),
            )
            .await
            .map_err(|error| match error {
                TrustedProcessError::Trust(TrustError::Capacity) => TerminalSessionError::Busy,
                error => TerminalSessionError::Native(error),
            })
    }
    /// Waits for the worker's periodic look at the processes instead of
    /// refusing the stop meanwhile.
    pub(crate) async fn stop_when_free(
        &self,
        request: rpc::StopRequest,
    ) -> Result<rpc::StopReply, TerminalSessionError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
        loop {
            match self.stop(request.clone()) {
                Err(TerminalSessionError::Busy) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                reply => return reply,
            }
        }
    }
    pub(crate) fn stop(
        &self,
        request: rpc::StopRequest,
    ) -> Result<rpc::StopReply, TerminalSessionError> {
        let trust = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state)?.clone()
        };
        self.stop_with(request, |id| {
            let Some(finished) = trust
                .cached_terminal_finished(id)
                .map_err(|_| TerminalSessionError::Busy)?
            else {
                return Ok(None);
            };
            let status = trust
                .cached_process_status(id)
                .map_err(|_| TerminalSessionError::Busy)?;
            Ok(status.map(|status| (finished, status)))
        })
    }
    pub(crate) fn stop_with(
        &self,
        request: rpc::StopRequest,
        status_of: impl FnOnce(
            crate::TrustedProcessId,
        ) -> Result<
            Option<(bool, crate::TrustedProcessStatus)>,
            TerminalSessionError,
        >,
    ) -> Result<rpc::StopReply, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        let slot = state
            .sessions
            .get(&request.session.panel)
            .filter(|slot| slot.id == request.session)
            .ok_or(TerminalSessionError::Stale)?;
        let status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
        let mut receipt = slot.stop.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(last) = &*receipt {
            if last.request.operation == request.operation {
                if last.request != request {
                    return Err(TerminalSessionError::Conflict);
                }
                if let Some(outcome) = &last.outcome {
                    return Ok(rpc::StopReply {
                        session: request.session,
                        operation: request.operation,
                        outcome: outcome.clone(),
                    });
                }
            } else {
                if last.outcome.is_none() {
                    return Err(TerminalSessionError::Busy);
                }
                if last.request.operation.checked_add(1) != Some(request.operation) {
                    return Err(TerminalSessionError::Conflict);
                }
            }
        } else if request.operation != 1 {
            return Err(TerminalSessionError::Conflict);
        }
        let existing = receipt.as_ref().is_some_and(|r| r.request == request);
        if state.busy && !existing {
            return Err(TerminalSessionError::Busy);
        }
        let outcome = if continuation::pending(slot) {
            if request.discard {
                rpc::StopOutcome::Pending
            } else {
                rpc::StopOutcome::DiscardRequired
            }
        } else {
            match &*status {
                Status::Idle | Status::Unsupported => rpc::StopOutcome::NoProcess,
                Status::Starting => {
                    if request.discard {
                        rpc::StopOutcome::Pending
                    } else {
                        rpc::StopOutcome::DiscardRequired
                    }
                }
                Status::Resource(process) if process.pid() == 0 => rpc::StopOutcome::NoProcess,
                Status::Resource(process) => {
                    let (finished, status) =
                        status_of(process.id())?.ok_or(TerminalSessionError::Stale)?;
                    if finished {
                        use std::os::unix::process::ExitStatusExt;
                        let exit = status.exit.ok_or(TerminalSessionError::Stale)?;
                        let exit = cate_protocol::screen_rpc::ScreenExit {
                            code: exit.code().and_then(|n| u32::try_from(n).ok()),
                            signal: exit.signal().and_then(|n| u16::try_from(n).ok()),
                        };
                        if !exit.valid() {
                            return Err(TerminalSessionError::Stale);
                        }
                        rpc::StopOutcome::Stopped {
                            terminal: process.id().number(),
                            exit,
                        }
                    } else if request.discard {
                        rpc::StopOutcome::Pending
                    } else {
                        rpc::StopOutcome::DiscardRequired
                    }
                }
            }
        };
        if matches!(outcome, rpc::StopOutcome::Pending) {
            slot.stop_requested.store(true, Ordering::Release);
            slot.launch_open.store(false, Ordering::Release);
            if let Status::Resource(process) = &*status {
                process.request_stop();
            }
        }
        *receipt = Some(StopRecord {
            request: request.clone(),
            outcome: (!matches!(outcome, rpc::StopOutcome::Pending)).then_some(outcome.clone()),
        });
        Ok(rpc::StopReply {
            session: request.session,
            operation: request.operation,
            outcome,
        })
    }
    pub fn shutdown(&self) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        state.stopped = true;
        state.open.store(false, Ordering::Release);
        state.login = None;
        state.startup_login = None;
        for slot in state.sessions.values() {
            slot.retire();
        }
        state.sessions.clear();
        state.removed.clear();
        state.closed_agents.clear();
        state.trust = None;
        state.shell = None;
        // The document task owns these sessions through its guard; holding
        // its handle past shutdown would keep that task, and the endpoint
        // lock, alive after the runtime is dropped.
        state.document = None;
    }
    fn validate(state: &State, change: Change<'_>) -> Result<(), DocumentError> {
        let trust = state
            .trust
            .as_ref()
            .filter(|trust| !state.stopped && trust.current().health != TrustHealth::Stopped)
            .ok_or(DocumentError::InvalidOperation(
                "terminal sessions unavailable",
            ))?;
        if state.busy {
            return Err(DocumentError::InvalidOperation(
                "terminal sessions reserved",
            ));
        }
        let count = change
            .after
            .panels
            .values()
            .filter(|p| p.kind == PanelKind::Terminal)
            .count();
        let before = change
            .before
            .panels
            .values()
            .filter(|p| p.kind == PanelKind::Terminal)
            .count();
        if count > MAX_TERMINAL_SESSIONS && !(state.overflow && count < before) {
            return Err(DocumentError::InvalidOperation(
                "terminal session capacity reached",
            ));
        }
        if !state.overflow
            && (change
                .before
                .panels
                .iter()
                .filter(|(_, p)| p.kind == PanelKind::Terminal)
                .count()
                != state.sessions.len()
                || state.sessions.keys().any(|id| {
                    change
                        .before
                        .panels
                        .get(id)
                        .is_none_or(|p| p.kind != PanelKind::Terminal)
                }))
        {
            return Err(DocumentError::InvalidOperation(
                "terminal session/document mismatch",
            ));
        }
        for (id, slot) in &state.sessions {
            if !change.removed.contains(id)
                && !change.replaced.contains(id)
                && !terminal_binding_changed(&change, id)
            {
                continue;
            }
            let discard = change.discard.get(id);
            if discard == Some(&Discard::Anything) {
                continue;
            }
            match slot_work(trust, slot).map_err(|_| DocumentError::InvalidOperation(GUARD_BUSY))? {
                TerminalWork::None => {}
                TerminalWork::Program(name)
                    if discard
                        .is_some_and(|discard| discard.covers(&program_stamp(slot, &name))) => {}
                TerminalWork::Reading => {
                    return Err(DocumentError::InvalidOperation(GUARD_BUSY));
                }
                TerminalWork::Program(_) => {
                    return Err(DocumentError::GuardRejected);
                }
            }
        }
        Ok(())
    }
}
/// A shell at its prompt, or one still starting, closes freely, as in the
/// legacy terminal (only a running program guards its close); a program it
/// runs, or any other live process, needs the closer's explicit discard.
/// Retiring a starting slot fences its late native adoption.
fn slot_work(trust: &TrustHandle, slot: &Slot) -> Result<TerminalWork, TrustError> {
    if continuation::pending(slot) {
        return Ok(TerminalWork::Program(None));
    }
    match &*slot.status.lock().unwrap_or_else(|p| p.into_inner()) {
        Status::Resource(process) => trust.terminal_work(process.id()),
        Status::Starting | Status::Idle | Status::Unsupported => Ok(TerminalWork::None),
    }
}

/// Names the program `slot` runs. A second run of the same program in the
/// same terminal is the same work: a shell loop starts one every moment, and
/// its terminal could otherwise never be closed.
/// The agent that goes along when a person switches the terminal of `left`
/// to another checkout, which they agreed to by naming its program.
fn moving_agent(
    state: &State,
    change: &Change<'_>,
    id: &PanelId,
    left: &Slot,
) -> Result<Option<moves::Moving>, DocumentError> {
    let switched = matches!(change.discard.get(id), Some(Discard::Work(_)))
        && !change.removed.contains(id)
        && terminal_binding_changed(change, id);
    let Some(trust) = state.trust.as_ref().filter(|_| switched) else {
        return Ok(None);
    };
    let process = match &*left.status.lock().unwrap_or_else(|p| p.into_inner()) {
        Status::Resource(process) => process.id(),
        _ => return Ok(None),
    };
    let agent = trust
        .moving_agent(process)
        .map_err(|_| DocumentError::InvalidOperation(GUARD_BUSY))?;
    let to = change
        .after
        .panels
        .get(id)
        .and_then(|panel| terminal_binding(change.after, panel))
        .and_then(|(_, path)| path)
        .map(Into::into);
    Ok(agent.map(|agent| moves::Moving {
        left: process,
        to,
        agent,
    }))
}

/// What a question about the program of `slot` says of its agent; `None`
/// outside while the runtime is busy.
fn closing_agent(trust: &TrustHandle, slot: &Slot) -> Option<Option<ClosingAgent>> {
    let process = match &*slot.status.lock().unwrap_or_else(|p| p.into_inner()) {
        Status::Resource(process) => process.id(),
        _ => return Some(None),
    };
    let agent = trust.moving_agent(process).ok()?;
    Some(agent.map(|agent| ClosingAgent {
        name: agent.provider.definition().display_name.to_owned(),
        ready: agent.ready,
        resumes: agent.conversation.is_some(),
    }))
}

fn program_stamp(slot: &Slot, name: &Option<String>) -> String {
    format!(
        "program {} {}",
        slot.id.generation,
        name.as_deref().unwrap_or_default()
    )
}

fn terminal_binding<'a>(
    document: &'a Document,
    panel: &'a Panel,
) -> Option<(&'a WorktreeId, Option<&'a str>)> {
    let id = panel.worktree.as_ref()?;
    let path = document
        .worktrees
        .get(id)
        // One being removed keeps its terminals: Git can still refuse.
        .filter(|record| record.status != WorktreeStatus::Creating)
        .map(|record| record.path.as_str());
    Some((id, path))
}

fn terminal_binding_changed(change: &Change<'_>, id: &PanelId) -> bool {
    change
        .before
        .panels
        .get(id)
        .and_then(|panel| terminal_binding(change.before, panel))
        != change
            .after
            .panels
            .get(id)
            .and_then(|panel| terminal_binding(change.after, panel))
}

fn ready(state: &State) -> Result<&TrustHandle, TerminalSessionError> {
    if state.stopped {
        return Err(TerminalSessionError::Stopped);
    }
    if state.overflow {
        return Err(TerminalSessionError::Capacity);
    }
    let trust = state.trust.as_ref().ok_or(TerminalSessionError::NotReady)?;
    if trust.current().health == TrustHealth::Stopped {
        return Err(TerminalSessionError::Stopped);
    }
    Ok(trust)
}
struct LaunchRecord {
    kind: LaunchKind,
    request: rpc::LaunchRequest,
    reply: Option<rpc::LaunchReply>,
    previous_operation: u64,
}
#[derive(Clone, PartialEq, Eq)]
enum LaunchKind {
    Command,
    Shell,
    Agent {
        provider: cate_model::AgentProvider,
        prompt: Option<String>,
        hook_bridge: Option<std::path::PathBuf>,
    },
}
impl LaunchKind {
    fn into_process_launch(self) -> crate::workspace::TerminalProcessLaunch {
        use crate::workspace::TerminalProcessLaunch as Launch;
        match self {
            Self::Command => Launch::Command,
            Self::Shell => Launch::Shell,
            Self::Agent {
                provider,
                prompt,
                hook_bridge,
            } => Launch::Agent {
                provider,
                prompt,
                hook_bridge,
            },
        }
    }
}
struct StopRecord {
    request: rpc::StopRequest,
    outcome: Option<rpc::StopOutcome>,
}
struct LaunchJob {
    start: Option<StartJob>,
    slot: Arc<Slot>,
    request: rpc::LaunchRequest,
    committed: bool,
    previous: Option<LaunchRecord>,
}
impl LaunchJob {
    fn complete(mut self, result: Result<TrustedProcess, TrustedProcessError>) -> rpc::LaunchReply {
        let outcome = match self
            .start
            .take()
            .expect("native launch job")
            .complete(result)
        {
            Ok(terminal) => rpc::LaunchOutcome::Started { terminal },
            Err(error) => {
                use rpc::LaunchRejection as R;
                let reason = match error {
                    TerminalSessionError::Native(
                        TrustedProcessError::Untrusted
                        | TrustedProcessError::RootChanged
                        | TrustedProcessError::Trust(TrustError::Storage),
                    ) => R::Untrusted,
                    TerminalSessionError::Native(TrustedProcessError::AgentHooksOff) => {
                        R::AgentHooksOff
                    }
                    TerminalSessionError::Native(TrustedProcessError::Capacity) => R::Capacity,
                    TerminalSessionError::Native(
                        TrustedProcessError::InvalidCommand
                        | TrustedProcessError::Screen(crate::TerminalScreenError::InvalidSize),
                    ) => R::InvalidCommand,
                    TerminalSessionError::Stale
                    | TerminalSessionError::Stopped
                    | TerminalSessionError::Native(
                        TrustedProcessError::Closing | TrustedProcessError::Unknown,
                    ) => R::Gone,
                    _ => R::Internal,
                };
                rpc::LaunchOutcome::Rejected { reason }
            }
        };
        let reply = rpc::LaunchReply {
            session: self.request.session.clone(),
            operation: self.request.operation,
            outcome,
        };
        let mut receipt = self.slot.launch.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(record) = receipt.as_mut() {
            record.reply = Some(reply.clone());
        }
        self.committed = true;
        reply
    }
}
impl Drop for LaunchJob {
    fn drop(&mut self) {
        if !self.committed {
            let mut receipt = self.slot.launch.lock().unwrap_or_else(|p| p.into_inner());
            if receipt
                .as_ref()
                .is_some_and(|r| r.request == self.request && r.reply.is_none())
            {
                *receipt = self.previous.take();
            }
        }
    }
}
fn launch_spec(request: &rpc::LaunchRequest) -> Result<TrustedProcessSpec, TerminalSessionError> {
    use cate_protocol::file_rpc::FilePath;
    use std::{
        ffi::OsString,
        os::unix::ffi::OsStringExt,
        path::{Component, PathBuf},
    };
    let program = match &request.program {
        FilePath::Utf8(path) => PathBuf::from(path),
        FilePath::UnixBytes(path) => PathBuf::from(OsString::from_vec(path.clone())),
        FilePath::WindowsUtf16(_) => return Err(TerminalSessionError::InvalidCommand),
    };
    if !program.is_absolute() || program.components().any(|p| p == Component::ParentDir) {
        return Err(TerminalSessionError::InvalidCommand);
    }
    Ok(TrustedProcessSpec {
        program,
        args: request.args.iter().map(OsString::from).collect(),
        environment: request
            .environment
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect(),
    })
}
struct StartJob(Arc<Slot>);
impl StartJob {
    fn complete(
        self,
        result: Result<TrustedProcess, TrustedProcessError>,
    ) -> Result<u64, TerminalSessionError> {
        let mut status = self.0.status.lock().unwrap_or_else(|p| p.into_inner());
        if !self.0.open.load(Ordering::Acquire) {
            return Err(TerminalSessionError::Stale);
        }
        match result {
            Ok(process) => {
                if self.0.stop_requested.load(Ordering::Acquire) {
                    process.request_stop();
                }
                let id = process.id().number();
                *status = Status::Resource(process);
                Ok(id)
            }
            Err(error) => {
                *status = Status::Idle;
                Err(TerminalSessionError::Native(error))
            }
        }
    }
}
impl Drop for StartJob {
    fn drop(&mut self) {
        let mut status = self.0.status.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(*status, Status::Starting) {
            *status = Status::Idle;
        }
    }
}
struct Prepared {
    owner: TerminalSessions,
    next: BTreeMap<PanelId, Arc<Slot>>,
    retired: Vec<Arc<Slot>>,
    generation: u64,
    overflow: bool,
    committed: bool,
    retention: Option<retention::Retention>,
    /// Terminals whose agent comes along from the previous checkout.
    moving: Vec<Arc<Slot>>,
}
impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.committed {
            self.owner.0.lock().unwrap_or_else(|p| p.into_inner()).busy = false;
        }
    }
}
impl DocumentCommit for Prepared {
    fn commit(mut self: Box<Self>) {
        let mut state = self.owner.0.lock().unwrap_or_else(|p| p.into_inner());
        if !state.stopped {
            retention::commit(self.retention.take(), &mut state, &self.next, &self.retired);
        } else {
            for slot in &self.retired {
                slot.retire();
            }
        }
        if state.stopped {
            for slot in self.next.values() {
                slot.retire();
            }
            self.next.clear();
        }
        let returned: Vec<_> = self
            .next
            .values()
            .filter(|slot| {
                slot.returning.load(Ordering::Acquire)
                    && state.closed_agents.remove(&slot.id.panel).is_some()
            })
            .cloned()
            .collect();
        self.owner.continue_returned(returned);
        self.owner.move_agents(std::mem::take(&mut self.moving));
        state.sessions = std::mem::take(&mut self.next);
        state.next = self.generation;
        state.overflow = self.overflow;
        self.committed = true;
        state.busy = false;
    }
}
impl DocumentGuard for TerminalSessions {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        Self::validate(&self.0.lock().unwrap_or_else(|p| p.into_inner()), change)
    }
    fn prepare(&self, change: Change<'_>) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.prepare_change(change, None)
    }
    fn close_blockers(
        &self,
        _document: &Document,
        closing: &BTreeSet<PanelId>,
    ) -> Option<Vec<CloseBlocker>> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(trust) = &state.trust else {
            return Some(Vec::new());
        };
        let mut blockers = Vec::new();
        for (id, slot) in &state.sessions {
            if !closing.contains(id) {
                continue;
            }
            match slot_work(trust, slot).ok()? {
                TerminalWork::None => {}
                TerminalWork::Reading => return None,
                TerminalWork::Program(name) => blockers.push(CloseBlocker {
                    panel: id.clone(),
                    stamp: program_stamp(slot, &name),
                    work: ClosingWork::Program {
                        agent: closing_agent(trust, slot)?,
                        name,
                    },
                }),
            }
        }
        Some(blockers)
    }
    fn prepare_mutation(
        &self,
        change: Change<'_>,
        mutation: &cate_protocol::DocumentMutation,
    ) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.prepare_change(change, Some(mutation))
    }
}
impl TerminalSessions {
    fn prepare_change(
        &self,
        change: Change<'_>,
        mutation: Option<&cate_protocol::DocumentMutation>,
    ) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        Self::validate(&state, change)?;
        let retention = retention::prepare(&state, change, mutation)?;
        let epoch = state
            .trust
            .as_ref()
            .expect("bound terminal owner")
            .current()
            .cursor
            .epoch;
        let mut next = BTreeMap::new();
        let mut generation = state.next;
        let mut moving = Vec::new();
        let overflow = change
            .after
            .panels
            .values()
            .filter(|p| p.kind == PanelKind::Terminal)
            .count()
            > MAX_TERMINAL_SESSIONS;
        for (id, panel) in change.after.panels.iter().filter(|_| !overflow) {
            if panel.kind != PanelKind::Terminal {
                continue;
            }
            let existing = state.sessions.get(id).filter(|_| {
                !change.replaced.contains(id) && !terminal_binding_changed(&change, id)
            });
            let slot = if let Some(existing) = existing {
                existing.clone()
            } else {
                generation = generation
                    .checked_add(1)
                    .ok_or(DocumentError::InvalidOperation(
                        "terminal generations exhausted",
                    ))?;
                let mut slot = Slot::new(
                    TerminalSessionId {
                        epoch: epoch.clone(),
                        panel: id.clone(),
                        generation,
                    },
                    panel,
                    change.after,
                );
                if let Some(retention::Retention::Restore { receipt, panels }) = &retention
                    && let Some(can_continue) = panels.get(id)
                {
                    slot.restored_from = Some(receipt.clone());
                    slot.restored_command = *can_continue;
                }
                if mutation
                    .is_some_and(|m| m.key.client.as_str() == crate::workspace::AGENT_START_CLIENT)
                {
                    slot.agent_reserved = AtomicBool::new(true);
                }
                if slot.restored_from.is_none()
                    && !change.before.panels.contains_key(id)
                    && mutation.is_some_and(returns::undoes_a_close)
                    && returns::expected(&state, id)
                {
                    slot.returning = AtomicBool::new(true);
                    slot.restored_command = true;
                }
                if let Some(left) = state.sessions.get(id)
                    && let Some(agent) = moving_agent(&state, &change, id, left)?
                {
                    slot.moving = Mutex::new(Some(agent));
                    slot.agent_reserved = AtomicBool::new(true);
                }
                let slot = Arc::new(slot);
                if slot.is_moving() {
                    moving.push(Arc::clone(&slot));
                }
                slot
            };
            next.insert(id.clone(), slot);
        }
        let retired = state
            .sessions
            .iter()
            .filter_map(|(id, slot)| {
                (!next.get(id).is_some_and(|next| Arc::ptr_eq(next, slot))).then_some(slot.clone())
            })
            .collect();
        state.busy = true;
        Ok(Box::new(Prepared {
            owner: self.clone(),
            next,
            retired,
            generation,
            overflow,
            committed: false,
            retention,
            moving,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineConfig, TerminalPalette};
    use cate_model::*;
    use cate_protocol::trust_rpc::TrustChange;
    use std::{path::Path, time::Duration};
    pub(super) fn doc() -> Document {
        let mut doc = Document::default();
        doc.apply_batch(
            &Batch {
                operations: vec![Operation::CreatePanel {
                    id: PanelId::new("terminal").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
        doc
    }
    pub(super) fn options() -> TerminalOptions {
        TerminalOptions {
            history_lines: 0,
            palette: TerminalPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        }
    }
    fn size() -> NativePtySize {
        NativePtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
    fn spec(program: &str) -> TrustedProcessSpec {
        TrustedProcessSpec {
            program: program.into(),
            args: vec![],
            environment: BTreeMap::new(),
        }
    }
    pub(super) fn run(test: impl std::future::Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(20), test)
                    .await
                    .unwrap();
            });
    }
    #[test]
    fn caller_launch_checks_authority_on_native_spawn_without_rpc_admission() {
        run(async {
            for (control, configured) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
                let mut policy = settings.view().cli_policy();
                policy.enabled = control;
                settings.set_cli_policy(&policy).await;
                let sessions = if configured {
                    let shell = crate::TerminalShellProfile {
                        preferred: Some(crate::ShellCandidate {
                            program: "/bin/sh".into(),
                            args: vec![],
                        }),
                        fallbacks: vec![],
                        home: fixture.root().to_owned(),
                        terminal_type: "xterm-256color".into(),
                        environment: BTreeMap::new(),
                    }
                    .resolve()
                    .unwrap();
                    TerminalSessions::with_shell(Some(shell))
                } else {
                    TerminalSessions::unbound()
                };
                sessions.bind(trust.clone(), &doc());
                let request = rpc::LaunchRequest {
                    session: sessions.snapshot().unwrap().remove(0).id,
                    operation: 1,
                    program: cate_protocol::file_rpc::FilePath::Utf8("/bin/cat".into()),
                    args: vec![],
                    environment: BTreeMap::new(),
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: options().palette,
                };
                let token = cate_protocol::CallerToken::new(&"0".repeat(32), [7; 32]).unwrap();
                let reply = if configured {
                    sessions
                        .launch_shell_authorized(
                            crate::ShellLaunchRequest {
                                session: request.session.clone(),
                                operation: request.operation,
                                size: request.size,
                                history_lines: request.history_lines,
                                palette: request.palette.clone(),
                            },
                            Some(token),
                        )
                        .await
                        .unwrap()
                        .launch
                } else {
                    sessions
                        .launch_authorized(request.clone(), Some(token))
                        .await
                        .unwrap()
                };
                assert!(reply.matches(&request));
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
                assert_eq!(
                    sessions.snapshot().unwrap()[0].state,
                    TerminalSessionState::Idle
                );
                assert_eq!(trust.tracked_processes().unwrap(), 0);
                sessions.shutdown();
                owner.shutdown().await.unwrap();
            }
        });
    }
    #[test]
    fn canceled_launch_observers_keep_native_adoption_and_aborted_reservations_release_the_fence() {
        run(async {
            for retire in [false, true] {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
                let sessions = TerminalSessions::unbound();
                let before = doc();
                sessions.bind(trust.clone(), &before);
                let info = sessions.snapshot().unwrap().remove(0);
                let slot = sessions.0.lock().unwrap().sessions[&info.id.panel].clone();
                *slot.status.lock().unwrap() = Status::Starting;
                let job = StartJob(slot.clone());
                let (entered, entry) = std::sync::mpsc::channel();
                let (release, released) = std::sync::mpsc::channel();
                let worker = trust.clone();
                let open = slot.open.clone();
                let caller = slot.caller();
                let observer = tokio::spawn(async move {
                    worker
                        .start_terminal_owned(
                            spec("/bin/cat"),
                            size(),
                            options(),
                            open,
                            Some(caller),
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
                assert!(observer.await.unwrap_err().is_cancelled());
                assert_eq!(
                    sessions.snapshot().unwrap()[0].state,
                    TerminalSessionState::Starting
                );
                let after = Document::default();
                let removed = std::collections::BTreeSet::from([info.id.panel.clone()]);
                let empty = Default::default();
                let change = Change {
                    before: &before,
                    after: &after,
                    removed: &removed,
                    replaced: &empty,
                    discard: &removed
                        .iter()
                        .map(|id| (id.clone(), Discard::Anything))
                        .collect(),
                };
                let reservation = sessions.prepare(change).unwrap();
                assert!(matches!(
                    sessions
                        .start(info.id.clone(), spec("/bin/cat"), size(), options())
                        .await,
                    Err(TerminalSessionError::Busy)
                ));
                drop(reservation);
                assert!(slot.open.load(Ordering::Acquire));
                if retire {
                    sessions.prepare(change).unwrap().commit();
                    assert!(!slot.open.load(Ordering::Acquire));
                }
                release.send(()).unwrap();
                loop {
                    if !matches!(*slot.status.lock().unwrap(), Status::Starting) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                if !retire {
                    assert!(matches!(*slot.status.lock().unwrap(), Status::Resource(_)));
                    assert!(
                        sessions
                            .prepare(Change {
                                discard: &Default::default(),
                                ..change
                            })
                            .is_err()
                    );
                    sessions.prepare(change).unwrap().commit();
                }
                loop {
                    match trust.reap_processes().await {
                        Err(TrustError::Capacity) => {}
                        result => result.unwrap(),
                    };
                    if trust.tracked_processes().is_ok_and(|n| n == 0) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                owner.shutdown().await.unwrap();
            }
        });
    }
    #[test]
    fn a_starting_session_closes_without_discard_and_its_late_process_is_reaped() {
        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
            let sessions = TerminalSessions::unbound();
            let before = doc();
            sessions.bind(trust.clone(), &before);
            let info = sessions.snapshot().unwrap().remove(0);
            let slot = sessions.0.lock().unwrap().sessions[&info.id.panel].clone();
            *slot.status.lock().unwrap() = Status::Starting;
            let job = StartJob(slot.clone());
            let (entered, entry) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let worker = trust.clone();
            let open = slot.open.clone();
            let caller = slot.caller();
            // A real native start, held between spawn and adoption.
            let starting = tokio::spawn(async move {
                worker
                    .start_terminal_owned(
                        spec("/bin/cat"),
                        size(),
                        options(),
                        open,
                        Some(caller),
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
            assert_eq!(
                sessions.snapshot().unwrap()[0].state,
                TerminalSessionState::Starting
            );
            let after = Document::default();
            let removed = std::collections::BTreeSet::from([info.id.panel.clone()]);
            let empty = Default::default();
            sessions
                .prepare(Change {
                    before: &before,
                    after: &after,
                    removed: &removed,
                    replaced: &empty,
                    discard: &Default::default(),
                })
                .expect("a starting terminal closes like legacy, without discard")
                .commit();
            assert!(!slot.open.load(Ordering::Acquire));
            release.send(()).unwrap();
            assert!(matches!(
                starting.await.unwrap(),
                Ok(Err(TerminalSessionError::Stale))
            ));
            loop {
                match trust.reap_processes().await {
                    Err(TrustError::Capacity) => {}
                    result => result.unwrap(),
                };
                if trust.tracked_processes().is_ok_and(|n| n == 0) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            owner.shutdown().await.unwrap();
        });
    }
    #[test]
    fn closing_an_exited_session_reaps_even_after_its_watch_notification_was_consumed() {
        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
            let sessions = TerminalSessions::unbound();
            let before = doc();
            sessions.bind(trust.clone(), &before);
            let info = sessions.snapshot().unwrap().remove(0);
            sessions
                .start(info.id.clone(), spec("/usr/bin/true"), size(), options())
                .await
                .unwrap();
            loop {
                trust.reap_processes().await.unwrap();
                if sessions.snapshot().unwrap()[0].state == TerminalSessionState::Exited {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let after = Document::default();
            let removed = std::collections::BTreeSet::from([info.id.panel]);
            let empty = Default::default();
            sessions
                .prepare(Change {
                    before: &before,
                    after: &after,
                    removed: &removed,
                    replaced: &empty,
                    discard: &Default::default(),
                })
                .unwrap()
                .commit();
            let mut activity = trust.process_activity();
            assert_eq!(*activity.borrow_and_update(), 0);
            let driving = trust.clone();
            let driver = tokio::spawn(async move { driving.drive_processes().await });
            loop {
                if trust.tracked_processes().is_ok_and(|n| n == 0) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            driver.abort();
            let _ = driver.await;
            owner.shutdown().await.unwrap();
        });
    }
    #[test]
    fn restored_session_overflow_is_explicit_and_can_be_reduced_without_native_work() {
        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                .open_trust(crate::workspace::SettingsView::defaults())
                .await
                .unwrap();
            let trust = owner.handle();
            let mut before = Document::default();
            let mut operations = vec![];
            for n in 0..MAX_TERMINAL_SESSIONS + 2 {
                let mut batch = doc();
                let record = batch.panels.pop_first().unwrap().1;
                operations.push(Operation::CreatePanel {
                    id: PanelId::new(format!("terminal-{n}")).unwrap(),
                    panel: record,
                    target: PlacementTarget::window(WindowId::main()),
                });
            }
            before
                .apply_batch(
                    &Batch {
                        operations,
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
            let sessions = TerminalSessions::unbound();
            sessions.bind(trust.clone(), &before);
            assert!(matches!(
                sessions.snapshot(),
                Err(TerminalSessionError::Capacity)
            ));
            let mut intermediate = before.clone();
            let first = PanelId::new("terminal-65").unwrap();
            let retired = std::collections::BTreeSet::from([first.clone()]);
            intermediate
                .apply_batch(
                    &Batch {
                        operations: vec![Operation::RemovePanel { id: first }],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
            let no_ids = Default::default();
            sessions
                .prepare(Change {
                    before: &before,
                    after: &intermediate,
                    removed: &retired,
                    replaced: &no_ids,
                    discard: &Default::default(),
                })
                .unwrap()
                .commit();
            assert!(matches!(
                sessions.snapshot(),
                Err(TerminalSessionError::Capacity)
            ));
            let before = intermediate;
            let mut after = before.clone();
            let id = PanelId::new("terminal-64").unwrap();
            let removed = std::collections::BTreeSet::from([id.clone()]);
            after
                .apply_batch(
                    &Batch {
                        operations: vec![Operation::RemovePanel { id }],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
            let empty = Default::default();
            sessions
                .prepare(Change {
                    before: &before,
                    after: &after,
                    removed: &removed,
                    replaced: &empty,
                    discard: &Default::default(),
                })
                .unwrap()
                .commit();
            assert_eq!(sessions.snapshot().unwrap().len(), 64);
            assert_eq!(trust.tracked_processes().unwrap(), 0);
            assert!(
                sessions
                    .prepare(Change {
                        before: &after,
                        after: &before,
                        removed: &empty,
                        replaced: &empty,
                        discard: &Default::default()
                    })
                    .is_err()
            );
            assert_eq!(sessions.snapshot().unwrap().len(), 64);
            sessions.shutdown();
            owner.shutdown().await.unwrap();
        });
    }
    #[test]
    fn session_launch_receipts_survive_canceled_observers_and_stop_fences_late_work() {
        run(async {
            for native_admitted in [false, true] {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
                let sessions = TerminalSessions::unbound();
                sessions.bind(trust.clone(), &doc());
                let id = sessions.snapshot().unwrap().remove(0).id;
                let request = rpc::LaunchRequest {
                    session: id.clone(),
                    operation: 1,
                    program: cate_protocol::file_rpc::FilePath::Utf8("/bin/cat".into()),
                    args: vec![],
                    environment: BTreeMap::new(),
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: options().palette,
                };
                let slot = sessions.0.lock().unwrap().sessions[&id.panel].clone();
                *slot.status.lock().unwrap() = Status::Starting;
                *slot.launch.lock().unwrap() = Some(LaunchRecord {
                    kind: LaunchKind::Command,
                    request: request.clone(),
                    reply: None,
                    previous_operation: 0,
                });
                let job = LaunchJob {
                    start: Some(StartJob(slot.clone())),
                    slot: slot.clone(),
                    request: request.clone(),
                    previous: None,
                    committed: false,
                };
                let stop = rpc::StopRequest {
                    session: id,
                    operation: 1,
                    discard: true,
                };
                if native_admitted {
                    let (entered, entry) = std::sync::mpsc::channel();
                    let (release, released) = std::sync::mpsc::channel();
                    let worker = trust.clone();
                    let open = slot.launch_open.clone();
                    let caller = slot.caller();
                    let observer = tokio::spawn(async move {
                        worker
                            .start_terminal_owned(
                                spec("/bin/cat"),
                                size(),
                                options(),
                                open,
                                Some(caller),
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
                    assert_eq!(sessions.snapshot().unwrap()[0].launch_operation, 0);
                    observer.abort();
                    assert!(observer.await.unwrap_err().is_cancelled());
                    assert!(matches!(
                        sessions.launch(request.clone()).await,
                        Err(TerminalSessionError::Busy)
                    ));
                    assert!(matches!(
                        sessions.stop(stop.clone()).unwrap().outcome,
                        rpc::StopOutcome::Pending
                    ));
                    release.send(()).unwrap();
                    loop {
                        if slot
                            .launch
                            .lock()
                            .unwrap()
                            .as_ref()
                            .unwrap()
                            .reply
                            .is_some()
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    let first = sessions.launch(request.clone()).await.unwrap();
                    assert!(matches!(first.outcome, rpc::LaunchOutcome::Started { .. }));
                    assert_eq!(sessions.launch(request.clone()).await.unwrap(), first);
                    loop {
                        match trust.reap_processes().await {
                            Err(TrustError::Capacity) => {}
                            result => result.unwrap(),
                        };
                        if let Ok(reply) = sessions.stop(stop.clone())
                            && matches!(reply.outcome, rpc::StopOutcome::Stopped { .. })
                        {
                            assert_eq!(sessions.stop(stop.clone()).unwrap(), reply);
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                } else {
                    assert!(matches!(
                        sessions.stop(stop.clone()).unwrap().outcome,
                        rpc::StopOutcome::Pending
                    ));
                    let reply = trust
                        .start_terminal_owned(
                            spec("/bin/cat"),
                            size(),
                            options(),
                            slot.launch_open.clone(),
                            Some(slot.caller()),
                            move |result| job.complete(result),
                        )
                        .await
                        .unwrap();
                    assert!(matches!(
                        reply.outcome,
                        rpc::LaunchOutcome::Rejected {
                            reason: rpc::LaunchRejection::Gone
                        }
                    ));
                    assert_eq!(sessions.launch(request.clone()).await.unwrap(), reply);
                    assert_eq!(trust.tracked_processes().unwrap(), 0);
                    assert_eq!(
                        sessions.stop(stop.clone()).unwrap().outcome,
                        rpc::StopOutcome::NoProcess
                    );
                }
                sessions.shutdown();
                owner.shutdown().await.unwrap();
            }
        });
    }
    #[test]
    fn native_capacity_rejection_restores_the_previous_launch_receipt_and_operation_head() {
        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                .open_trust(crate::workspace::SettingsView::defaults())
                .await
                .unwrap();
            let trust = owner.handle();
            let sessions = TerminalSessions::unbound();
            sessions.bind(trust.clone(), &doc());
            let id = sessions.snapshot().unwrap().remove(0).id;
            let request = rpc::LaunchRequest {
                session: id,
                operation: 1,
                program: cate_protocol::file_rpc::FilePath::Utf8("/bin/cat".into()),
                args: vec![],
                environment: BTreeMap::new(),
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: options().palette,
            };
            let refused = sessions.launch(request.clone()).await.unwrap();
            assert!(matches!(
                refused.outcome,
                rpc::LaunchOutcome::Rejected {
                    reason: rpc::LaunchRejection::Untrusted
                }
            ));
            assert_eq!(sessions.snapshot().unwrap()[0].launch_operation, 1);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let (entered, entry) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let worker = trust.clone();
            let busy = tokio::spawn(async move {
                worker
                    .control_terminal(
                        u64::MAX,
                        rpc::TerminalAction::Input { bytes: vec![1] },
                        0,
                        Arc::new(AtomicBool::new(true)),
                        move |_| {
                            entered.send(()).unwrap();
                            released.recv_timeout(Duration::from_secs(10)).unwrap();
                        },
                    )
                    .await
            });
            tokio::task::spawn_blocking(move || {
                entry.recv_timeout(Duration::from_secs(10)).unwrap()
            })
            .await
            .unwrap();
            let mut next = request.clone();
            next.operation = 2;
            let line = trust.fill_worker_line();
            assert!(matches!(
                sessions.launch(next.clone()).await,
                Err(TerminalSessionError::Busy)
            ));
            assert_eq!(sessions.snapshot().unwrap()[0].launch_operation, 1);
            assert_eq!(sessions.launch(request.clone()).await.unwrap(), refused);
            drop(line);
            release.send(()).unwrap();
            busy.await.unwrap().unwrap();
            let started = sessions.launch(next.clone()).await.unwrap();
            assert!(matches!(
                started.outcome,
                rpc::LaunchOutcome::Started { .. }
            ));
            assert_eq!(sessions.launch(next.clone()).await.unwrap(), started);
            assert_eq!(sessions.snapshot().unwrap()[0].launch_operation, 2);
            assert!(matches!(
                sessions.launch(request).await,
                Err(TerminalSessionError::Conflict)
            ));
            sessions.shutdown();
            owner.shutdown().await.unwrap();
        });
    }
    #[test]
    fn unsupported_worktree_bindings_cannot_fall_back_to_launching_in_the_workspace_root() {
        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
            let mut before = doc();
            let worktree = WorktreeId::new("checkout").unwrap();
            before
                .apply_batch(
                    &Batch {
                        operations: vec![Operation::SetWorktree {
                            id: worktree.clone(),
                            worktree: Worktree {
                                path: fixture.root().join("checkout").to_str().unwrap().into(),
                                color: "blue".into(),
                                label: None,
                                pr_number: None,
                                status: WorktreeStatus::Creating,
                            },
                        }],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
            let sessions = TerminalSessions::unbound();
            sessions.bind(trust.clone(), &before);
            let mut after = before.clone();
            after
                .apply_batch(
                    &Batch {
                        operations: vec![Operation::SetPanelWorktree {
                            id: PanelId::new("terminal").unwrap(),
                            worktree: Some(worktree),
                        }],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
            let ids = Default::default();
            let id = sessions.snapshot().unwrap().remove(0).id;
            sessions
                .prepare(Change {
                    before: &before,
                    after: &after,
                    removed: &ids,
                    replaced: &ids,
                    discard: &ids
                        .iter()
                        .map(|id| (id.clone(), Discard::Anything))
                        .collect(),
                })
                .unwrap()
                .commit();
            let rebound = sessions.snapshot().unwrap().remove(0);
            assert_ne!(rebound.id, id);
            assert_eq!(rebound.state, TerminalSessionState::Unsupported);
            let restored = TerminalSessions::unbound();
            restored.bind(trust.clone(), &after);
            let info = restored.snapshot().unwrap().remove(0);
            assert_eq!(info.state, TerminalSessionState::Unsupported);
            let request = rpc::LaunchRequest {
                session: info.id,
                operation: 1,
                program: cate_protocol::file_rpc::FilePath::Utf8("/bin/cat".into()),
                args: vec![],
                environment: BTreeMap::new(),
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: options().palette,
            };
            assert!(matches!(
                restored.launch(request).await,
                Err(TerminalSessionError::NotReady)
            ));
            assert_eq!(trust.tracked_processes().unwrap(), 0);
            sessions.shutdown();
            restored.shutdown();
            owner.shutdown().await.unwrap();
        });
    }

    #[test]
    fn terminal_and_agent_launch_continue_only_in_the_registered_worktree() {
        use cate_protocol::{DocumentMutation, OperationKey, repository_rpc::AdoptWorktreeRequest};
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};

        struct FixtureDocument;
        impl DocumentGuard for FixtureDocument {
            fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
                Ok(())
            }
        }

        run(async {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let fixture_root = fixture.root().canonicalize().unwrap();
            let root = fixture_root.join("p");
            let checkout = fixture_root.join("checkout");
            fs::create_dir(&root).unwrap();
            let git = |args: &[&str]| {
                let result = Command::new("/usr/bin/git")
                    .env_clear()
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .args([
                        "-c",
                        "user.name=Cate Fixture",
                        "-c",
                        "user.email=cate@example.invalid",
                    ])
                    .args(args)
                    .current_dir(&root)
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
            };
            git(&["init", "-q", "-b", "fixture"]);
            git(&["commit", "-q", "--allow-empty", "-m", "Initial"]);
            git(&[
                "worktree",
                "add",
                "-q",
                "--detach",
                checkout.to_str().unwrap(),
            ]);
            let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let task = config
                .acquire_local_endpoint()
                .unwrap()
                .start_document(Arc::new(FixtureDocument))
                .await
                .unwrap();
            let owner = task
                .endpoint
                .clone()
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

            let worktree = WorktreeId::new("checkout").unwrap();
            let panel = PanelId::new("terminal").unwrap();
            let second = PanelId::new("second").unwrap();
            let agent_panel = PanelId::new("agent").unwrap();
            let create = |id: PanelId, target| Operation::CreatePanel {
                id,
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "fixture".into(),
                    canvas: None,
                    worktree: Some(worktree.clone()),
                    fields: Default::default(),
                },
                target,
            };
            task.handle
                .apply(DocumentMutation {
                    epoch: task.endpoint.epoch().clone(),
                    base_sequence: 0,
                    key: OperationKey {
                        client: ClientId::new("worktree-terminal").unwrap(),
                        counter: 1,
                    },
                    batch: Batch {
                        operations: vec![
                            Operation::SetWorktree {
                                id: worktree.clone(),
                                worktree: Worktree {
                                    path: checkout.to_str().unwrap().into(),
                                    color: "blue".into(),
                                    label: None,
                                    pr_number: None,
                                    status: WorktreeStatus::Ready,
                                },
                            },
                            create(panel.clone(), PlacementTarget::window(WindowId::main())),
                            create(second.clone(), PlacementTarget::window(WindowId::main())),
                            create(
                                agent_panel.clone(),
                                PlacementTarget::window(WindowId::main()),
                            ),
                        ],
                        discard: Default::default(),
                    },
                })
                .await
                .unwrap();
            let shell_output = fixture_root.join("shell-cwd");
            let shell = crate::TerminalShellProfile {
                preferred: Some(crate::ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![
                        "-c".into(),
                        "/bin/pwd > \"$1\"".into(),
                        "fixture".into(),
                        shell_output.to_str().unwrap().into(),
                    ],
                }),
                fallbacks: vec![],
                home: fixture_root.clone(),
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            }
            .resolve()
            .unwrap();
            let sessions = TerminalSessions::with_shell(Some(shell));
            sessions.bind(
                trust.clone(),
                &task.handle.snapshot().await.unwrap().document,
            );
            sessions.bind_document_handle(task.handle.clone());
            let request = |panel: &PanelId, operation| {
                let id = sessions
                    .snapshot()
                    .unwrap()
                    .into_iter()
                    .find(|info| &info.id.panel == panel)
                    .unwrap()
                    .id;
                rpc::LaunchRequest {
                    session: id,
                    operation,
                    program: cate_protocol::file_rpc::FilePath::Utf8("/bin/pwd".into()),
                    args: vec![],
                    environment: BTreeMap::new(),
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: options().palette,
                }
            };
            let gone = rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Gone,
            };
            assert_eq!(
                sessions.launch(request(&panel, 1)).await.unwrap().outcome,
                gone
            );
            let linked = crate::repository::inventory(&root)
                .unwrap()
                .linked
                .remove(0);
            trust
                .adopt_worktree(
                    &task.handle,
                    AdoptWorktreeRequest {
                        registration: linked.registration,
                        observation: linked.observation.unwrap(),
                    },
                )
                .await
                .unwrap();
            let rpc::LaunchOutcome::Started { terminal } =
                sessions.launch(request(&panel, 2)).await.unwrap().outcome
            else {
                panic!("verified checkout launch was rejected")
            };
            let finished_frame = |terminal| {
                let trust = trust.clone();
                async move {
                    let process = crate::TrustedProcessId::from_number(terminal);
                    loop {
                        // Codex is asked about its hooks at the same time.
                        match trust.reap_processes().await {
                            Err(crate::TrustError::Capacity) => {}
                            result => result.unwrap(),
                        }
                        if matches!(trust.cached_terminal_finished(process), Ok(Some(true))) {
                            match trust.terminal_frame(process).await {
                                Err(TrustedProcessError::Capacity) => {}
                                frame => return frame.unwrap(),
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            };
            let frame = finished_frame(terminal).await;
            let output: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
            assert!(output.contains(checkout.to_str().unwrap()), "{output:?}");
            let rpc::LaunchOutcome::Started { terminal } = sessions
                .continue_shell(rpc::ContinueShellRequest {
                    session: request(&panel, 2).session,
                    operation: 1,
                    source: frame.cursor,
                })
                .await
                .unwrap()
                .outcome
            else {
                panic!("verified worktree continuation was rejected");
            };
            finished_frame(terminal).await;
            assert_eq!(
                fs::read_to_string(shell_output).unwrap().trim(),
                checkout.to_str().unwrap()
            );

            let agent_output = fixture_root.join("agent-cwd");
            let executable = fixture_root.join("codex");
            fs::write(&executable, b"#!/bin/sh\n[ \"${1-}\" != app-server ] || exit 1\n/bin/pwd > \"$FIXTURE_OUTPUT\"\n").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let bridge = fixture_root.join("hook-bridge");
            fs::write(&bridge, b"#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&bridge, fs::Permissions::from_mode(0o700)).unwrap();
            let provider = cate_model::AgentProvider::Codex;
            sessions
                .configure_agent_launches(BTreeMap::from([(
                    provider,
                    AgentLaunchProfile {
                        executable,
                        environment: BTreeMap::from([(
                            "FIXTURE_OUTPUT".into(),
                            agent_output.to_str().unwrap().into(),
                        )]),
                        hook_bridge: Some(bridge),
                    },
                )]))
                .unwrap();
            let launch = request(&agent_panel, 1);
            let rpc::LaunchOutcome::Started { terminal } = sessions
                .launch_configured_agent(rpc::AgentLaunchRequest {
                    provider,
                    setup: None,
                    prompt: None,
                    terminal: rpc::ShellLaunchRequest {
                        session: launch.session,
                        operation: launch.operation,
                        size: launch.size,
                        history_lines: launch.history_lines,
                        palette: launch.palette,
                    },
                })
                .await
                .unwrap()
                .outcome
            else {
                panic!("verified worktree agent launch was rejected");
            };
            let agent_frame = finished_frame(terminal).await;
            assert_eq!(
                fs::read_to_string(agent_output).unwrap().trim(),
                checkout.to_str().unwrap()
            );
            assert!(checkout.join(".codex/hooks.json").is_file());
            // Codex reads these in the linked worktree.
            assert!(root.join(".codex/hooks.json").is_file());

            let old = fixture_root.join("former-checkout");
            git(&[
                "worktree",
                "move",
                checkout.to_str().unwrap(),
                old.to_str().unwrap(),
            ]);
            git(&[
                "worktree",
                "add",
                "-q",
                "--detach",
                checkout.to_str().unwrap(),
            ]);
            assert_eq!(
                sessions.launch(request(&second, 1)).await.unwrap().outcome,
                gone
            );
            let replacement = crate::repository::inventory(&root).unwrap().linked.into_iter().find(|entry| {
                matches!(&entry.checkout, cate_protocol::repository_rpc::LinkedCheckout::Ready { path: cate_protocol::file_rpc::FilePath::Utf8(path) } if Path::new(path) == checkout)
            }).unwrap();
            trust
                .adopt_worktree(
                    &task.handle,
                    AdoptWorktreeRequest {
                        registration: replacement.registration,
                        observation: replacement.observation.unwrap(),
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                sessions
                    .continue_shell(rpc::ContinueShellRequest {
                        session: request(&agent_panel, 1).session,
                        operation: 1,
                        source: agent_frame.cursor,
                    })
                    .await
                    .unwrap()
                    .outcome,
                gone
            );
            sessions.shutdown();
            owner.shutdown().await.unwrap();
            task.handle.shutdown().await.unwrap();
            task.task.await.unwrap().unwrap();
        });
    }
}
