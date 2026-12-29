//! The computer's agent CLIs, one owner per daemon (Electron `machineAgents`):
//! the login environment every workspace of the computer uses, and which CLIs
//! are installed and signed in. A login environment holds secrets: it stays
//! in memory and reaches no log, error or reply.
use crate::{
    AgentLaunchProfile, TerminalShellProfile,
    agent_usage::ModelRates,
    repository::github::{GitHubCli, PullRequestList},
    terminal_sessions::{
        agent_discovery, agent_limits, agent_setup,
        login::{invocation, parse},
    },
    terminal_shell::ResolvedTerminalShell,
    workspace::{MAX_CAPTURE_BYTES, MAX_CAPTURE_TIME},
};
use cate_model::{AgentProvider, EpochId};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    runtime_rpc::{
        self as runtime, AgentSetupRun, AgentSetupStatus, CancelAgentSetupRequest, ComputerAgents,
        ComputerCursor, ComputerLimits,
    },
    terminal_rpc::{
        AgentInstallation, AgentLimits, AgentSetup, AgentSetupAction, AgentSignIn, LIMIT_PROVIDERS,
        SessionId,
    },
};
use cate_transport::RpcRequest;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{io::AsyncReadExt, sync::watch, time::Instant};

/// A setup's command failed, or its terminal was closed.
pub(crate) const SETUP_EXITED: &str =
    "The setup command exited without completing. Open its terminal for details.";
pub(crate) const SETUP_NOT_STARTED: &str = "The setup terminal could not be started.";
const SETUP_CLOSED: &str =
    "The workspace closed before this finished. Refresh account status before trying again.";

/// How long an answer counts, and how often a watched one is asked again.
const FRESH: Duration = Duration::from_secs(15);
/// Answer an unchanged state before the caller's deadline ends.
const POLL: Duration = Duration::from_secs(25);
/// How long read limits count.
const LIMITS_FRESH: Duration = Duration::from_secs(60);

/// What the host gives the computer's owner.
#[derive(Clone, Default)]
pub struct ComputerConfig {
    /// The person's shell; without one nothing is found.
    pub shell: Option<TerminalShellProfile>,
    /// What dumps the environment of a login shell.
    pub login: Option<PathBuf>,
    /// The CLIs, instead of those found on the PATH.
    pub profiles: Option<BTreeMap<AgentProvider, AgentLaunchProfile>>,
    /// Price usage with public model rates, downloaded once a day.
    pub model_rates: bool,
}

/// What the login shell adds to the shell's own environment.
type Captured = Option<Arc<BTreeMap<String, String>>>;

#[derive(Default)]
struct Inspection {
    agents: Option<Vec<AgentSetup>>,
    at: Option<Instant>,
    invalidation: u64,
    running: bool,
}

/// The latest install or sign-in of one CLI. Kept in memory only: nothing
/// outlives the daemon that ran it, and the CLIs are inspected anew then.
struct Setup {
    run: AgentSetupRun,
    /// The launch that started it, so that asking again for it is no second
    /// one.
    session: SessionId,
    operation: u64,
    /// Out while it runs; says true when it was cancelled.
    cancel: Option<watch::Sender<bool>>,
}

/// Another install or sign-in of the CLI runs.
pub(crate) struct SetupRunning;

/// `revision` counts changes of the answer, `finished` the inspections.
#[derive(Debug, Clone, Copy, Default)]
struct Mark {
    revision: u64,
    finished: u64,
}

struct Inner {
    epoch: EpochId,
    shell: Option<ResolvedTerminalShell>,
    catalog: Mutex<Option<BTreeMap<AgentProvider, AgentLaunchProfile>>>,
    login: Option<PathBuf>,
    /// The one capture, started by the first who needs it.
    captured: Mutex<Option<watch::Receiver<Option<Captured>>>>,
    inspection: Mutex<Inspection>,
    setups: Mutex<BTreeMap<AgentProvider, Setup>>,
    next_setup: AtomicU64,
    mark: watch::Sender<Mark>,
    /// The last read of the limits and when it started.
    limits: tokio::sync::Mutex<Option<(Instant, Vec<AgentLimits>)>>,
    pull_requests: PullRequestList,
    /// `gh`, once it was found.
    github: tokio::sync::Mutex<Option<GitHubCli>>,
    /// The computer's one table of model rates.
    rates: OnceLock<Arc<ModelRates>>,
}

/// The computer's agent CLIs and their login environment.
#[derive(Clone)]
pub(crate) struct ComputerAgentsOwner(Arc<Inner>);

/// The methods the computer answers, on its own channel and every workspace's.
pub(crate) fn serves(method: &str) -> bool {
    matches!(
        method,
        runtime::COMPUTER_AGENTS
            | runtime::POLL_COMPUTER_AGENTS
            | runtime::COMPUTER_LIMITS
            | runtime::CANCEL_AGENT_SETUP
    )
}

fn reply<M: RpcMethod>(output: &M::Output) -> Reply {
    M::reply(output).unwrap_or_else(|_| {
        Reply::Error(RpcError {
            code: RpcErrorCode::Internal,
            message: "the computer's answer did not serialize".into(),
        })
    })
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ComputerAgentsOwner {
    pub(crate) fn new(epoch: EpochId, config: ComputerConfig) -> Self {
        let shell = config.shell.and_then(|shell| shell.resolve().ok());
        Self::of(epoch, shell, config.login, config.profiles)
    }

    pub(crate) fn of(
        epoch: EpochId,
        shell: Option<ResolvedTerminalShell>,
        login: Option<PathBuf>,
        catalog: Option<BTreeMap<AgentProvider, AgentLaunchProfile>>,
    ) -> Self {
        Self(Arc::new(Inner {
            epoch,
            shell,
            catalog: Mutex::new(catalog),
            login,
            captured: Mutex::new(None),
            inspection: Mutex::default(),
            setups: Mutex::default(),
            next_setup: AtomicU64::new(1),
            mark: watch::channel(Mark::default()).0,
            limits: Default::default(),
            pull_requests: PullRequestList::default(),
            github: Default::default(),
            rates: OnceLock::new(),
        }))
    }

    /// Prices usage with public model rates, kept in `directory`.
    pub(crate) fn with_model_rates(self, directory: &Path) -> Self {
        let _ = self.0.rates.set(ModelRates::new(directory));
        self
    }

    pub(crate) fn model_rates(&self) -> Option<Arc<ModelRates>> {
        self.0.rates.get().cloned()
    }

    pub(crate) fn pull_requests(&self) -> &PullRequestList {
        &self.0.pull_requests
    }

    /// The `gh` of the person's login shell and what it runs with. Looked for
    /// until one is found.
    pub(crate) async fn github_cli(&self) -> Option<GitHubCli> {
        let mut found = self.0.github.lock().await;
        if found.is_none() {
            let captured = self.captured().await;
            let mut shell = self.0.shell.clone()?;
            if let Some(captured) = captured {
                let _ = shell.merge_login(captured.as_ref().clone());
            }
            let environment = shell.environment();
            *found = agent_discovery::find(environment, "gh").map(|executable| GitHubCli {
                executable,
                environment: environment.clone(),
            });
        }
        found.clone()
    }

    /// What the accounts have left, at most a minute old. Callers share one
    /// read; `refresh` wants one that started after they asked.
    async fn limits(&self, refresh: bool) -> ComputerLimits {
        let asked = Instant::now();
        let mut read = self.0.limits.lock().await;
        let usable = read.as_ref().is_some_and(|(started, _)| {
            *started >= asked || (!refresh && started.elapsed() < LIMITS_FRESH)
        });
        if !usable {
            let started = Instant::now();
            let mut profiles = self.profiles().await;
            let mut probes = tokio::task::JoinSet::new();
            for (index, provider) in LIMIT_PROVIDERS.into_iter().enumerate() {
                let profile = profiles.remove(&provider);
                probes.spawn(async move { (index, agent_limits::probe(provider, profile).await) });
            }
            let mut limits = Vec::new();
            while let Some(probe) = probes.join_next().await {
                limits.extend(probe.ok());
            }
            limits.sort_by_key(|(index, _)| *index);
            let limits = limits.into_iter().filter_map(|(_, one)| one).collect();
            *read = Some((started, limits));
        }
        ComputerLimits {
            epoch: self.0.epoch.clone(),
            limits: read
                .as_ref()
                .map_or_else(Vec::new, |(_, limits)| limits.clone()),
        }
    }

    /// The login environment, captured once for the computer. None without
    /// one, also when the capture failed: the shell's own then stays.
    pub(crate) async fn captured(&self) -> Captured {
        let mut captured = {
            let mut slot = lock(&self.0.captured);
            slot.get_or_insert_with(|| {
                let (sender, receiver) = watch::channel(None);
                let owner = self.clone();
                tokio::spawn(async move {
                    sender.send_replace(Some(owner.capture().await));
                });
                receiver
            })
            .clone()
        };
        let value = captured.wait_for(Option::is_some).await.ok()?;
        value.clone().flatten()
    }

    async fn capture(&self) -> Captured {
        let shell = self.0.shell.as_ref()?;
        let (spec, marker) = invocation(shell, self.0.login.as_ref()?).ok()?;
        let home = shell.environment().get("HOME")?;
        let mut child = tokio::process::Command::new(&spec.program)
            .args(&spec.args)
            .env_clear()
            .envs(&spec.environment)
            .current_dir(home)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let group = child
            .id()
            .and_then(|id| rustix::process::Pid::from_raw(id as i32));
        let mut stdout = child.stdout.take()?.take(MAX_CAPTURE_BYTES as u64 + 1);
        let read = tokio::time::timeout(MAX_CAPTURE_TIME, async {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).await.ok()?;
            (bytes.len() <= MAX_CAPTURE_BYTES).then_some(())?;
            child.wait().await.ok()?.success().then_some(bytes)
        })
        .await
        .ok()
        .flatten();
        // Whatever the shell's startup left behind ends with it.
        if let Some(group) = group {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = child.wait().await;
        parse(&read?, &marker).ok().map(Arc::new)
    }

    /// The CLIs the computer's terminals would start, on the login PATH.
    pub(crate) async fn profiles(&self) -> BTreeMap<AgentProvider, AgentLaunchProfile> {
        let captured = self.captured().await;
        if let Some(catalog) = lock(&self.0.catalog).clone() {
            return catalog;
        }
        let Some(mut shell) = self.0.shell.clone() else {
            return BTreeMap::new();
        };
        if let Some(captured) = captured {
            // Too much for a process: the shell's own environment stays.
            let _ = shell.merge_login(captured.as_ref().clone());
        }
        agent_discovery::discover(shell.environment(), None)
    }

    pub(crate) fn set_profiles(&self, profiles: BTreeMap<AgentProvider, AgentLaunchProfile>) {
        *lock(&self.0.catalog) = Some(profiles);
        self.invalidate();
    }

    fn snapshot(&self) -> ComputerAgents {
        // Read before what it counts, so that no change is taken for seen.
        let revision = self.0.mark.borrow().revision;
        ComputerAgents {
            epoch: self.0.epoch.clone(),
            revision,
            agents: lock(&self.0.inspection).agents.clone(),
            setups: lock(&self.0.setups)
                .values()
                .map(|setup| setup.run.clone())
                .collect(),
        }
    }

    fn changed(&self) {
        self.0.mark.send_modify(|mark| mark.revision += 1);
    }

    /// Records an install or sign-in before its terminal starts. The receiver
    /// is None when this launch was recorded before.
    pub(crate) fn begin_setup(
        &self,
        provider: AgentProvider,
        action: AgentSetupAction,
        workspace: String,
        session: &SessionId,
        operation: u64,
    ) -> Result<Option<(u64, watch::Receiver<bool>)>, SetupRunning> {
        let mut setups = lock(&self.0.setups);
        if let Some(setup) = setups.get(&provider) {
            if setup.session == *session && setup.operation == operation {
                return Ok(None);
            }
            if setup.run.status == AgentSetupStatus::Running {
                return Err(SetupRunning);
            }
        }
        let id = self.0.next_setup.fetch_add(1, Ordering::Relaxed);
        let (cancel, cancelled) = watch::channel(false);
        setups.insert(
            provider,
            Setup {
                run: AgentSetupRun {
                    id,
                    provider,
                    action,
                    status: AgentSetupStatus::Running,
                    message: None,
                    workspace,
                    panel: Some(session.panel.clone()),
                },
                session: session.clone(),
                operation,
                cancel: Some(cancel),
            },
        );
        drop(setups);
        self.changed();
        Ok(Some((id, cancelled)))
    }

    /// Ends the running setups `ends` picks. One that ended stays as it is.
    fn end_setups(
        &self,
        ends: impl Fn(&AgentSetupRun) -> bool,
        status: AgentSetupStatus,
        message: Option<&str>,
    ) {
        let mut ended = false;
        for setup in lock(&self.0.setups).values_mut() {
            if setup.run.status != AgentSetupStatus::Running || !ends(&setup.run) {
                continue;
            }
            setup.run.status = status;
            setup.run.message = message.map(str::to_owned);
            if let Some(cancel) = setup.cancel.take()
                && status == AgentSetupStatus::Cancelled
            {
                cancel.send_replace(true);
            }
            ended = true;
        }
        if ended {
            // It may have changed the CLIs.
            self.invalidate();
            self.changed();
        }
    }

    pub(crate) fn finish_setup(&self, id: u64, status: AgentSetupStatus, message: Option<&str>) {
        self.end_setups(|run| run.id == id, status, message);
    }

    /// The terminals of the running setups of `workspace`.
    pub(crate) fn running_setups(&self, workspace: &str) -> Vec<(u64, SessionId)> {
        lock(&self.0.setups)
            .values()
            .filter(|setup| {
                setup.run.status == AgentSetupStatus::Running && setup.run.workspace == workspace
            })
            .map(|setup| (setup.run.id, setup.session.clone()))
            .collect()
    }

    /// The workspace closed: what still ran there failed.
    pub(crate) fn close_setups(&self, workspace: &str) {
        self.end_setups(
            |run| run.workspace == workspace,
            AgentSetupStatus::Failed,
            Some(SETUP_CLOSED),
        );
    }

    /// The terminal of `session` was closed.
    pub(crate) fn close_setup_terminal(&self, session: &SessionId) {
        let id = {
            let mut setups = lock(&self.0.setups);
            let Some(setup) = setups.values_mut().find(|setup| setup.session == *session) else {
                return;
            };
            setup.run.panel = None;
            setup.run.id
        };
        self.finish_setup(id, AgentSetupStatus::Failed, Some(SETUP_EXITED));
        self.changed();
    }

    /// An install or a sign-in changed the CLIs.
    pub(crate) fn invalidate(&self) {
        let mut inspection = lock(&self.0.inspection);
        inspection.invalidation += 1;
        inspection.at = None;
    }

    fn fresh(inspection: &Inspection) -> bool {
        inspection.at.is_some_and(|at| at.elapsed() < FRESH)
    }

    /// Start the one shared inspection, unless it runs.
    fn start(&self, inspection: &mut Inspection) {
        if !std::mem::replace(&mut inspection.running, true) {
            tokio::spawn(self.clone().inspect());
        }
    }

    /// The CLIs, at most 15 s old. Callers share one inspection.
    pub(crate) async fn agents(&self, refresh: bool) -> ComputerAgents {
        let mut marks = self.0.mark.subscribe();
        let seen = marks.borrow().finished;
        {
            let mut inspection = lock(&self.0.inspection);
            if !refresh && !inspection.running && Self::fresh(&inspection) {
                drop(inspection);
                return self.snapshot();
            }
            self.start(&mut inspection);
        }
        let _ = marks.wait_for(|mark| mark.finished != seen).await;
        self.snapshot()
    }

    /// The computer's answer to one of its methods.
    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        match runtime::Call::decode(request.method, request.params) {
            Ok(runtime::Call::ComputerAgentsState(query)) => {
                reply::<runtime::ComputerAgentsState>(&self.agents(query.refresh).await)
            }
            Ok(runtime::Call::PollComputerAgents(cursor)) => {
                reply::<runtime::PollComputerAgents>(&self.poll(&cursor).await)
            }
            Ok(runtime::Call::CancelAgentSetup(CancelAgentSetupRequest { epoch, id })) => {
                if epoch == self.0.epoch {
                    self.finish_setup(id, AgentSetupStatus::Cancelled, None);
                }
                reply::<runtime::CancelAgentSetup>(&self.snapshot())
            }
            Ok(runtime::Call::ComputerLimitsProbe(query)) => {
                reply::<runtime::ComputerLimitsProbe>(&self.limits(query.refresh).await)
            }
            Ok(_) => Reply::Error(RpcError {
                code: RpcErrorCode::MethodNotFound,
                message: "not a method of the computer".into(),
            }),
            Err(error) => Reply::Error(error),
        }
    }

    /// The next change after `cursor`. While someone waits here the CLIs are
    /// inspected again every 15 s.
    pub(crate) async fn poll(&self, cursor: &ComputerCursor) -> ComputerAgents {
        let mut marks = self.0.mark.subscribe();
        let deadline = Instant::now() + POLL;
        loop {
            if cursor.epoch != self.0.epoch || marks.borrow_and_update().revision != cursor.revision
            {
                break;
            }
            let due = {
                let mut inspection = lock(&self.0.inspection);
                if !Self::fresh(&inspection) {
                    self.start(&mut inspection);
                }
                inspection
                    .at
                    .filter(|_| !inspection.running)
                    .map_or(deadline, |at| deadline.min(at + FRESH))
            };
            tokio::select! {
                changed = marks.changed() => if changed.is_err() { break; },
                () = tokio::time::sleep_until(due) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
        }
        self.snapshot()
    }

    async fn inspect(self) {
        let (agents, codex, invalidation) = loop {
            let invalidation = lock(&self.0.inspection).invalidation;
            let mut profiles = self.profiles().await;
            let codex = profiles.get(&AgentProvider::Codex).cloned();
            let mut probes = tokio::task::JoinSet::new();
            for (index, provider) in AgentProvider::ALL.into_iter().enumerate() {
                let profile = profiles.remove(&provider);
                probes.spawn(async move { (index, agent_setup::inspect(provider, profile).await) });
            }
            let mut agents = Vec::new();
            while let Some(probe) = probes.join_next().await {
                agents.extend(probe.ok());
            }
            agents.sort_by_key(|(index, _)| *index);
            let agents: Vec<_> = agents.into_iter().map(|(_, agent)| agent).collect();
            if lock(&self.0.inspection).invalidation == invalidation {
                break (agents, codex, invalidation);
            }
        };
        let account = codex.filter(|_| signed_in_codex(&agents));
        {
            let mut inspection = lock(&self.0.inspection);
            // What the account added stays while the status says the same.
            let agents = keep_account(inspection.agents.as_deref(), agents);
            let changed = inspection.agents.as_ref() != Some(&agents);
            inspection.agents = Some(agents);
            inspection.at = Some(Instant::now());
            inspection.running = false;
            self.0.mark.send_modify(|mark| {
                mark.finished += 1;
                mark.revision += u64::from(changed);
            });
        }
        if let Some(profile) = account {
            self.enrich(profile, invalidation).await;
        }
    }

    /// Codex's account, after its login status is published.
    async fn enrich(&self, profile: AgentLaunchProfile, invalidation: u64) {
        use agent_limits::Step;
        use serde_json::{Value, json};
        let account = agent_limits::converse(
            &profile,
            &["app-server"],
            &[],
            vec![json!({"id": 1, "method": "initialize",
                "params": {"clientInfo": {"name": "cate_setup", "version": "1.0.0"}}})],
            |line| match line.get("id").and_then(Value::as_u64) {
                Some(1) => Step::Send(vec![
                    json!({"method": "initialized"}),
                    json!({"id": 2, "method": "account/read", "params": {}}),
                ]),
                Some(2) => Step::Done(line["result"]["account"].clone()),
                _ => Step::Send(Vec::new()),
            },
        )
        .await;
        let Some(account) = account else {
            return;
        };
        let mut inspection = lock(&self.0.inspection);
        if inspection.invalidation != invalidation {
            return;
        }
        let Some(codex) = inspection.agents.as_mut().and_then(|agents| {
            agents
                .iter_mut()
                .find(|agent| agent.provider == AgentProvider::Codex)
        }) else {
            return;
        };
        let enriched = agent_setup::enriched(codex.sign_in.clone(), &account);
        if enriched != codex.sign_in {
            codex.sign_in = enriched;
            self.0.mark.send_modify(|mark| mark.revision += 1);
        }
    }
}

fn signed_in_codex(agents: &[AgentSetup]) -> bool {
    agents.iter().any(|agent| {
        agent.provider == AgentProvider::Codex
            && matches!(agent.installation, AgentInstallation::Installed { .. })
            && matches!(agent.sign_in, AgentSignIn::SignedIn { .. })
    })
}

/// A new status without plan or method does not take away what is known of the
/// same signed-in installation.
fn keep_account(previous: Option<&[AgentSetup]>, mut agents: Vec<AgentSetup>) -> Vec<AgentSetup> {
    for agent in &mut agents {
        let Some(old) = previous
            .and_then(|old| old.iter().find(|old| old.provider == agent.provider))
            .filter(|old| old.installation == agent.installation)
        else {
            continue;
        };
        if agent.sign_in
            == (AgentSignIn::SignedIn {
                plan: None,
                method: None,
                account: None,
            })
            && matches!(old.sign_in, AgentSignIn::SignedIn { .. })
        {
            agent.sign_in = old.sign_in.clone();
        }
    }
    agents
}
