//! Starting an agent CLI in a new terminal: the runtime's launchable agents,
//! the panel being created for a pick, and the start once its terminal is idle.

use super::terminal_session::TerminalViews;
use cate_client::LocalEditId;
use cate_desktop::AgentNotificationSnapshot;
use cate_desktop::LocalReconnectSession;
use cate_model::{AgentHookMode, AgentProvider, Batch, EpochId, Operation, PanelId, PanelKind};
use cate_protocol::RpcErrorCode;
use cate_protocol::agent_rpc::{AgentHookTrust, HookModeChange, HookPolicySnapshot, SourceLines};
use cate_protocol::external_api::TerminalResource;
use cate_protocol::screen_rpc::ScreenExit;
use cate_protocol::terminal_rpc::{
    AgentSetup, AgentSetupAction, LaunchOutcome, SessionInfo, SessionState, StopRequest,
};
use gpui_kit::{Image, ImageFormat};
use std::sync::{Arc, LazyLock};

const PROVIDER_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
/// How often open Providers settings re-probe the CLIs (legacy setup watch).
const SETUP_REFRESH: std::time::Duration = std::time::Duration::from_secs(15);
/// How long a failed changed-lines watch waits before reading again.
/// How soon a launch the busy runtime did not take is asked for again.
const LAUNCH_RETRY: std::time::Duration = std::time::Duration::from_millis(250);
/// How long a busy runtime is asked before the launch fails.
const LAUNCH_ABANDON: std::time::Duration = std::time::Duration::from_secs(10);
const LINES_RETRY: std::time::Duration = std::time::Duration::from_secs(10);
/// How often a silent Codex agent's hook trust is read again (legacy 15 s).
const HOOK_TRUST_REFRESH: std::time::Duration = std::time::Duration::from_secs(15);
/// A trust read without an answer by then is given up (its connection went).
const HOOK_TRUST_ABANDON: std::time::Duration = std::time::Duration::from_secs(30);

/// An install or sign-in terminal started from Settings › Providers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SetupRun {
    pub provider: AgentProvider,
    pub action: AgentSetupAction,
    pub panel: PanelId,
    /// Its command has run; it is done once it is no longer running.
    running: bool,
    /// Cancel stopped it: it ends without failing.
    cancelled: bool,
    /// The runtime was asked to stop it.
    stop_sent: bool,
}

impl SetupRun {
    /// Stops the setup's command. While the client is reading its terminals
    /// it takes no stop: `reconcile_setup` then sends it.
    fn stop(
        &mut self,
        client: &mut LocalReconnectSession,
        session: &SessionInfo,
    ) -> Result<(), String> {
        use cate_client::TerminalConnectionIssue::{Capacity, NotReady};
        match client.stop_terminal(StopRequest {
            session: session.id.clone(),
            operation: session.stop_operation + 1,
            discard: true,
        }) {
            Ok(_) => {
                self.stop_sent = true;
                Ok(())
            }
            Err(NotReady | Capacity) => Ok(()),
            Err(_) => Err("The setup could not be cancelled.".into()),
        }
    }
}

/// How far a setup terminal got, from its session (absent: its panel closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SetupStep {
    NotStarted,
    Running,
    Done { failed: bool },
}

fn setup_step(session: Option<&SessionInfo>, exit: Option<ScreenExit>) -> SetupStep {
    let Some(session) = session else {
        return SetupStep::Done { failed: false };
    };
    match session.state {
        SessionState::Idle if session.launch_operation == 0 => SetupStep::NotStarted,
        SessionState::Starting
        | SessionState::Continuing
        | SessionState::Running
        | SessionState::Stopping => SetupStep::Running,
        // Stopped from its terminal: the user ended it.
        SessionState::Stopped => SetupStep::Done { failed: false },
        // Legacy failed a setup whose command exited non-zero; the exit
        // record may arrive after the session reads Exited.
        SessionState::Exited => match exit {
            Some(exit) => SetupStep::Done {
                failed: exit.code != Some(0),
            },
            None => SetupStep::Running,
        },
        SessionState::Idle | SessionState::Unsupported | SessionState::Unavailable => {
            SetupStep::Done { failed: true }
        }
    }
}

/// What the spawn row shows: `None` until the runtime has answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AgentSpawnScreen {
    pub agents: Option<Vec<AgentProvider>>,
    pub starting: Option<AgentProvider>,
    /// The workspace's saved hook modes; providers without an entry use Auto.
    pub hooks: Option<HookPolicySnapshot>,
    pub hooks_changing: bool,
    /// Each agent CLI's installation and sign-in, once the runtime probed them.
    pub setups: Option<Vec<AgentSetup>>,
    /// How Codex answers permission checks in this workspace, read while
    /// Settings › Providers is open.
    pub approval: Option<cate_protocol::terminal_rpc::AgentApproval>,
    /// The setup terminal being opened or still running.
    pub setup: Option<SetupRun>,
    /// The last setup, when its command failed: its terminal has details.
    pub setup_failed: Option<SetupRun>,
    /// Settings › Providers is open, so the probes are kept current.
    pub setup_watched: bool,
    /// Lines each agent terminal session changed, from its recorded edits.
    pub changed_lines: Vec<SourceLines>,
    /// Silent Codex agents whose CLI lists Cate's hooks as untrusted or
    /// modified (legacy `hooksNeedApproval`).
    pub hooks_need_approval: Vec<TerminalResource>,
}

impl AgentSpawnScreen {
    pub fn hook_mode(&self, provider: AgentProvider) -> Option<AgentHookMode> {
        let hooks = self.hooks.as_ref()?;
        Some(hooks.overrides.get(&provider).copied().unwrap_or_default())
    }

    /// The lines an agent terminal session changed, when it changed any.
    pub fn changed_lines(
        &self,
        session: &cate_protocol::terminal_rpc::SessionId,
    ) -> Option<&SourceLines> {
        self.changed_lines
            .iter()
            .find(|lines| &lines.source == session)
    }
}

struct Opening {
    edit: Option<LocalEditId>,
    epoch: EpochId,
    panel: PanelId,
    provider: AgentProvider,
    setup: Option<AgentSetupAction>,
    /// What the agent starts with, such as a review of recorded edits.
    prompt: Option<String>,
    launched: bool,
    /// The runtime was too busy to take the launch.
    busy: Option<Busy>,
}

/// When a launch is asked for again, and when it is given up.
#[derive(Clone, Copy)]
struct Busy {
    retry: tokio::time::Instant,
    until: tokio::time::Instant,
}

impl Opening {
    /// Plans another try of a launch the runtime refused before taking it.
    /// False once it stayed busy for too long.
    fn launch_again(&mut self, now: tokio::time::Instant) -> bool {
        let until = self.busy.map_or(now + LAUNCH_ABANDON, |busy| busy.until);
        self.launched = false;
        self.busy = Some(Busy {
            retry: now + LAUNCH_RETRY,
            until,
        });
        now < until
    }
}

#[derive(Default)]
pub(super) struct AgentSpawn {
    screen: AgentSpawnScreen,
    epoch: Option<EpochId>,
    opening: Option<Opening>,
    /// The runtime is still reading the login PATH; ask again then.
    retry_providers: Option<tokio::time::Instant>,
    /// Another client's probe is running; probe again then.
    retry_setups: Option<tokio::time::Instant>,
    /// Probe again then, while Providers settings are open.
    refresh_setups: Option<tokio::time::Instant>,
    /// Read the changed lines again then, after the watch failed.
    retry_lines: Option<tokio::time::Instant>,
    /// Silent Codex agents and when to read their hook trust next.
    hook_trust_due: Vec<(TerminalResource, tokio::time::Instant)>,
    /// The trust read in flight, given up at the instant.
    hook_trust_pending: Option<(TerminalResource, tokio::time::Instant)>,
    /// An agent terminal whose launch the runtime confirmed before the
    /// session catalog shows it; no shell auto-starts there meanwhile.
    launched: Option<PanelId>,
}

impl AgentSpawn {
    pub fn screen(&self) -> &AgentSpawnScreen {
        &self.screen
    }

    /// The terminal an agent CLI is about to launch in, or was just
    /// launched in while the session catalog has not caught up.
    pub fn opening_panel(&self) -> Option<&PanelId> {
        self.opening
            .as_ref()
            .map(|opening| &opening.panel)
            .or(self.launched.as_ref())
    }

    /// When the worker must wake to ask for providers again (the runtime
    /// answered Busy while it reads the login PATH).
    pub fn retry_deadline(&self) -> Option<tokio::time::Instant> {
        self.retry_providers
            .into_iter()
            .chain(self.retry_setups)
            .chain(self.refresh_setups)
            .chain(self.retry_lines)
            .chain(
                self.opening
                    .as_ref()
                    .filter(|opening| !opening.launched)
                    .and_then(|opening| opening.busy)
                    .map(|busy| busy.retry),
            )
            // While a trust read waits, the next one waits for its answer.
            .chain(match &self.hook_trust_pending {
                Some((_, until)) => Some(*until),
                None => self.hook_trust_due.iter().map(|(_, due)| *due).min(),
            })
            .min()
    }

    /// Keep the setup probes current while Providers settings are open.
    pub fn watch_setup(&mut self, client: Option<&mut LocalReconnectSession>, watched: bool) {
        if self.screen.setup_watched == watched {
            return;
        }
        self.screen.setup_watched = watched;
        self.refresh_setups = None;
        if watched && let Some(client) = client {
            self.refresh(client);
            client.request_agent_approval();
            self.refresh_setups = Some(tokio::time::Instant::now() + SETUP_REFRESH);
        }
    }

    pub fn refresh(&mut self, client: &mut LocalReconnectSession) {
        client.request_agent_providers();
        client.request_agent_hooks(None);
        client.request_agent_setups();
    }

    /// Save one provider's hook mode against the policy on screen.
    pub fn set_hook_mode(
        &mut self,
        client: &mut LocalReconnectSession,
        provider: AgentProvider,
        mode: AgentHookMode,
    ) -> Result<(), String> {
        let expected = self
            .screen
            .hooks
            .as_ref()
            .map(|hooks| hooks.cursor.clone())
            .ok_or("Agent hook settings are still loading.")?;
        if self.screen.hooks_changing
            || !client.request_agent_hooks(Some(HookModeChange {
                expected,
                provider,
                mode,
            }))
        {
            return Err("Agent hook settings are busy. Try again.".into());
        }
        self.screen.hooks_changing = true;
        Ok(())
    }

    /// Queue the new terminal panel for a pick; the start follows once the
    /// runtime has the panel and its terminal is idle.
    pub fn pick(
        &mut self,
        client: &mut LocalReconnectSession,
        epoch: EpochId,
        provider: AgentProvider,
        setup: Option<AgentSetupAction>,
        operation: Operation,
    ) -> Result<(), String> {
        let mut operation = operation;
        let name = provider.definition().display_name;
        if self.opening.is_some() {
            return Err("Another agent is still starting.".into());
        }
        if setup.is_some() && self.screen.setup.is_some() {
            return Err("Another agent setup is still running.".into());
        }
        let Operation::CreatePanel { id, panel, .. } = &mut operation else {
            return Err(format!("{name} could not be started."));
        };
        if let Some(action) = setup {
            // Legacy titled its setup terminals "Install Codex", "Sign in to Codex".
            panel.title = match action {
                AgentSetupAction::Install => format!("Install {name}"),
                AgentSetupAction::SignIn => format!("Sign in to {name}"),
            };
            panel.fields.insert(
                cate_model::TERMINAL_TITLE_OVERRIDE.into(),
                serde_json::Value::Bool(true),
            );
        }
        // Only an installer runs for a CLI that is not on the PATH.
        let found = self
            .screen
            .agents
            .as_ref()
            .is_some_and(|agents| agents.contains(&provider));
        if panel.kind != PanelKind::Terminal
            || super::layout_session::editable_epoch(client) != Some(&epoch)
            || !(found || setup == Some(AgentSetupAction::Install))
        {
            return Err(format!("{name} is not available in this workspace."));
        }
        let panel = id.clone();
        let edit = client
            .submit(Batch {
                operations: vec![operation],
                discard: Default::default(),
            })
            .map_err(|error| format!("A terminal for {name} could not be created. {error}"))?;
        if let Some(action) = setup {
            self.screen.setup_failed = None;
            self.screen.setup = Some(SetupRun {
                provider,
                action,
                panel: panel.clone(),
                running: false,
                cancelled: false,
                stop_sent: false,
            });
        } else {
            self.screen.starting = Some(provider);
        }
        self.opening = Some(Opening {
            edit: Some(edit),
            epoch,
            panel,
            provider,
            setup,
            prompt: None,
            launched: false,
            busy: None,
        });
        Ok(())
    }

    /// Queue a new terminal whose agent starts with a review of recorded
    /// edits (legacy "Review with…").
    pub fn pick_review(
        &mut self,
        client: &mut LocalReconnectSession,
        epoch: EpochId,
        provider: AgentProvider,
        prompt: String,
        mut operation: Operation,
    ) -> Result<(), String> {
        if let Operation::CreatePanel { panel, .. } = &mut operation {
            panel.title = "Review changes".into();
            panel.fields.insert(
                cate_model::TERMINAL_TITLE_OVERRIDE.into(),
                serde_json::Value::Bool(true),
            );
        }
        self.pick(client, epoch, provider, None, operation)?;
        if let Some(opening) = &mut self.opening {
            opening.prompt = Some(prompt);
        }
        Ok(())
    }

    /// Advance the start and return a notice for the user, if any.
    pub fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        terminals: &TerminalViews,
        activity: Option<&AgentNotificationSnapshot>,
    ) -> Option<String> {
        let Some(client) = client else {
            self.forget();
            self.forget_hook_trust();
            return None;
        };
        let epoch = super::layout_session::editable_epoch(client).cloned();
        if epoch != self.epoch {
            // A new runtime may offer different agents.
            self.forget();
            self.epoch = epoch.clone();
            self.screen.hooks = None;
            self.screen.hooks_changing = false;
            self.retry_providers = None;
            self.retry_setups = None;
            self.retry_lines = None;
            self.screen.setups = None;
            self.screen.approval = None;
            self.screen.setup_failed = None;
            self.screen.changed_lines.clear();
            self.forget_hook_trust();
            if epoch.is_some() {
                client.request_agent_providers();
                client.request_agent_hooks(None);
            }
        }
        match client.take_agent_providers() {
            Some(Ok(agents)) => {
                // The providers answer once the login PATH is known: probe
                // the same CLIs for installation and sign-in.
                if self.screen.setups.is_none() {
                    client.request_agent_setups();
                }
                self.screen.agents = Some(agents);
            }
            Some(Err(cate_protocol::RpcErrorCode::ResourceExhausted)) => {
                self.retry_providers = Some(tokio::time::Instant::now() + PROVIDER_RETRY);
            }
            Some(Err(_)) => self.screen.agents = Some(Vec::new()),
            None => {}
        }
        let now = tokio::time::Instant::now();
        if self.retry_providers.is_some_and(|at| at <= now) {
            // A request that cannot go out yet waits another interval
            // instead of waking the worker in a loop.
            self.retry_providers =
                (!client.request_agent_providers()).then(|| now + PROVIDER_RETRY);
        }
        match client.take_agent_setups() {
            Some(Ok(setups)) => self.screen.setups = Some(setups),
            Some(Err(cate_protocol::RpcErrorCode::ResourceExhausted)) => {
                self.retry_setups = Some(now + PROVIDER_RETRY);
            }
            Some(Err(_)) | None => {}
        }
        if self.retry_setups.is_some_and(|at| at <= now) {
            self.retry_setups = (!client.request_agent_setups()).then(|| now + PROVIDER_RETRY);
        }
        if let Some(Ok(approval)) = client.take_agent_approval() {
            self.screen.approval = Some(approval);
        }
        if self.refresh_setups.is_some_and(|at| at <= now) {
            self.refresh(client);
            client.request_agent_approval();
            self.refresh_setups = Some(now + SETUP_REFRESH);
        }
        self.reconcile_changed_lines(client, epoch.is_some(), now);
        let silent =
            activity.map_or_else(Vec::new, |activity| silent_codex(activity, &self.screen));
        self.reconcile_hook_trust(client, &silent, now);
        self.reconcile_setup(client, terminals);
        let mut notice = None;
        match client.take_agent_hooks() {
            Some(Ok(hooks)) => {
                self.screen.hooks = Some(hooks);
                self.screen.hooks_changing = false;
            }
            Some(Err(_)) => {
                if self.screen.hooks_changing {
                    notice = Some("The agent hook setting was not saved.".into());
                    // Show the runtime's current policy again.
                    client.request_agent_hooks(None);
                }
                self.screen.hooks_changing = false;
            }
            None => {}
        }
        if self.launched.as_ref().is_some_and(|panel| {
            terminals
                .panes()
                .get(panel)
                .is_none_or(|pane| !pane.awaits_start())
        }) {
            self.launched = None;
        }
        let now = tokio::time::Instant::now();
        if let Some((request, reply)) = client.take_agent_launch()
            && let Some(opening) = self.opening.take_if(|opening| {
                opening.panel == request.terminal.session.panel
                    && !(matches!(reply, Err(RpcErrorCode::ResourceExhausted))
                        && opening.launch_again(now))
            })
        {
            self.screen.starting = None;
            if matches!(
                reply,
                Ok(ref reply) if matches!(reply.outcome, LaunchOutcome::Started { .. })
            ) {
                self.launched = Some(opening.panel.clone());
            } else {
                let name = opening.provider.definition().display_name;
                notice = Some(match opening.setup {
                    Some(AgentSetupAction::Install) => format!("{name} setup could not start."),
                    Some(AgentSetupAction::SignIn) => format!("{name} sign-in could not start."),
                    None => format!("{name} could not be started."),
                });
                self.screen.setup = None;
            }
        }
        let Some(opening) = self.opening.as_mut() else {
            return notice;
        };
        let name = opening.provider.definition().display_name;
        let failed = if epoch.as_ref() != Some(&opening.epoch) {
            Some(format!("The workspace changed before {name} could start."))
        } else if let Some(edit) = opening.edit {
            let Some(projection) = client.session().core().projection() else {
                return notice;
            };
            let created = projection
                .confirmed()
                .document
                .panels
                .get(&opening.panel)
                .is_some_and(|panel| panel.kind == PanelKind::Terminal);
            let pending = projection
                .pending()
                .find(|pending| pending.id == edit)
                .map(|pending| pending.issue.is_some());
            match pending {
                Some(true) => {
                    let _ = client.withdraw(edit);
                    Some(format!("A terminal for {name} could not be created."))
                }
                Some(false) => return notice,
                None if created => {
                    opening.edit = None;
                    None
                }
                None => Some(format!("A terminal for {name} could not be created.")),
            }
        } else {
            None
        };
        if failed.is_some() {
            self.forget();
            return failed;
        }
        if !opening.launched
            && opening.busy.is_none_or(|busy| busy.retry <= now)
            && let Some(mut request) =
                terminals.agent_launch_request(&opening.panel, opening.provider)
        {
            request.setup = opening.setup;
            request.prompt = opening.prompt.clone();
            opening.launched = client.request_agent_launch(request);
        }
        notice
    }

    /// The changed lines behind each agent's changes button, watched while
    /// a workspace is open.
    /// Read each silent Codex agent's hook trust, one at a time, again
    /// every 15 seconds while it stays silent.
    fn reconcile_hook_trust(
        &mut self,
        client: &mut LocalReconnectSession,
        silent: &[TerminalResource],
        now: tokio::time::Instant,
    ) {
        if let Some((target, result)) = client.take_agent_hook_trust() {
            if self
                .hook_trust_pending
                .as_ref()
                .is_some_and(|(pending, _)| *pending == target)
            {
                self.hook_trust_pending = None;
            }
            let retry = match result {
                Err(RpcErrorCode::ResourceExhausted | RpcErrorCode::Conflict) => {
                    Some(PROVIDER_RETRY)
                }
                Ok(trust) => {
                    let listed = self.screen.hooks_need_approval.contains(&target);
                    if trust == AgentHookTrust::ApprovalRequired && !listed {
                        self.screen.hooks_need_approval.push(target.clone());
                    } else if trust != AgentHookTrust::ApprovalRequired && listed {
                        self.screen.hooks_need_approval.retain(|t| *t != target);
                    }
                    None
                }
                // The runtime cannot say: show no claim either way.
                Err(_) => {
                    self.screen.hooks_need_approval.retain(|t| *t != target);
                    None
                }
            };
            if let Some(due) = self
                .hook_trust_due
                .iter_mut()
                .find(|(tracked, _)| *tracked == target)
            {
                due.1 = now + retry.unwrap_or(HOOK_TRUST_REFRESH);
            }
        }
        if self
            .hook_trust_pending
            .as_ref()
            .is_some_and(|(_, until)| *until <= now)
        {
            self.hook_trust_pending = None;
        }
        self.hook_trust_due
            .retain(|(target, _)| silent.contains(target));
        self.screen
            .hooks_need_approval
            .retain(|target| silent.contains(target));
        for target in silent {
            if !self
                .hook_trust_due
                .iter()
                .any(|(tracked, _)| tracked == target)
            {
                self.hook_trust_due.push((target.clone(), now));
            }
        }
        if self.hook_trust_pending.is_some() {
            return;
        }
        let Some(due) = self.hook_trust_due.iter_mut().find(|(_, due)| *due <= now) else {
            return;
        };
        if client.request_agent_hook_trust(due.0.clone()) {
            self.hook_trust_pending = Some((due.0.clone(), now + HOOK_TRUST_ABANDON));
            due.1 = now + HOOK_TRUST_REFRESH;
        } else {
            due.1 = now + PROVIDER_RETRY;
        }
    }

    fn forget_hook_trust(&mut self) {
        self.hook_trust_due.clear();
        self.hook_trust_pending = None;
        self.screen.hooks_need_approval.clear();
    }

    fn reconcile_changed_lines(
        &mut self,
        client: &mut LocalReconnectSession,
        open: bool,
        now: tokio::time::Instant,
    ) {
        let review = client.agent_review();
        review.watch_changed_lines(open);
        if let Some(lines) = review.changed_lines()
            && lines != self.screen.changed_lines.as_slice()
        {
            self.screen.changed_lines = lines.to_vec();
        }
        if !review.changed_lines_failed() {
            self.retry_lines = None;
        } else if self.retry_lines.is_none() {
            self.retry_lines = Some(now + LINES_RETRY);
        } else if self.retry_lines.is_some_and(|at| at <= now) {
            self.retry_lines = None;
            review.retry_changed_lines();
        }
    }

    /// A setup terminal is done once its command no longer runs (or its
    /// panel closed): probe the CLIs again, an install may add one.
    fn reconcile_setup(&mut self, client: &mut LocalReconnectSession, terminals: &TerminalViews) {
        // A failed setup's terminal stays its Open target until it closes.
        if let Some(failed) = &self.screen.setup_failed
            && client
                .session()
                .core()
                .projection()
                .is_some_and(|projection| {
                    !projection
                        .confirmed()
                        .document
                        .panels
                        .contains_key(&failed.panel)
                })
        {
            self.screen.setup_failed = None;
        }
        let Some(setup) = self.screen.setup.as_mut() else {
            return;
        };
        if self
            .opening
            .as_ref()
            .is_some_and(|opening| opening.panel == setup.panel)
        {
            return;
        }
        let pane = terminals.panes().get(&setup.panel);
        let exit = pane.and_then(|pane| pane.resource()).and_then(|resource| {
            let catalog = client.session().terminals().catalog()?;
            (catalog.epoch == resource.session.epoch).then_some(())?;
            catalog
                .terminals
                .iter()
                .find(|entry| entry.cursor.terminal == resource.terminal)?
                .exit
        });
        match setup_step(pane.map(|pane| &pane.session), exit) {
            SetupStep::NotStarted => return,
            SetupStep::Running => {
                setup.running = true;
                // Cancel came while the client could not send a stop.
                if setup.cancelled
                    && !setup.stop_sent
                    && let Some(pane) = pane
                {
                    let _ = setup.stop(client, &pane.session);
                }
                return;
            }
            SetupStep::Done { failed } => {
                let run = self.screen.setup.take().expect("setup run");
                if failed && !run.cancelled {
                    self.screen.setup_failed = Some(run);
                }
            }
        }
        self.refresh(client);
    }

    /// Cancel kills the setup terminal's command without asking (legacy
    /// setupCancel); one that has not launched yet is dropped.
    pub fn cancel_setup(
        &mut self,
        client: &mut LocalReconnectSession,
        terminals: &TerminalViews,
    ) -> Result<(), String> {
        let Some(setup) = self.screen.setup.as_mut() else {
            return Ok(());
        };
        setup.cancelled = true;
        let session = terminals
            .panes()
            .get(&setup.panel)
            .map(|pane| pane.session.clone())
            .filter(|session| {
                matches!(
                    session.state,
                    SessionState::Starting
                        | SessionState::Continuing
                        | SessionState::Running
                        | SessionState::Stopping
                )
            });
        let Some(session) = session else {
            if self
                .opening
                .as_ref()
                .is_some_and(|opening| opening.panel == setup.panel && !opening.launched)
            {
                self.forget();
            }
            return Ok(());
        };
        setup.stop(client, &session)
    }

    fn forget(&mut self) {
        self.opening = None;
        self.launched = None;
        self.screen.starting = None;
        self.screen.setup = None;
    }
}

/// Current Codex agents no hook has spoken for, in a workspace whose
/// Codex hooks are not off: the agents whose hook trust is worth reading.
fn silent_codex(
    activity: &AgentNotificationSnapshot,
    screen: &AgentSpawnScreen,
) -> Vec<TerminalResource> {
    if screen
        .hook_mode(AgentProvider::Codex)
        .is_none_or(|mode| mode == AgentHookMode::Off)
    {
        return Vec::new();
    }
    activity
        .activity
        .entries
        .iter()
        .filter(|entry| {
            entry.provider == AgentProvider::Codex
                && entry.status == cate_model::AgentStatus::Unknown
                && activity.sessions.sessions.iter().any(|session| {
                    session.id == entry.session && session.terminal == Some(entry.terminal)
                })
        })
        .map(|entry| TerminalResource {
            session: entry.session.clone(),
            terminal: entry.terminal,
        })
        .collect()
}

macro_rules! logo {
    ($file:literal) => {
        LazyLock::new(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!(concat!("../../../../assets/agents/", $file)).to_vec(),
            ))
        })
    };
}

static CLAUDE: LazyLock<Arc<Image>> = logo!("claude.svg");
static CODEX: LazyLock<Arc<Image>> = logo!("codex.svg");
static CURSOR: LazyLock<Arc<Image>> = logo!("cursor.svg");
static GROK: LazyLock<Arc<Image>> = logo!("grok.svg");
static KIRO: LazyLock<Arc<Image>> = logo!("kiro.svg");
static OPENCODE: LazyLock<Arc<Image>> = logo!("opencode.svg");
static PI: LazyLock<Arc<Image>> = logo!("pi.svg");

/// The bundled mark of an agent CLI. The match is total, so a new provider
/// does not compile until it has a logo.
pub(super) fn agent_logo(provider: AgentProvider) -> Arc<Image> {
    Arc::clone(match provider {
        AgentProvider::ClaudeCode => &CLAUDE,
        AgentProvider::Codex => &CODEX,
        AgentProvider::Cursor => &CURSOR,
        AgentProvider::Grok => &GROK,
        AgentProvider::Kiro => &KIRO,
        AgentProvider::OpenCode => &OPENCODE,
        AgentProvider::Pi => &PI,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_trust_is_read_only_for_current_silent_codex_agents_with_hooks_on() {
        use cate_model::{AgentStatus, EpochId};
        use cate_protocol::{
            agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot, HookPolicyCursor},
            terminal_rpc::{SessionCatalog, SessionId},
        };
        let epoch = EpochId::new("fixture-epoch").unwrap();
        let session = |panel: &str| SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new(panel).unwrap(),
            generation: 1,
        };
        let entry = |panel: &str, terminal, provider, status| ActivityEntry {
            session: session(panel),
            terminal,
            provider,
            status,
        };
        let snapshot = AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: 1,
                },
                entries: vec![
                    entry("silent", 1, AgentProvider::Codex, AgentStatus::Unknown),
                    entry("working", 2, AgentProvider::Codex, AgentStatus::Running),
                    entry("claude", 3, AgentProvider::ClaudeCode, AgentStatus::Unknown),
                    // A previous incarnation of a reopened terminal.
                    entry("replaced", 4, AgentProvider::Codex, AgentStatus::Unknown),
                ],
                turn_completions: Vec::new(),
                permissions: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions: [
                    ("silent", 1),
                    ("working", 2),
                    ("claude", 3),
                    ("replaced", 5),
                ]
                .into_iter()
                .map(|(panel, terminal)| SessionInfo {
                    id: session(panel),
                    state: SessionState::Running,
                    terminal: Some(terminal),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation: 0,
                    can_continue: false,
                    can_resume_agent: false,
                })
                .collect(),
            },
        };
        let mut screen = AgentSpawnScreen::default();
        // Without the policy, or with Codex hooks off, there is nothing to ask.
        assert!(silent_codex(&snapshot, &screen).is_empty());
        screen.hooks = Some(HookPolicySnapshot {
            cursor: HookPolicyCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            overrides: [(AgentProvider::Codex, AgentHookMode::Off)].into(),
        });
        assert!(silent_codex(&snapshot, &screen).is_empty());
        screen.hooks.as_mut().unwrap().overrides.clear();
        assert_eq!(
            silent_codex(&snapshot, &screen),
            [TerminalResource {
                session: session("silent"),
                terminal: 1,
            }]
        );
    }

    #[test]
    fn every_provider_has_a_bundled_svg_logo() {
        for provider in AgentProvider::ALL {
            let logo = agent_logo(provider);
            assert_eq!(logo.format, ImageFormat::Svg);
            assert!(
                logo.bytes.windows(4).any(|window| window == b"<svg"),
                "{provider:?}"
            );
        }
    }

    #[test]
    fn a_setup_terminal_is_done_when_stopped_exited_or_closed_and_fails_on_a_bad_exit() {
        let session = |state, launch_operation| SessionInfo {
            id: cate_protocol::terminal_rpc::SessionId {
                epoch: EpochId::new("fixture-epoch").unwrap(),
                panel: PanelId::new("setup").unwrap(),
                generation: 1,
            },
            state,
            terminal: None,
            launch_operation,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        };
        let exit = |code| {
            Some(ScreenExit {
                code: Some(code),
                signal: None,
            })
        };
        assert_eq!(
            setup_step(Some(&session(SessionState::Idle, 0)), None),
            SetupStep::NotStarted
        );
        assert_eq!(
            setup_step(Some(&session(SessionState::Running, 1)), None),
            SetupStep::Running
        );
        // Stopped before the row ever saw it running: done, not stuck.
        assert_eq!(
            setup_step(Some(&session(SessionState::Stopped, 1)), None),
            SetupStep::Done { failed: false }
        );
        assert_eq!(
            setup_step(Some(&session(SessionState::Exited, 1)), exit(0)),
            SetupStep::Done { failed: false }
        );
        assert_eq!(
            setup_step(Some(&session(SessionState::Exited, 1)), exit(1)),
            SetupStep::Done { failed: true }
        );
        // The exit record is still on its way.
        assert_eq!(
            setup_step(Some(&session(SessionState::Exited, 1)), None),
            SetupStep::Running
        );
        assert_eq!(
            setup_step(Some(&session(SessionState::Idle, 1)), None),
            SetupStep::Done { failed: true }
        );
        assert_eq!(setup_step(None, None), SetupStep::Done { failed: false });
    }

    #[test]
    fn a_launch_the_busy_runtime_refused_is_tried_again_for_a_while() {
        let now = tokio::time::Instant::now();
        let mut opening = Opening {
            edit: None,
            epoch: EpochId::new("fixture-epoch").unwrap(),
            panel: PanelId::new("fixture-terminal").unwrap(),
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            launched: true,
            busy: None,
        };
        assert!(opening.launch_again(now));
        assert!(!opening.launched);
        assert_eq!(opening.busy.unwrap().retry, now + LAUNCH_RETRY);
        // The limit counts from the first refusal.
        assert!(opening.launch_again(now + LAUNCH_ABANDON - LAUNCH_RETRY));
        assert!(!opening.launch_again(now + LAUNCH_ABANDON));
    }

    #[test]
    fn forgetting_an_opening_clears_the_starting_agent() {
        let mut spawn = AgentSpawn {
            opening: Some(Opening {
                edit: None,
                epoch: EpochId::new("fixture-epoch").unwrap(),
                panel: PanelId::new("fixture-terminal").unwrap(),
                provider: AgentProvider::Codex,
                setup: None,
                prompt: None,
                launched: false,
                busy: None,
            }),
            ..AgentSpawn::default()
        };
        spawn.screen.starting = Some(AgentProvider::Codex);
        assert_eq!(spawn.screen().starting, Some(AgentProvider::Codex));
        spawn.forget();
        assert_eq!(spawn.screen(), &AgentSpawnScreen::default());
    }
}

#[cfg(test)]
#[path = "phase2_agent_setup_settings.rs"]
mod phase2_agent_setup_settings;
