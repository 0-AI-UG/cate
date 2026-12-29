use super::{HookPeer, Inner, State, TrustError, TrustHandle};
use crate::runtime_rpc::{Freeze, Quiet};
use crate::terminal_screen::vt::{VtChunk, VtTap};
use crate::terminal_screen::{
    MAX_MANAGED_TERMINALS, TerminalOptions, TerminalScreen, TerminalScreenError, TerminalSnapshot,
};
use crate::terminal_sessions::RESUME_PROVIDERS;
use cate_foundation::{NativePty, NativePtySize};
use cate_model::{AgentProvider, PanelId};
use cate_protocol::{runtime_rpc::WorkKind, trust_rpc::TrustHealth};
use std::time::Instant;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
    path::{Component, Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::watch;
mod answers;
mod boot;
mod caller;
mod capture;
pub(crate) mod cli_launcher;
mod closed_agents;
mod connected_editors;
mod context;
mod conversation;
mod directories;
pub(crate) use closed_agents::{KEPT as KEPT_AGENT, ReturnedAgent};
pub(crate) use conversation::ConversationFeeds;
mod interrupt;
mod killed;
mod links;
pub(crate) use links::working_directory as process_directory;
mod moves;
mod nested;
pub(crate) use moves::MovingAgent;
mod outside_agents;
mod programs;
mod prompts;
mod resume;
mod shell_directories;
mod terminal_read;
pub(crate) use caller::CallerScope;
use caller::Credential;
pub(crate) use capture::{
    CaptureFailure, CaptureOptions, CaptureOutput, MAX_CAPTURE_BYTES, MAX_CAPTURE_TIME,
};
/// Running terminals and as many ended ones.
pub const MAX_TRUSTED_PROCESSES: usize = 2 * MAX_MANAGED_TERMINALS;
pub const MAX_PTY_IO_BYTES: usize = cate_protocol::terminal_rpc::MAX_INPUT_BYTES;
pub(crate) struct VtRead {
    pub tap: Arc<VtTap>,
    pub chunk: Option<VtChunk>,
    pub epoch: cate_model::EpochId,
    pub revision: u64,
    pub exit: Option<ExitStatus>,
    /// Nobody has the chunk yet.
    lost: bool,
}

impl VtRead {
    /// The chunk will reach the viewer.
    pub(crate) fn kept(&mut self) {
        self.lost = false;
    }
}

/// A chunk taken for a request that went away leaves a gap: the viewer starts
/// over.
impl Drop for VtRead {
    fn drop(&mut self) {
        if self.lost {
            self.tap.restart();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TrustedProcessId(u64);
impl TrustedProcessId {
    pub(crate) fn number(self) -> u64 {
        self.0
    }
    pub(crate) fn from_number(id: u64) -> Self {
        Self(id)
    }
}
/// Explicit native command data, without PATH search, inherited account
/// environment or project-selected program discovery. Raw starts use null stdio;
/// private owned captures explicitly request bounded stdout.
#[derive(Clone)]
pub struct TrustedProcessSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub environment: BTreeMap<OsString, OsString>,
}
impl TrustedProcessSpec {
    pub(crate) fn valid(&self) -> bool {
        self.program.is_absolute()
            && !self.program.components().any(|p| p == Component::ParentDir)
            && self.program.as_os_str().as_bytes().len() <= 4096
            && self.args.len() <= 256
            && self.environment.len() <= 128
            && self.args.iter().all(|arg| !arg.as_bytes().contains(&0))
            && self.environment.iter().all(|(name, value)| {
                !name.is_empty()
                    && !name.as_bytes().iter().any(|b| [0, b'='].contains(b))
                    && !value.as_bytes().contains(&0)
            })
            && self
                .args
                .iter()
                .map(|arg| arg.as_bytes().len())
                .chain(
                    self.environment
                        .iter()
                        .map(|(name, value)| name.as_bytes().len() + value.as_bytes().len()),
                )
                .try_fold(0usize, |sum, len| sum.checked_add(len))
                .is_some_and(|sum| sum <= cate_protocol::terminal_rpc::MAX_LAUNCH_BYTES)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedProcessStatus {
    pub pid: u32,
    pub exit: Option<ExitStatus>,
}
#[derive(Debug)]
pub enum TrustedProcessError {
    InvalidCommand,
    Untrusted,
    RootChanged,
    StaleScreen,
    Capacity,
    Closing,
    Unknown,
    /// Without its hooks no prompt could be confirmed, so none is typed.
    AgentHooksOff,
    Trust(TrustError),
    Io(io::Error),
    Screen(TerminalScreenError),
    Projection(cate_protocol::terminal_screen::ScreenError),
}
impl std::fmt::Display for TrustedProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidCommand => "invalid trusted command",
            Self::Untrusted => "workspace trust required",
            Self::RootChanged => "workspace root changed",
            Self::StaleScreen => "terminal observation changed",
            Self::Capacity => "trusted process capacity reached",
            Self::Closing => "process admission closing",
            Self::Unknown => "trusted process unavailable",
            Self::AgentHooksOff => "the agent's Cate integration is off",
            Self::Trust(_) => "trust authority unavailable",
            Self::Io(_) => "trusted process I/O failed",
            Self::Screen(_) => "terminal screen unavailable",
            Self::Projection(_) => "terminal screen projection unavailable",
        })
    }
}
impl std::error::Error for TrustedProcessError {}
impl From<TrustError> for TrustedProcessError {
    fn from(error: TrustError) -> Self {
        Self::Trust(error)
    }
}
/// Dropping the resource requests stop; the runtime retains/reaps the actual
/// child before releasing activity. No native task is detached by this handle.
pub struct TrustedProcess {
    id: TrustedProcessId,
    pid: u32,
    stop: Arc<AtomicBool>,
    leased: Arc<AtomicBool>,
    activity: watch::Sender<usize>,
    cleanup_requested: Arc<AtomicBool>,
    screen_open: Option<ScreenLifetime>,
    agent: Arc<AtomicBool>,
}
impl TrustedProcess {
    /// Runs an agent CLI, started by Cate or typed into its shell.
    pub(crate) fn runs_agent(&self) -> bool {
        self.agent.load(Ordering::Acquire)
    }

    pub(crate) fn reopen_screen(&self, open: watch::Receiver<bool>) {
        if let Some(current) = &self.screen_open {
            *current.lock().unwrap_or_else(|p| p.into_inner()) = open;
        }
    }

    pub fn id(&self) -> TrustedProcessId {
        self.id
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.cleanup_requested.store(true, Ordering::Release);
        self.activity.send_modify(|_| {});
    }
}
impl Drop for TrustedProcess {
    fn drop(&mut self) {
        self.leased.store(false, Ordering::Release);
        self.request_stop();
    }
}
pub(crate) struct TerminalLaunchScope {
    pub open: Arc<AtomicBool>,
    pub caller: Option<CallerScope>,
    pub authorized_by: Option<cate_protocol::CallerToken>,
    pub worktree: Option<crate::WorktreeBindingReservation>,
}
struct NativeStart {
    continuation: Option<NativeContinuation>,
    size: Option<NativePtySize>,
    options: Option<TerminalOptions>,
    scope: Option<TerminalLaunchScope>,
    capture: Option<CaptureOptions>,
    kind: ProcessKind,
    prompt: Option<String>,
    hook_bridge: Option<PathBuf>,
}
struct TerminalCheckout {
    id: cate_model::WorktreeId,
    cwd: PathBuf,
    directory: fs::File,
    observation: String,
}

impl TerminalCheckout {
    fn open(
        inner: &Inner,
        binding: &crate::WorktreeBindingReservation,
        panel: &cate_model::PanelId,
    ) -> Result<Self, TrustedProcessError> {
        let document = binding.document();
        let id = document
            .panels
            .get(panel)
            .filter(|panel| panel.kind == cate_model::PanelKind::Terminal)
            .and_then(|panel| panel.worktree.as_ref())
            .ok_or(TrustedProcessError::Closing)?;
        let tree = document
            .worktrees
            .get(id)
            .filter(|tree| tree.status == cate_model::WorktreeStatus::Ready)
            .ok_or(TrustedProcessError::Closing)?;
        let paths = inner._endpoint.paths();
        let cwd = PathBuf::from(&tree.path);
        let (directory, observation) = crate::repository::worktrees::open_terminal_checkout(
            paths.workspace(),
            paths.directory(),
            &cwd,
        )
        .ok_or(TrustedProcessError::Closing)?;
        Ok(Self {
            id: id.clone(),
            cwd,
            directory,
            observation,
        })
    }

    fn resume_scope(&self) -> io::Result<resume::Checkout> {
        Ok(resume::Checkout {
            id: self.id.clone(),
            observation: self.observation.clone(),
            created: self.directory.metadata()?.created()?,
        })
    }
}

fn resume_binding(
    inner: &Inner,
    state: &State,
    caller: &CallerScope,
    checkout: Option<&TerminalCheckout>,
) -> Option<resume::Binding> {
    resume::Binding::current(
        inner,
        state,
        caller.durable_incarnation?,
        checkout
            .map(TerminalCheckout::resume_scope)
            .transpose()
            .ok()?,
    )
}

/// Whether the workspace lets `provider` continue a session: without its hooks
/// a resumed agent could not prove it.
fn resumes(inner: &Inner, provider: AgentProvider) -> bool {
    RESUME_PROVIDERS.contains(&provider) && inner.settings.hooks_on(provider)
}

fn profile_spec(profile: crate::AgentLaunchProfile) -> TrustedProcessSpec {
    TrustedProcessSpec {
        program: profile.executable,
        args: Vec::new(),
        environment: profile
            .environment
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect(),
    }
}
enum NativeContinuation {
    Shell(cate_protocol::terminal_screen::Cursor),
    ResumeAgent(cate_protocol::terminal_screen::Cursor),
}
#[derive(Clone, Copy)]
enum ProcessKind {
    Other,
    Command,
    Shell,
    Agent(cate_model::AgentProvider),
}
pub(crate) enum TerminalProcessLaunch {
    Other,
    Command,
    Shell,
    Agent {
        provider: cate_model::AgentProvider,
        /// Queued for the agent, which gets it once it is at its prompt.
        prompt: Option<String>,
        hook_bridge: Option<PathBuf>,
    },
}
type ScreenLifetime = Arc<Mutex<watch::Receiver<bool>>>;

/// What a CLI typed into a shell takes over from it.
struct ShellStart {
    launch: TrustedProcessSpec,
    binding: Option<resume::Binding>,
}

/// Put `cate` on the PATH of a terminal. Without it the terminal still opens.
fn launch_with_cli(
    inner: &Inner,
    panel: &PanelId,
    kind: &ProcessKind,
    token: &cate_protocol::CallerToken,
    spec: &mut crate::TrustedProcessSpec,
) -> Option<cli_launcher::Launcher> {
    let cli = inner.cli.get().filter(|cli| cli.is_file())?;
    let launched = cli_launcher::Launcher::write(
        inner._endpoint.paths().directory(),
        panel.as_str(),
        cli,
        inner._endpoint.caller_socket().as_os_str(),
        token.as_str(),
    )
    .and_then(|launcher| {
        let mut with = spec.clone();
        launcher.put_on_path(
            matches!(kind, ProcessKind::Shell).then_some(with.program.as_path()),
            &mut with.args,
            &mut with.environment,
        )?;
        if with.valid() {
            *spec = with;
        }
        Ok(launcher)
    });
    launched
        .inspect_err(|error| eprintln!("A terminal started without the CLI on its PATH: {error}"))
        .ok()
}

struct Entry {
    /// An agent reports for this terminal, started by Cate or typed into it.
    reported: Arc<AtomicBool>,
    shell: Option<Box<ShellStart>>,
    prompt: programs::Prompt,
    credential: Option<Credential>,
    child: Option<Child>,
    kind: ProcessKind,
    agent: Option<AgentEntry>,
    pty: Option<NativePty>,
    checkout: Option<fs::File>,
    /// The checkout it started in, where Cate installs hooks.
    launch_root: PathBuf,
    /// A document shell panel's launch root and its saved directory.
    directory: Option<directories::LaunchDirectory>,
    capture: Option<capture::Capture>,
    screen: Option<TerminalScreen>,
    screen_open: Option<ScreenLifetime>,
    finished: bool,
    status: TrustedProcessStatus,
    stop: Arc<AtomicBool>,
    leased: Arc<AtomicBool>,
    /// Its closed panel's agent was kept, or had none to keep.
    kept: bool,
}

struct AgentEntry {
    session: cate_protocol::terminal_rpc::SessionId,
    activity: cate_model::AgentActivity,
    prompts: prompts::Queue,
    context: context::Memory,
    boot: boot::Boot,
    /// Could take a prompt when its clients were last told.
    receivable: (bool, Option<cate_protocol::agent_rpc::AgentHooksIssue>),
    confirm_interrupt: Option<interrupt::Confirmation>,
    /// Since when it works, for an interrupt to wait until the CLI runs the
    /// turn.
    running_since: Option<Instant>,
    transcript: Option<conversation::Transcript>,
    resume_binding: Option<resume::Binding>,
    /// The session the resume store names for this panel, and whether a hook
    /// came since it was written.
    stamped: Option<conversation::AgentResumeEvidence>,
    stamp_due: bool,
    /// Tool calls its hooks reported, for the chat; runtime memory only.
    steps: cate_model::AgentStepLog,
    steps_since: String,
    progress: conversation::PiProgress,
    /// The agents it started that work on beside its prompt.
    workers: conversation::Workers,
    killed: killed::Killed,
    /// An answer is being typed into it for the person, and one of its keys
    /// right now.
    answering: bool,
    writing_answer: bool,
    /// A Codex agent with Cate's hooks in its checkout: how to ask Codex
    /// about its configuration.
    codex_hooks: Option<Arc<crate::terminal_sessions::CodexHookProbe>>,
    /// The checkouts its conversation moved between, until a prompt told it.
    moved: Option<(PathBuf, PathBuf)>,
    /// A CLI a person typed into the shell: the process group it runs in,
    /// with which it ends.
    typed: Option<u32>,
    /// The session whose folder its transcript reads.
    folder_of: Option<String>,
    /// The files its chat shows.
    files: conversation::SharedFiles,
    /// Which hooks come from an agent run inside it.
    nested: nested::Nested,
}

/// Running Pi `subagent` calls whose progress is kept.
const MAX_PI_PROGRESS: usize = 16;

/// The runtime's clock as conversation timestamps are written.
fn step_time() -> String {
    format!("{:.3}", jiff::Timestamp::now())
}

impl AgentEntry {
    fn reporter<'a>(
        &'a self,
        provider: AgentProvider,
        root: &'a Path,
    ) -> super::agent_edits::Reporter<'a> {
        super::agent_edits::Reporter {
            source: &self.session,
            root,
            provider,
            activity: &self.activity,
        }
    }

    fn can_receive_prompt(&self) -> bool {
        self.boot.can_receive_prompt(&self.activity, Instant::now())
    }

    fn hooks_issue(&self) -> Option<cate_protocol::agent_rpc::AgentHooksIssue> {
        self.boot.issue(&self.activity)
    }

    /// Refuses a prompt that nothing could ever take. Hooks that are not
    /// confirmed may still turn out to work, so that prompt waits.
    fn takes_prompts(&self) -> Result<(), cate_protocol::RpcError> {
        use cate_protocol::agent_rpc::AgentHooksIssue;
        match self.hooks_issue() {
            None | Some(AgentHooksIssue::Unconfirmed) => Ok(()),
            Some(issue) => Err(cate_protocol::RpcError {
                code: cate_protocol::RpcErrorCode::Conflict,
                message: format!("{}: {}", issue.code(), issue.hint()),
            }),
        }
    }

    fn status(&self) -> cate_model::AgentStatus {
        self.boot
            .shown_status(&self.activity, self.prompts.pending())
    }

    fn note_running(&mut self) {
        if self.activity.status() == cate_model::AgentStatus::Running {
            self.running_since.get_or_insert_with(Instant::now);
        } else {
            self.running_since = None;
        }
    }

    /// An interrupt for a prompt sent now is still to come.
    fn wants_interrupt(&self) -> bool {
        !self.can_receive_prompt()
            && self.activity.interruptible().is_some()
            && self.prompts.wants_interrupt()
    }

    /// A typed CLI may run below the terminal's checkout: its session is
    /// where the CLI first says it is.
    fn note_folder(&mut self, session: Option<&str>, payload: &serde_json::Value, checkout: &Path) {
        let (Some(_), Some(session), Some(transcript)) =
            (self.typed, session, self.transcript.as_mut())
        else {
            return;
        };
        if self.folder_of.as_deref() == Some(session) {
            return;
        }
        // OpenCode names its folder `directory`.
        let reported = payload["cwd"]
            .as_str()
            .or_else(|| payload["directory"].as_str());
        let folder =
            reported.and_then(|folder| conversation::folder_in(checkout, Path::new(folder)));
        if folder.is_some() {
            self.folder_of = Some(session.to_owned());
        }
        transcript.start_in(folder.unwrap_or_else(|| checkout.to_owned()));
    }

    /// Takes what was said of tool calls into the chat's steps; true when
    /// one changed.
    fn note_tools(
        &mut self,
        uses: Vec<cate_model::AgentToolUse>,
        at: &str,
        checkouts: &[&Path],
    ) -> bool {
        let checkouts: Vec<&str> = checkouts.iter().filter_map(|path| path.to_str()).collect();
        let mut changed = false;
        for used in uses {
            changed |= self.steps.apply(used, at, &checkouts);
        }
        changed
    }

    fn note_progress(&mut self, payload: &serde_json::Value) {
        let Some(call) = payload["toolCallId"].as_str() else {
            return;
        };
        let progress = Arc::make_mut(&mut self.progress);
        if progress.len() == MAX_PI_PROGRESS && !progress.contains_key(call) {
            progress.pop_first();
        }
        progress.insert(call.to_owned(), Arc::new(payload["details"].clone()));
    }

    /// A hook's tool calls: its steps, and the commands whose end only the
    /// CLI's record says.
    fn note_hook_tools(
        &mut self,
        provider: AgentProvider,
        payload: &serde_json::Value,
        at: &str,
        workspace: &Path,
    ) -> bool {
        let uses = cate_model::agent_tool_uses(provider, payload);
        if let Some(transcript) = &mut self.transcript {
            transcript.watch_calls(&uses, payload);
        }
        self.note_tools(uses, at, &[workspace])
    }

    /// The agents the CLI's store lists, as this process knows them: one
    /// from before it, or that its hooks say ended, is finished, and a
    /// working one says what it does.
    fn subagents_now(
        &self,
        mut subagents: Vec<cate_model::AgentSubagent>,
    ) -> Vec<cate_model::AgentSubagent> {
        let time = |text: &str| text.parse::<jiff::Timestamp>().ok();
        let since = time(&self.steps_since);
        let over = self.activity.provider().definition().agents_end_with_turn
            && self.activity.can_receive_prompt();
        for subagent in &mut subagents {
            let before = since
                .zip(time(&subagent.started_at))
                .is_some_and(|(since, at)| at.as_millisecond() < since.as_millisecond() - 1000);
            subagent.finished |= over || before || self.activity.subagent_ended(&subagent.id);
            subagent.doing = (!subagent.finished)
                .then(|| self.steps.doing(&subagent.id))
                .flatten();
        }
        subagents
    }

    /// Stops the steps of calls that no longer run.
    fn settle_steps(&mut self) -> bool {
        let running = self.activity.running_calls();
        self.steps.settle(&running, &step_time())
    }
}

impl Entry {
    /// What another start needs to continue this agent's session.
    fn resume_stamp(&mut self) -> Option<(AgentProvider, resume::Stamp)> {
        let agent = self.agent.as_mut()?;
        let transcript = agent.transcript.as_mut()?;
        let evidence = if self.finished {
            transcript.resume_evidence()
        } else {
            transcript.running_evidence()
        }?;
        self.stamp(evidence)
    }

    fn stamp(
        &self,
        evidence: conversation::AgentResumeEvidence,
    ) -> Option<(AgentProvider, resume::Stamp)> {
        let agent = self.agent.as_ref()?;
        let provider = agent.activity.provider();
        let binding = agent.resume_binding.clone()?;
        let screen = self.screen.as_ref()?;
        let panel = agent.session.panel.clone();
        Some((
            provider,
            resume::Stamp::new(panel, binding, evidence, screen),
        ))
    }

    fn save_resume_stamp(&mut self, root: &std::path::Path) {
        if !self.leased.load(Ordering::Acquire) {
            return;
        }
        match self.resume_stamp() {
            Some((_, stamp)) => self.write_resume_stamp(root, Some(stamp)),
            None => self.clear_resume_stamp(root),
        }
    }

    /// Keeps the session of an agent that runs, so that it continues when the
    /// runtime stops in whatever way. One that left it has none until its
    /// hooks prove the next.
    fn save_running_stamp(&mut self, root: &std::path::Path) {
        let Some(agent) = self.agent.as_mut().filter(|agent| agent.stamp_due) else {
            return;
        };
        agent.stamp_due = false;
        if !self.leased.load(Ordering::Acquire) {
            return;
        }
        let Some(transcript) = &agent.transcript else {
            return;
        };
        match transcript.proven_evidence() {
            Some(evidence) if agent.stamped.as_ref() == Some(&evidence) => {}
            Some(evidence) => {
                if let Some((_, stamp)) = self.stamp(evidence) {
                    self.write_resume_stamp(root, Some(stamp));
                }
            }
            None if agent
                .stamped
                .as_ref()
                .is_some_and(|stamped| transcript.left_session(stamped)) =>
            {
                self.clear_resume_stamp(root);
            }
            None => {}
        }
    }

    fn clear_resume_stamp(&mut self, root: &std::path::Path) {
        if self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.stamped.is_some())
        {
            self.write_resume_stamp(root, None);
        }
    }

    fn write_resume_stamp(&mut self, root: &std::path::Path, stamp: Option<resume::Stamp>) {
        let Some(agent) = self.agent.as_mut() else {
            return;
        };
        let provider = agent.activity.provider();
        let evidence = stamp.as_ref().map(|stamp| stamp.transcript.clone());
        match resume::Stamps::replace(root, provider, &agent.session.panel, stamp) {
            Ok(()) => agent.stamped = evidence,
            Err(_) => eprintln!("Could not persist the verified agent resume stamp"),
        }
    }

    fn visible_screen(&self) -> Option<&TerminalScreen> {
        if self
            .screen_open
            .as_ref()
            .is_some_and(|open| !*open.lock().unwrap_or_else(|p| p.into_inner()).borrow())
        {
            return None;
        }
        self.screen.as_ref()
    }
    fn visible_screen_mut(&mut self) -> Option<&mut TerminalScreen> {
        self.visible_screen()?;
        self.screen.as_mut()
    }

    fn write_input(&mut self, bytes: &[u8]) -> Result<usize, TrustedProcessError> {
        if self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.prompts.blocks_input())
        {
            return Err(TrustedProcessError::Io(io::Error::from(
                io::ErrorKind::WouldBlock,
            )));
        }
        let pty = self.pty.as_mut().ok_or(TrustedProcessError::Unknown)?;
        if let Some(screen) = &mut self.screen
            && !screen.pending_reply().is_empty()
        {
            let count = pty
                .write(screen.pending_reply())
                .map_err(TrustedProcessError::Io)?;
            if count == 0 {
                return Err(TrustedProcessError::Io(io::Error::from(
                    io::ErrorKind::WriteZero,
                )));
            }
            screen.consume_reply(count);
            if !screen.pending_reply().is_empty() {
                return Err(TrustedProcessError::Io(io::Error::from(
                    io::ErrorKind::WouldBlock,
                )));
            }
        }
        let written = pty.write(bytes).map_err(TrustedProcessError::Io)?;
        self.note_agent_input(&bytes[..written]);
        Ok(written)
    }
    fn resize(&mut self, size: NativePtySize) -> Result<(), TrustedProcessError> {
        if let Some(screen) = &self.screen {
            screen
                .check_resize(size)
                .map_err(TrustedProcessError::Screen)?;
        }
        self.pty
            .as_ref()
            .ok_or(TrustedProcessError::Unknown)?
            .resize(size)
            .map_err(TrustedProcessError::Io)?;
        if let Some(screen) = &mut self.screen {
            screen.resize(size).map_err(TrustedProcessError::Screen)?;
        }
        Ok(())
    }
    fn drive_agent_prompt(&mut self) {
        if self.child.is_none()
            || self
                .credential
                .as_ref()
                .and_then(Credential::session)
                .is_none()
        {
            return;
        }
        let Some(agent) = &mut self.agent else { return };
        let idle = agent.can_receive_prompt();
        match (&self.screen, &mut self.pty) {
            (Some(screen), Some(pty)) if screen.input_ready() => {
                let (revision, bracketed) = screen.prompt_input_state();
                agent.prompts.drive(
                    screen.pending_reply().is_empty().then_some(pty),
                    revision,
                    bracketed,
                    idle,
                );
            }
            _ => agent.prompts.input_unavailable(idle),
        }
    }
    fn notify_finished(&mut self) {
        if self.child.is_none()
            && let Some(agent) = &mut self.agent
            && agent.activity.status() != cate_model::AgentStatus::Exited
        {
            agent.activity.process_exited();
            if let Some(transcript) = &agent.transcript {
                transcript.retire_caption();
            }
            agent.prompts = prompts::Queue::default();
            agent.confirm_interrupt = None;
        }
        if !self.finished
            && self.child.is_none()
            && self.pty.is_none()
            && self.capture.as_ref().is_none_or(capture::Capture::closed)
            && self.status.exit.is_some()
        {
            if let Some(screen) = &mut self.screen {
                screen.finished();
            }
            self.finished = true;
            if let Some(capture) = &mut self.capture {
                capture.finish(self.status);
            }
        }
    }
    fn pump(&mut self) -> Result<(), TrustedProcessError> {
        if let Some(capture) = &mut self.capture {
            capture.pump().map_err(TrustedProcessError::Io)?;
        }
        let (Some(screen), Some(pty)) = (&mut self.screen, &mut self.pty) else {
            return Ok(());
        };
        screen
            .flush_expired()
            .map_err(TrustedProcessError::Screen)?;
        for _ in 0..4 {
            if !screen.pending_reply().is_empty() {
                match pty.write(screen.pending_reply()) {
                    Ok(0) => {
                        return Err(TrustedProcessError::Io(io::Error::from(
                            io::ErrorKind::WriteZero,
                        )));
                    }
                    Ok(count) => screen.consume_reply(count),
                    Err(error)
                        if error.kind() == io::ErrorKind::BrokenPipe
                            || error.raw_os_error()
                                == Some(rustix::io::Errno::IO.raw_os_error()) =>
                    {
                        screen.consume_reply(screen.pending_reply().len());
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) =>
                    {
                        return Ok(());
                    }
                    Err(error) => return Err(TrustedProcessError::Io(error)),
                }
                if !screen.pending_reply().is_empty() {
                    return Ok(());
                }
            }
            let mut bytes = [0; MAX_PTY_IO_BYTES];
            match pty.read(&mut bytes) {
                Ok(0) => {
                    screen.close_output().map_err(TrustedProcessError::Screen)?;
                    self.pty = None;
                    return Ok(());
                }
                Ok(count) => {
                    screen
                        .feed(&bytes[..count])
                        .map_err(TrustedProcessError::Screen)?;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(TrustedProcessError::Io(error)),
            }
        }
        Ok(())
    }
    fn stop(&mut self) -> io::Result<()> {
        self.credential = None;
        if let Some(capture) = &mut self.capture {
            capture.stop();
        }
        if let Some(screen) = &mut self.screen
            && screen.close_output().is_err()
        {
            screen.block();
        }
        if let Some(child) = &mut self.child {
            // Signal while the leader's unique Child handle still owns its PID.
            // The group signal helps ordinary children, but is not a guarantee
            // that arbitrary daemonized descendants are contained or joined.
            // Best-effort assistance only: an already-exiting group's signal
            // may be refused. Direct-child kill/wait below supplies exit proof.
            let _ = rustix::process::kill_process_group(
                rustix::process::Pid::from_child(child),
                rustix::process::Signal::KILL,
            );
            let killed = child.kill();
            // On macOS an exiting slave can wait in the kernel for unread
            // output to drain. Close every master before inspecting exit or
            // joining, including when the direct kill reports an error.
            self.pty = None;
            match killed {
                Ok(()) => {}
                Err(error) => {
                    if child.try_wait()?.is_none() {
                        return Err(error);
                    }
                }
            }
            self.status.exit = Some(child.wait()?);
            self.child = None;
        }
        self.pty = None;
        self.notify_finished();
        Ok(())
    }
}
impl Drop for Entry {
    fn drop(&mut self) {
        if self.child.is_some() {
            let _ = self.stop();
            if let Some(mut child) = self.child.take() {
                let _ = child.wait();
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Processes {
    next: u64,
    entries: BTreeMap<TrustedProcessId, Entry>,
    programs: programs::ForegroundNames,
    shell_directories: shell_directories::ShellDirectories,
    outside_agents: outside_agents::OutsideAgents,
    closed_agents: closed_agents::ClosedAgents,
}

/// What closing a terminal would end.
pub(crate) enum TerminalWork {
    None,
    /// A program whose name is still being read.
    Reading,
    /// A program, unnamed when its name cannot be read.
    Program(Option<String>),
}

/// Running work before its title is read from the document.
pub(crate) struct ActiveWork {
    pub(crate) kind: WorkKind,
    pub(crate) panel: Option<PanelId>,
    /// The program of a command.
    pub(crate) program: Option<cate_protocol::terminal_rpc::ForegroundProgram>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProcessLifetime {
    pub(crate) command_active: bool,
    pub(crate) agent_active: bool,
    /// A program runs in a terminal; an agent waiting at its prompt is one.
    pub(crate) program_active: bool,
    other_active: bool,
}

impl ProcessLifetime {
    /// Whether running work holds the workspace: processes other than
    /// terminals and agents always do, an agent's turn when `agents` count,
    /// a command never.
    pub(crate) fn retains(self, agents: bool) -> bool {
        self.other_active || (agents && self.agent_active)
    }
}

impl Entry {
    fn active(&self) -> bool {
        self.child.is_some()
            || (self.screen.is_some() && self.pty.is_some())
            || self
                .capture
                .as_ref()
                .is_some_and(|capture| !capture.closed())
    }
}

impl Entry {
    /// The process group a shell runs a program in: a job of its own, or the
    /// shell's own once a program replaced it (see `ProcessLifetime`).
    fn foreground_group(&self) -> Option<u32> {
        if !matches!(self.kind, ProcessKind::Shell)
            || self.finished
            || self.child.is_none()
            || self.status.pid == 0
        {
            return None;
        }
        self.pty
            .as_ref()
            .and_then(NativePty::foreground_process_group)
            .filter(|group| !self.prompt.holds(*group, self.status.pid))
    }

    /// The agent CLI of this terminal, started by Cate or typed into it.
    fn provider(&self) -> Result<AgentProvider, TrustedProcessError> {
        self.agent
            .as_ref()
            .map(|agent| agent.activity.provider())
            .ok_or(TrustedProcessError::Unknown)
    }

    /// The agent whose hooks report for this terminal. One merely seen
    /// running outside its checkout is none.
    fn session_agent(&self) -> Option<&AgentEntry> {
        self.agent
            .as_ref()
            .filter(|agent| matches!(self.kind, ProcessKind::Agent(_)) || agent.typed.is_some())
    }

    /// The work this terminal runs: an agent in a turn, or a program other
    /// than the shell at its prompt.
    fn work(&self) -> Option<WorkKind> {
        self.child.as_ref()?;
        let typed = self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.typed.is_some());
        match self.kind {
            ProcessKind::Other => None,
            ProcessKind::Command => Some(WorkKind::Commands),
            ProcessKind::Shell if !typed => self.foreground_group().map(|_| WorkKind::Commands),
            ProcessKind::Shell | ProcessKind::Agent(_) => self
                .agent
                .as_ref()
                .is_some_and(|agent| {
                    agent.status() == cate_model::AgentStatus::Running
                        || agent.confirm_interrupt.is_some()
                        || agent.prompts.retains(agent.can_receive_prompt())
                        || agent.wants_interrupt()
                })
                .then_some(WorkKind::Agents),
        }
    }

    /// Whether a terminal runs a program: anything but a shell at its prompt.
    fn program(&self) -> bool {
        self.child.is_some()
            && match self.kind {
                ProcessKind::Other => false,
                ProcessKind::Command | ProcessKind::Agent(_) => true,
                ProcessKind::Shell => self.foreground_group().is_some(),
            }
    }

    /// The shell process whose working directory a restart reopens.
    fn shell_process(&self) -> Option<u32> {
        (self.screen.is_some() && self.child.is_some() && !self.finished && self.status.pid != 0)
            .then_some(self.status.pid)
    }
}

impl Processes {
    pub(super) fn active(&self) -> usize {
        self.entries.values().filter(|entry| entry.active()).count()
    }

    fn lifetime(&self) -> ProcessLifetime {
        let mut lifetime = ProcessLifetime::default();
        for entry in self.entries.values() {
            lifetime.program_active |= entry.program();
            match entry.work() {
                Some(WorkKind::Agents) => lifetime.agent_active = true,
                Some(WorkKind::Commands) => lifetime.command_active = true,
                None => {
                    lifetime.other_active |=
                        matches!(entry.kind, ProcessKind::Other) && entry.active();
                }
            }
        }
        lifetime
    }
    fn retire_closed(&mut self) {
        self.entries
            .retain(|_, entry| entry.child.is_some() || entry.leased.load(Ordering::Acquire));
    }
    pub(super) fn stop_all(&mut self) -> io::Result<()> {
        let mut failure = None;
        for entry in self.entries.values_mut() {
            if let Err(error) = entry.stop() {
                failure = Some(error);
            }
            entry.notify_finished();
        }
        self.retire_closed();
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
    fn reap(&mut self, root: &std::path::Path) -> io::Result<()> {
        self.keep_closed_agents();
        for entry in self.entries.values_mut() {
            let requested_stop = entry.stop.load(Ordering::Acquire);
            let previously_finished = entry.finished;
            if requested_stop {
                entry.stop()?;
            } else {
                if entry.pump().is_err() {
                    if let Some(screen) = &mut entry.screen {
                        screen.block();
                    }
                    entry.stop()?;
                }
                if let Some(child) = &mut entry.child
                    && let Some(status) = child.try_wait()?
                {
                    entry.status.exit = Some(status);
                    entry.child = None;
                    entry.credential = None;
                }
            }
            entry.notify_finished();
            if entry.finished && !previously_finished && !requested_stop {
                if let Some(agent) = &entry.agent {
                    self.closed_agents.forget(&agent.session.panel);
                }
                entry.save_resume_stamp(root);
            } else if !entry.finished {
                entry.save_running_stamp(root);
            } else if !previously_finished && entry.leased.load(Ordering::Acquire) {
                // The person stopped it.
                entry.clear_resume_stamp(root);
            }
        }
        self.retire_closed();
        Ok(())
    }
}
impl Inner {
    /// A finished terminal that can resume the session `stamp` names, without
    /// a child. `None` when the checkout, the trust grant, the transcript or
    /// the provider's profile is another than the stamp's.
    fn recover_agent(
        &self,
        state: &mut State,
        (provider, spec): (AgentProvider, &TrustedProcessSpec),
        stamp: &resume::Stamp,
        caller: CallerScope,
        worktree: Option<&crate::WorktreeBindingReservation>,
        same_binding: impl FnOnce(&resume::Binding) -> bool,
    ) -> Option<(cate_protocol::terminal_rpc::SessionId, TrustedProcess)> {
        let checkout = worktree
            .map(|worktree| TerminalCheckout::open(self, worktree, &caller.session.panel))
            .transpose()
            .ok()?;
        let binding = resume_binding(self, state, &caller, checkout.as_ref())
            .filter(|binding| same_binding(binding))?;
        let cwd = checkout
            .as_ref()
            .map_or(self._endpoint.paths().workspace(), |checkout| {
                checkout.cwd.as_path()
            });
        let transcript = stamp.transcript.recover(provider, spec, cwd)?;
        let screen = stamp.screen()?;
        let next = state.processes.next.checked_add(1)?;
        let id = TrustedProcessId(next);
        let mut activity = answers::new_activity(provider);
        activity.process_exited();
        let screen_open = caller.screen_open.map(|open| Arc::new(Mutex::new(open)));
        let stop = Arc::new(AtomicBool::new(false));
        let leased = Arc::new(AtomicBool::new(true));
        state.processes.entries.insert(
            id,
            Entry {
                reported: Arc::new(AtomicBool::new(true)),
                shell: None,
                prompt: Default::default(),
                credential: None,
                child: None,
                kind: ProcessKind::Agent(provider),
                agent: Some(AgentEntry {
                    session: caller.session.clone(),
                    activity,
                    prompts: prompts::Queue::default(),
                    context: context::Memory::default(),
                    boot: boot::Boot::new(provider, false, None),
                    receivable: (false, None),
                    confirm_interrupt: None,
                    running_since: None,
                    transcript: Some(transcript),
                    resume_binding: Some(binding),
                    stamped: Some(stamp.transcript.clone()),
                    stamp_due: false,
                    steps: Default::default(),
                    steps_since: step_time(),
                    progress: Default::default(),
                    workers: Default::default(),
                    killed: Default::default(),
                    answering: false,
                    writing_answer: false,
                    codex_hooks: None,
                    moved: None,
                    typed: None,
                    folder_of: None,
                    files: Default::default(),
                    nested: Default::default(),
                }),
                pty: None,
                launch_root: cwd.to_owned(),
                checkout: checkout.map(|checkout| checkout.directory),
                directory: None,
                capture: None,
                screen: Some(screen),
                screen_open: screen_open.clone(),
                finished: true,
                status: TrustedProcessStatus { pid: 0, exit: None },
                stop: stop.clone(),
                leased: leased.clone(),
                kept: false,
            },
        );
        state.processes.next = next;
        Some((
            caller.session,
            TrustedProcess {
                id,
                pid: 0,
                stop,
                leased,
                activity: self.process_activity.clone(),
                cleanup_requested: self.cleanup_requested.clone(),
                screen_open,
                agent: Arc::new(AtomicBool::new(true)),
            },
        ))
    }

    pub(super) fn verify_process_root(&self, state: &mut State) -> Result<(), TrustedProcessError> {
        let root = self._endpoint.paths().workspace();
        let root_matches = fs::symlink_metadata(root).is_ok_and(|metadata| {
            metadata.is_dir()
                && (metadata.dev(), metadata.ino()) == self.root_identity
                && fs::canonicalize(root).is_ok_and(|canonical| canonical == root)
        });
        if !root_matches {
            self.block();
            self.stop_processes(state)
                .map_err(TrustedProcessError::Trust)?;
            return Err(TrustedProcessError::RootChanged);
        }
        Ok(())
    }
    pub(super) fn process_activity_changed(&self, state: &State) {
        self.edit_captures.end(|source| {
            !state.processes.entries.values().any(|entry| {
                !entry.finished
                    && (entry.agent.as_ref()).is_some_and(|agent| agent.session == *source)
            })
        });
        let active = state.processes.active();
        let processes_changed = self
            .process_activity
            .send_if_modified(|current| std::mem::replace(current, active) != active);
        let lifetime = state.processes.lifetime();
        self.process_lifetime
            .send_if_modified(|current| std::mem::replace(current, lifetime) != lifetime);
        let exits = state
            .processes
            .entries
            .iter()
            .filter(|(_, entry)| entry.finished)
            .fold((0, 0), |(count, _), (id, _)| (count + 1, id.0));
        self.process_exits
            .send_if_modified(|current| std::mem::replace(current, exits) != exits);
        if self.update_agent_activity(state) || processes_changed {
            self.agent_changes.send_replace(());
        }
    }

    fn update_agent_activity(&self, state: &State) -> bool {
        use cate_model::AgentStatus;
        use cate_protocol::{
            agent_rpc::{ActivityEntry, AgentHooksNotice, AgentPermission, AgentTurnCompletion},
            external_api::TerminalResource,
        };
        // Agents that wait while a prompt is being sent to them. One shown at
        // work keeps showing so, however late the turn starts. The runtime
        // itself (delivery, the `cate` API) reads the actual state.
        let mut at_work: Vec<_> = state
            .processes
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.agent.as_ref().is_some_and(|agent| {
                    matches!(
                        agent.status(),
                        AgentStatus::Idle | AgentStatus::AwaitingApproval
                    ) && agent.prompts.sending(agent.can_receive_prompt())
                })
            })
            .map(|(id, _)| id.number())
            .collect();
        if !at_work.is_empty() {
            let shown = self.agent_activity.borrow();
            at_work.retain(|terminal| {
                shown.iter().flat_map(|shown| &shown.entries).any(|entry| {
                    entry.terminal == *terminal && entry.status == AgentStatus::Running
                })
            });
        }
        let entries = || {
            state.processes.entries.iter().filter_map(|(id, entry)| {
                let agent = entry.agent.as_ref()?;
                let provider = agent.activity.provider();
                if !entry.leased.load(Ordering::Acquire) || entry.visible_screen().is_none() {
                    return None;
                }
                let mut status = agent.status();
                let mut completion = agent.completion();
                let mut background = agent.works_beside();
                let mut permission = agent.activity.permission();
                if at_work.contains(&id.number()) {
                    status = AgentStatus::Running;
                    background = false;
                    completion = None;
                    permission = None;
                }
                Some((
                    &agent.session,
                    id.number(),
                    provider,
                    (status, background),
                    completion,
                    permission,
                    agent.hooks_issue(),
                    (agent.context.pending, agent.context.sent_at),
                ))
            })
        };
        let completions = || {
            entries().filter_map(|(session, terminal, _, _, sequence, ..)| {
                sequence.map(|sequence| (session, terminal, sequence))
            })
        };
        let permissions = || {
            entries().filter_map(|(session, terminal, _, _, _, permission, ..)| {
                permission.map(|detail| (session, terminal, detail))
            })
        };
        let hooks_issues = || {
            entries()
                .filter_map(|(session, terminal, _, _, _, _, issue, _)| {
                    issue.map(|issue| AgentHooksNotice {
                        terminal: TerminalResource {
                            session: session.clone(),
                            terminal,
                        },
                        issue,
                    })
                })
                .collect::<Vec<_>>()
        };
        self.agent_activity.send_if_modified(|publication| {
            let Some(current) = publication else {
                return false;
            };
            let mut observed = entries();
            let unchanged = current.entries.iter().all(|entry| {
                observed.next().is_some_and(
                    |(session, terminal, provider, status, _, _, _, context)| {
                        &entry.session == session
                            && entry.terminal == terminal
                            && entry.provider == provider
                            && (entry.status, entry.background) == status
                            && (entry.context_pending, entry.context_sent_at) == context
                    },
                )
            }) && observed.next().is_none();
            let mut observed_completions = completions();
            let completions_unchanged = current.turn_completions.iter().all(|completion| {
                observed_completions
                    .next()
                    .is_some_and(|(session, terminal, sequence)| {
                        &completion.terminal.session == session
                            && completion.terminal.terminal == terminal
                            && completion.sequence == sequence
                    })
            }) && observed_completions.next().is_none();
            let mut observed_permissions = permissions();
            let permissions_unchanged = current.permissions.iter().all(|permission| {
                observed_permissions
                    .next()
                    .is_some_and(|(session, terminal, detail)| {
                        &permission.terminal.session == session
                            && permission.terminal.terminal == terminal
                            && permission.detail == detail
                    })
            }) && observed_permissions.next().is_none();
            let hooks_issues = hooks_issues();
            if unchanged
                && completions_unchanged
                && permissions_unchanged
                && current.hooks_issues == hooks_issues
            {
                return false;
            }
            if let Some(revision) = current.cursor.revision.checked_add(1) {
                current.cursor.revision = revision;
                current.entries = entries()
                    .map(
                        |(session, terminal, provider, status, _, _, _, context)| ActivityEntry {
                            session: session.clone(),
                            terminal,
                            provider,
                            status: status.0,
                            background: status.1,
                            context_pending: context.0,
                            context_sent_at: context.1,
                        },
                    )
                    .collect();
                current.turn_completions = completions()
                    .map(|(session, terminal, sequence)| AgentTurnCompletion {
                        terminal: TerminalResource {
                            session: session.clone(),
                            terminal,
                        },
                        sequence,
                    })
                    .collect();
                current.hooks_issues = hooks_issues;
                current.permissions = permissions()
                    .map(|(session, terminal, detail)| AgentPermission {
                        terminal: TerminalResource {
                            session: session.clone(),
                            terminal,
                        },
                        detail: detail.to_owned(),
                    })
                    .collect();
            } else {
                *publication = None;
            }
            true
        })
    }
    pub(super) fn stop_processes(&self, state: &mut State) -> Result<(), TrustError> {
        let _ = self.cleanup_requested.swap(false, Ordering::AcqRel);
        let git = self.end_git_grant();
        let result = state.processes.stop_all();
        git.wait_idle();
        self.process_activity_changed(state);
        result.map_err(|_| {
            self.block();
            TrustError::Work
        })
    }
    pub(super) fn emergency_stop_processes(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = self.stop_processes(&mut state);
    }
}
fn terminal_action(
    holders: &crate::terminal_holders::TerminalHolders,
    state: &mut State,
    terminal: u64,
    connection: u64,
    action: cate_protocol::terminal_rpc::TerminalAction,
) -> Result<cate_protocol::terminal_rpc::TerminalOutcome, TrustedProcessError> {
    use cate_protocol::terminal_rpc::{TerminalAction, TerminalOutcome};
    let entry = state
        .processes
        .entries
        .get_mut(&TrustedProcessId(terminal))
        .ok_or(TrustedProcessError::Unknown)?;
    if entry.finished
        || entry.child.is_none()
        || entry.status.exit.is_some()
        || entry.stop.load(Ordering::Acquire)
        || !entry
            .visible_screen()
            .is_some_and(TerminalScreen::input_ready)
    {
        return Err(TrustedProcessError::Unknown);
    }
    match action {
        TerminalAction::Input { bytes } => {
            let accepted = match entry.write_input(&bytes) {
                Ok(n) => n,
                Err(TrustedProcessError::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    0
                }
                Err(error) => return Err(error),
            };
            Ok(TerminalOutcome::Input {
                accepted: accepted as u32,
            })
        }
        TerminalAction::Resize { size } => {
            entry.resize(native_size(size))?;
            holders.clear(terminal);
            Ok(TerminalOutcome::Resized)
        }
        TerminalAction::Fit { viewer, size, take } => {
            if holders.claim(terminal, (connection, viewer), take) {
                let size = native_size(size);
                if entry
                    .pty
                    .as_ref()
                    .ok_or(TrustedProcessError::Unknown)?
                    .size()
                    .map_err(TrustedProcessError::Io)?
                    != size
                {
                    entry.resize(size)?;
                }
            }
            Ok(TerminalOutcome::Resized)
        }
        TerminalAction::SetPalette { palette } => {
            entry
                .screen
                .as_mut()
                .ok_or(TrustedProcessError::Unknown)?
                .set_palette(palette)
                .map_err(TrustedProcessError::Screen)?;
            Ok(TerminalOutcome::PaletteSet)
        }
    }
}
fn native_size(size: cate_protocol::terminal_screen::Size) -> NativePtySize {
    NativePtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: size.pixel_width,
        pixel_height: size.pixel_height,
    }
}
#[derive(Debug)]
pub(crate) enum CallerTargetError {
    Native(TrustedProcessError),
    Conflict,
    Exhausted,
}
fn authorize_caller<'a>(
    inner: &Inner,
    state: &'a mut State,
    digest: [u8; 32],
    command: Option<Option<cate_protocol::external_api::ApiCommand>>,
) -> Result<&'a mut Credential, TrustedProcessError> {
    let current = inner.verify(state).map_err(TrustedProcessError::Trust)?;
    if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
        return Err(TrustedProcessError::Untrusted);
    }
    inner.verify_process_root(state)?;
    if let Some(command) = command {
        let policy = inner.settings.cli_policy();
        if !policy.enabled || command.is_some_and(|command| !policy.allows(command.opt_in)) {
            return Err(TrustedProcessError::Untrusted);
        }
    }
    let reaped = state.processes.reap(inner._endpoint.paths().directory());
    inner.process_activity_changed(state);
    reaped.map_err(|_| {
        inner.block();
        TrustedProcessError::Trust(TrustError::Work)
    })?;
    state
        .processes
        .entries
        .values_mut()
        .find_map(|entry| {
            if entry.child.is_none()
                || entry.status.exit.is_some()
                || entry.stop.load(Ordering::Acquire)
            {
                return None;
            }
            entry
                .credential
                .as_mut()
                .filter(|c| c.digest == digest && c.session().is_some())
        })
        .ok_or(TrustedProcessError::Unknown)
}

/// The parent session of a sub-agent's hook payload. Claude Code and Codex
/// mark a sub-agent with `agent_id`.
/// What an agent reports of work beside its own turn: the parts of an
/// OpenCode session it started, and a running Pi call's progress.
fn works_beside(
    provider: AgentProvider,
    payload: &serde_json::Value,
    active: Option<&str>,
) -> bool {
    let Some(active) = active else {
        return false;
    };
    match provider {
        AgentProvider::OpenCode => {
            payload["type"] == "message.part.updated"
                && payload["parentSessionID"] == active
                && payload["sessionID"].as_str().is_some_and(|id| id != active)
        }
        AgentProvider::Pi => {
            payload["type"] == "tool_execution_update" && payload["sessionId"] == active
        }
        _ => false,
    }
}

fn child_agent_session(provider: AgentProvider, payload: &serde_json::Value) -> Option<&str> {
    match provider {
        AgentProvider::ClaudeCode | AgentProvider::Codex
            if payload["agent_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty()) =>
        {
            payload["session_id"].as_str()
        }
        _ => None,
    }
}

fn agent_entry<'a>(
    inner: &Inner,
    state: &'a mut State,
    digest: [u8; 32],
    peer: HookPeer,
) -> Result<&'a mut Entry, TrustedProcessError> {
    if !inner.process_admission.load(Ordering::Acquire) {
        return Err(TrustedProcessError::Closing);
    }
    authorize_caller(inner, state, digest, None)?;
    let entry = state
        .processes
        .entries
        .values_mut()
        .find(|entry| {
            entry.agent.is_some()
                && entry
                    .credential
                    .as_ref()
                    .is_some_and(|credential| credential.digest == digest)
        })
        .ok_or(TrustedProcessError::Unknown)?;
    let child = entry.child.as_ref().ok_or(TrustedProcessError::Unknown)?;
    let owner = rustix::process::Pid::from_child(child);
    let provider = entry.provider()?;
    if !peer.belongs_to(owner, provider) {
        return Err(TrustedProcessError::Unknown);
    }
    Ok(entry)
}

/// The first hook of a CLI a person typed into a shell: from then on it is an
/// agent like any other, until it leaves the foreground.
fn open_typed_agent(
    inner: &Inner,
    state: &mut State,
    digest: [u8; 32],
    peer: HookPeer,
    provider: AgentProvider,
) -> Result<(), TrustedProcessError> {
    if !inner.process_admission.load(Ordering::Acquire) || !inner.settings.hooks_on(provider) {
        return Ok(());
    }
    authorize_caller(inner, state, digest, None)?;
    let Some(entry) = state.processes.entries.values_mut().find(|entry| {
        matches!(entry.kind, ProcessKind::Shell)
            && entry
                .credential
                .as_ref()
                .is_some_and(|credential| credential.digest == digest)
    }) else {
        return Ok(());
    };
    let group = entry.foreground_group();
    let (Some(group), Some(child)) = (group, entry.child.as_ref()) else {
        return Ok(());
    };
    if entry
        .agent
        .as_ref()
        .is_some_and(|agent| agent.typed == Some(group))
        || !peer.belongs_to(rustix::process::Pid::from_child(child), provider)
    {
        return Ok(());
    }
    let Some(session) = entry.credential.as_ref().and_then(Credential::session) else {
        return Ok(());
    };
    let route = prompts::FileRoute::of(provider, true);
    let takes_files = route != prompts::FileRoute::None;
    let shell = entry.shell.as_deref();
    let transcript = shell.and_then(|shell| {
        conversation::Transcript::configured(provider, &shell.launch, &entry.launch_root)
    });
    let resume_binding = shell.and_then(|shell| shell.binding.clone());
    // Codex's approval mode is read from its configuration, which takes the
    // CLI to ask.
    let codex = (provider == AgentProvider::Codex)
        .then(|| {
            inner
                .agent_clis
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .codex
                .clone()
        })
        .flatten();
    let codex_hooks = codex.zip(shell).map(|(program, shell)| {
        let mut launch = shell.launch.clone();
        launch.program = program;
        Arc::new(codex_hook_probe(&launch, &entry.launch_root))
    });
    entry.agent = Some(AgentEntry {
        session,
        activity: answers::new_activity(provider),
        prompts: prompts::Queue::new(
            inner.agent_changes.clone(),
            takes_files.then_some(entry.launch_root.as_path()),
            route,
        ),
        context: context::Memory::default(),
        boot: boot::Boot::new(provider, true, None),
        receivable: (false, None),
        confirm_interrupt: None,
        running_since: None,
        transcript,
        resume_binding,
        stamped: None,
        stamp_due: false,
        steps: Default::default(),
        steps_since: step_time(),
        progress: Default::default(),
        workers: Default::default(),
        killed: Default::default(),
        answering: false,
        writing_answer: false,
        codex_hooks,
        moved: None,
        typed: Some(group),
        folder_of: None,
        files: Default::default(),
        nested: Default::default(),
    });
    entry.reported.store(true, Ordering::Release);
    inner.edit_captures.agent_started(&entry.launch_root);
    inner.agent_changes.send_replace(());
    Ok(())
}

/// Writes Cate's hooks for the agent into its checkout, and returns whether
/// they are there.
fn prepare_agent(
    settings: &crate::workspace::SettingsView,
    provider: cate_model::AgentProvider,
    bridge: Option<&std::path::Path>,
    spec: &mut TrustedProcessSpec,
    root: &Path,
    identity: (u64, u64),
    workspace: &Path,
) -> Result<bool, TrustedProcessError> {
    use cate_model::AgentProvider;
    if !settings.hooks_on(provider) {
        spec.environment
            .remove(std::ffi::OsStr::new("CATE_AGENT_PROVIDER"));
        match crate::agent_hooks::configure_matching(root, identity, provider, None) {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(error) => return Err(TrustedProcessError::Io(error)),
        }
    }
    spec.environment
        .insert("CATE_AGENT_PROVIDER".into(), provider.as_str().into());
    if provider == AgentProvider::Codex {
        spec.environment
            .entry("CODEX_EXEC_SERVER_URL".into())
            .or_default();
    }
    if !spec.valid() {
        return Err(TrustedProcessError::InvalidCommand);
    }
    if let Some(bridge) = bridge {
        crate::agent_hooks::configure_matching(root, identity, provider, Some(bridge))
            .map_err(TrustedProcessError::Io)?;
        // In a linked worktree Codex reads the main checkout's. Only inside
        // the workspace, which is all the person trusted.
        if provider == AgentProvider::Codex
            && let Some(main) = crate::agent_hooks::main_checkout(root)
            && main.starts_with(workspace)
        {
            crate::agent_hooks::configure(&main, provider, Some(bridge))
                .map_err(TrustedProcessError::Io)?;
        }
    }
    Ok(bridge.is_some())
}
/// The agent's CLI and launch environment without Cate's own terminal
/// variables (its socket and caller credential), for `hooks/list`.
fn codex_hook_probe(
    spec: &TrustedProcessSpec,
    cwd: &Path,
) -> crate::terminal_sessions::CodexHookProbe {
    let environment = spec
        .environment
        .iter()
        .filter_map(|(name, value)| Some((name.to_str()?, value.to_str()?)))
        .filter(|(name, _)| !name.starts_with("CATE_"))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    crate::terminal_sessions::CodexHookProbe {
        profile: crate::AgentLaunchProfile {
            executable: spec.program.clone(),
            environment,
            hook_bridge: None,
        },
        cwd: cwd.to_owned(),
        approvals: Default::default(),
    }
}
impl TrustHandle {
    pub(crate) async fn caller_terminal_stop(
        &self,
        token: &cate_protocol::CallerToken,
        sessions: crate::TerminalSessions,
        request: cate_protocol::terminal_rpc::StopRequest,
    ) -> Result<cate_protocol::terminal_rpc::StopReply, crate::TerminalSessionError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            let caller = authorize_caller(
                inner,
                state,
                digest,
                Some(Some(cate_protocol::external_api::TERMINAL_STOP)),
            )
            .map_err(crate::TerminalSessionError::Native)?;
            if caller.scope.session.epoch != request.session.epoch {
                return Err(crate::TerminalSessionError::Stale);
            }
            sessions.stop_with(request, |id| {
                Ok(state
                    .processes
                    .entries
                    .get(&id)
                    .filter(|entry| entry.screen.is_some())
                    .map(|entry| (entry.finished, entry.status)))
            })
        })
        .await
        .map_err(|e| crate::TerminalSessionError::Native(TrustedProcessError::Trust(e)))?
    }
    pub(crate) async fn caller_control_cursor(
        &self,
        token: &cate_protocol::CallerToken,
    ) -> Result<cate_protocol::external_api::ControlCursor, TrustedProcessError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            let credential = authorize_caller(
                inner,
                state,
                digest,
                Some(Some(cate_protocol::external_api::CONTROL_CURSOR)),
            )?;
            Ok(cate_protocol::external_api::ControlCursor {
                caller: credential.scope.session.clone(),
                sequence: credential.control_sequence,
            })
        })
        .await
        .map_err(TrustedProcessError::Trust)?
    }
    pub(crate) async fn caller_terminal_control(
        &self,
        token: &cate_protocol::CallerToken,
        request: cate_protocol::external_api::ControlRequest,
        prepared: crate::terminal_sessions::PreparedCallerControl,
    ) -> Result<cate_protocol::external_api::ControlReply, CallerTargetError> {
        use cate_protocol::external_api as api;
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            {
                let credential =
                    authorize_caller(inner, state, digest, Some(Some(api::TERMINAL_TYPE)))
                        .map_err(CallerTargetError::Native)?;
                if let Some((last, reply)) = &credential.control_receipt
                    && last == &request
                {
                    return Ok(reply.clone());
                }
                if !request.valid()
                    || request.expected.caller != credential.scope.session
                    || request.expected.sequence != credential.control_sequence
                {
                    return Err(CallerTargetError::Conflict);
                }
                if prepared
                    .observed
                    .as_ref()
                    .is_some_and(|observed| observed != &credential.target.cursor)
                {
                    return Err(CallerTargetError::Conflict);
                }
                if matches!(request.target, api::TerminalTarget::Resolve { .. })
                    && prepared.observed.is_none()
                {
                    return Err(CallerTargetError::Conflict);
                }
            }
            let caller_id = state
                .processes
                .entries
                .iter()
                .find_map(|(id, entry)| {
                    entry
                        .credential
                        .as_ref()
                        .filter(|c| c.digest == digest)
                        .map(|_| *id)
                })
                .ok_or(CallerTargetError::Conflict)?;
            // Keep the credential locally while mutating either this PTY or a
            // different entry. The one native worker/state lock owns both.
            let mut credential = state
                .processes
                .entries
                .get_mut(&caller_id)
                .expect("authenticated caller")
                .credential
                .take()
                .expect("caller credential");
            let (resource, outcome) = match prepared.target {
                Err(reason) => (None, api::ControlOutcome::Rejected { reason }),
                Ok(binding) => {
                    let live = credential.session().is_some()
                        && binding.open.load(Ordering::Acquire)
                        && binding.resource.valid()
                        && binding.resource.session.epoch == request.expected.caller.epoch
                        && match &request.target {
                            api::TerminalTarget::Bound { resource } => {
                                resource == &binding.resource
                            }
                            _ => true,
                        };
                    let outcome = if live {
                        api::ControlOutcome::Completed {
                            outcome: crate::terminal_rpc::completed_outcome(terminal_action(
                                &inner.holders,
                                state,
                                binding.resource.terminal,
                                0,
                                request.action.clone(),
                            )),
                        }
                    } else {
                        api::ControlOutcome::Rejected {
                            reason: api::ControlRejection::Gone,
                        }
                    };
                    (Some(binding.resource), outcome)
                }
            };
            credential.control_sequence += 1; // validated below MAX before admission
            let reply = api::ControlReply {
                cursor: api::ControlCursor {
                    caller: credential.scope.session.clone(),
                    sequence: credential.control_sequence,
                },
                resource,
                outcome,
            };
            credential.control_receipt = Some((request, reply.clone()));
            state
                .processes
                .entries
                .get_mut(&caller_id)
                .expect("native action retains caller entry")
                .credential = Some(credential);
            Ok(reply)
        })
        .await
        .map_err(|e| CallerTargetError::Native(TrustedProcessError::Trust(e)))?
    }
    /// Observe the current caller identity on the native owner. This is not API
    /// permission or connection admission: dispatch must recheck for each call.
    /// No secret or command data is returned or retained outside its actual child.
    pub async fn authenticate_terminal_caller(
        &self,
        token: &cate_protocol::CallerToken,
    ) -> Result<cate_protocol::terminal_rpc::SessionId, TrustedProcessError> {
        self.caller_identity(token, None).await
    }
    pub(crate) async fn authorize_cli_caller(
        &self,
        token: &cate_protocol::CallerToken,
        command: Option<cate_protocol::external_api::ApiCommand>,
    ) -> Result<cate_protocol::terminal_rpc::SessionId, TrustedProcessError> {
        self.caller_identity(token, Some(command)).await
    }
    pub(crate) async fn authorize_agent_caller(
        &self,
        token: &cate_protocol::CallerToken,
        peer: HookPeer,
    ) -> Result<(), TrustedProcessError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            agent_entry(inner, state, digest, peer)?;
            Ok(())
        })
        .await
        .map_err(TrustedProcessError::Trust)?
    }

    pub(crate) async fn observe_agent_hook(
        &self,
        token: &cate_protocol::CallerToken,
        peer: HookPeer,
        reported: Option<AgentProvider>,
        payload: serde_json::Value,
        document: &crate::DocumentHandle,
    ) -> Result<cate_protocol::external_api::AgentHookReply, TrustedProcessError> {
        let digest = caller::digest(token);
        if let Some(provider) = reported {
            self.process_work_with_capacity(true, move |inner, state| {
                open_typed_agent(inner, state, digest, peer, provider)
            })
            .await
            .map_err(TrustedProcessError::Trust)??;
        }
        // Whether a Codex permission check waits for a person comes from its
        // resolved config, read outside the worker (legacy `approvalConfig`).
        let approvals = if cate_model::normalize_agent_hook(AgentProvider::Codex, &payload)
            .is_some_and(|event| event.kind == cate_model::AgentHookKind::PermissionCheck)
        {
            let probe = self
                .process_work_with_capacity(true, move |inner, state| {
                    let entry = agent_entry(inner, state, digest, peer)?;
                    Ok::<_, TrustedProcessError>(
                        entry
                            .agent
                            .as_ref()
                            .and_then(|agent| agent.codex_hooks.clone()),
                    )
                })
                .await
                .map_err(TrustedProcessError::Trust)??;
            match probe {
                Some(probe) => crate::terminal_sessions::codex_approval_mode(&probe).await,
                None => cate_model::AgentApprovalMode::Unknown,
            }
        } else {
            cate_model::AgentApprovalMode::Unknown
        };
        let opens_span = super::agent_edits::opens_span(&payload);
        let panels = if opens_span {
            document.snapshot().await.ok()
        } else {
            None
        };
        // An agent reports a moment once, so it waits for a busy worker.
        let (mut reply, relation_panel, root, introduce, moved) = self
            .process_work_with_capacity(true, move |inner, state| {
                let mut relation_panel = None;
                let mut introduce = false;
                let mut moved = None;
                let entry = agent_entry(inner, state, digest, peer)?;
                let root = entry.launch_root.clone();
                let provider = entry.provider()?;
                let mut reply = cate_protocol::external_api::AgentHookReply::default();
                // A CLI the agent runs as a tool is not the agent.
                if reported.is_some_and(|reported| reported != provider) {
                    return Ok((reply, None, root, false, None));
                }
                if provider == AgentProvider::OpenCode && payload["type"] == "cate.prompt.submit" {
                    let agent = entry.agent.as_mut().expect("agent launch owns activity");
                    if let Some(session) = payload["sessionID"].as_str()
                        && agent.activity.session_id() == Some(session)
                        && let Some(prompt) = payload["prompt"].as_str()
                        && cate_protocol::agent_rpc::valid_prompt_text(prompt)
                    {
                        relation_panel = Some(context::Request::of(agent));
                        introduce = !agent.prompts.introduced;
                        moved = agent.moved.take();
                        if agent.can_receive_prompt() {
                            reply.prompt_context =
                                agent.prompts.confirm_opencode_attachment(prompt);
                        }
                        inner.process_activity_changed(state);
                    }
                    return Ok::<_, TrustedProcessError>((
                        reply,
                        relation_panel,
                        root,
                        introduce,
                        moved,
                    ));
                }
                // An agent run inside this one: what it edits counts, the
                // rest is about an agent of its own.
                if let Some(child) = entry.child.as_ref() {
                    let owner = rustix::process::Pid::from_child(child);
                    let session = payload["session_id"]
                        .as_str()
                        .or_else(|| payload["sessionId"].as_str())
                        .or_else(|| payload["sessionID"].as_str());
                    let starts = cate_model::normalize_agent_hook(provider, &payload)
                        .is_some_and(|event| event.kind == cate_model::AgentHookKind::SessionStart);
                    let agent = entry.agent.as_mut().expect("agent launch owns activity");
                    if agent
                        .nested
                        .is_inside(peer, owner, provider, session, starts)
                    {
                        inner.edit_captures.observe(
                            &agent.reporter(provider, &entry.launch_root),
                            None,
                            &payload,
                            panels.as_deref(),
                        );
                        return Ok((reply, relation_panel, root, introduce, moved));
                    }
                }
                let beside = entry.agent.as_ref().is_some_and(|agent| {
                    works_beside(provider, &payload, agent.activity.session_id())
                });
                if beside && let Some(agent) = &mut entry.agent {
                    // A sub-agent's calls, or a running call's progress, are
                    // chat steps and ask for a look at the checkout, without
                    // changing activity or letting a tool event select a
                    // session.
                    if provider == AgentProvider::Pi {
                        agent.note_progress(&payload);
                        inner.agent_changes.send_replace(());
                    }
                    if agent.note_hook_tools(
                        provider,
                        &payload,
                        &step_time(),
                        inner._endpoint.paths().workspace(),
                    ) {
                        inner.agent_changes.send_replace(());
                    }
                    inner.edit_captures.observe(
                        &agent.reporter(provider, &entry.launch_root),
                        None,
                        &payload,
                        panels.as_deref(),
                    );
                } else if let Some(event) = cate_model::normalize_agent_hook(provider, &payload)
                    .filter(|event| event.subagent.is_none())
                {
                    let agent = entry.agent.as_mut().expect("agent launch owns activity");
                    let projected_opencode = provider == AgentProvider::OpenCode
                        && payload["type"] == "session.v2.activity";
                    if projected_opencode && agent.activity.session_id() != event.session_id {
                        return Ok((reply, relation_panel, root, introduce, moved));
                    }
                    // The first hook of a CLI that reports none until its
                    // first prompt may be that prompt's turn start.
                    let was_idle = agent.activity.can_receive_prompt()
                        || agent.activity.status() == cate_model::AgentStatus::Unknown;
                    let was_in_turn = agent.activity.in_turn();
                    agent.activity.set_now(answers::now_ms());
                    let before = (
                        agent.activity.work(&[]),
                        agent.activity.background_commands(),
                        agent.activity.ask_state(),
                    );
                    let now = step_time();
                    let mut event = event;
                    event.at = &now;
                    let Some(reset) = agent.activity.observe_hook(event, approvals) else {
                        return Ok((reply, relation_panel, root, introduce, moved));
                    };
                    agent.note_running();
                    if event.kind == cate_model::AgentHookKind::SessionStart
                        && !agent.activity.in_turn()
                    {
                        agent.boot.session_reported(Instant::now());
                    } else {
                        agent.boot.hook_reported();
                    }
                    // What only says what the turn does names no transcript.
                    if event.kind != cate_model::AgentHookKind::Activity {
                        agent.note_folder(
                            agent.activity.session_id().map(str::to_owned).as_deref(),
                            &payload,
                            &root,
                        );
                        if let Some(transcript) = &mut agent.transcript
                            && transcript.observe(
                                event.kind,
                                agent.activity.session_id(),
                                reset,
                                &payload,
                            )
                        {
                            inner.agent_changes.send_replace(());
                        }
                        agent.stamp_due = true;
                    }
                    if let Some(transcript) = &mut agent.transcript {
                        use cate_model::AgentHookKind as Hook;
                        if matches!(event.kind, Hook::SessionStart | Hook::SessionEnd) {
                            transcript.stop_queued_watch();
                        }
                        // A tool or a question says itself that the next turn
                        // runs.
                        let goes_on = !was_in_turn
                            && transcript.watches_queued()
                            && match event.kind {
                                Hook::TurnResume => event.tool.is_some_and(|tool| !tool.done),
                                kind => {
                                    matches!(kind, Hook::PermissionCheck | Hook::PermissionWait)
                                }
                            };
                        let starts = event.kind == Hook::TurnStart;
                        if (goes_on || starts || event.compacting == Some(true))
                            && agent.activity.in_turn()
                        {
                            let queued =
                                goes_on || was_in_turn && (starts || transcript.watches_queued());
                            transcript.watch_interrupt(event.turn_id, queued);
                        }
                    }
                    if reset {
                        agent.context.reset();
                        agent.prompts.introduced = false;
                        agent.steps.clear();
                        agent.progress = Default::default();
                        conversation::lock_files(&agent.files).reset();
                        agent.steps_since = step_time();
                    }
                    let stepped = agent.note_hook_tools(
                        provider,
                        &payload,
                        &now,
                        inner._endpoint.paths().workspace(),
                    );
                    let settled = agent.settle_steps();
                    let after = (
                        agent.activity.work(&[]),
                        agent.activity.background_commands(),
                        agent.activity.ask_state(),
                    );
                    if stepped || settled || after != before {
                        inner.agent_changes.send_replace(());
                    }
                    if reset || !agent.activity.in_turn() {
                        agent.confirm_interrupt = None;
                    }
                    if reset && provider == AgentProvider::OpenCode {
                        agent.prompts.forget_admission();
                    }
                    let pi_submit = provider == AgentProvider::Pi
                        && payload["type"] == "before_agent_start"
                        && payload["messageType"] == "user"
                        && payload["prompt"].is_string();
                    if (was_idle || pi_submit)
                        && !event.automatic
                        && event.compacting != Some(true)
                        && (provider != AgentProvider::Pi || pi_submit)
                        && event.kind == cate_model::AgentHookKind::TurnStart
                        && agent.activity.is_running()
                    {
                        let submitted = (pi_submit
                            || (matches!(
                                provider,
                                AgentProvider::Codex | AgentProvider::ClaudeCode
                            ) && payload["hook_event_name"] == "UserPromptSubmit"))
                            .then(|| payload["prompt"].as_str())
                            .flatten();
                        reply.prompt_context = agent.prompts.started_turn(provider, submitted);
                        if let Some((text, files)) = agent.prompts.take_sent() {
                            conversation::lock_files(&agent.files).sent(text, files);
                        }
                    }
                    // Every prompt's turn start takes the relation context
                    // (legacy `encodedPromptContext`); OpenCode asks through
                    // its own submit report.
                    if event.kind == cate_model::AgentHookKind::TurnStart
                        && !event.automatic
                        && provider != AgentProvider::OpenCode
                        && (provider != AgentProvider::Pi || pi_submit)
                    {
                        relation_panel = Some(context::Request::of(agent));
                        introduce = !agent.prompts.introduced;
                        moved = agent.moved.take();
                    }
                    let agent = entry.agent.as_ref().expect("agent launch owns activity");
                    inner.edit_captures.observe(
                        &agent.reporter(provider, &entry.launch_root),
                        Some(&event),
                        &payload,
                        panels.as_deref(),
                    );
                    inner.process_activity_changed(state);
                } else if let Some(session) = child_agent_session(provider, &payload)
                    && let Some(agent) = &mut entry.agent
                    && agent.activity.session_id() == Some(session)
                {
                    // A sub-agent's hooks say nothing about the parent's turn,
                    // only that it asks the person, and its tool calls are
                    // that conversation's.
                    let now = step_time();
                    agent.activity.set_now(answers::now_ms());
                    let before = (agent.activity.status(), agent.activity.ask_state());
                    if let Some(mut event) = cate_model::normalize_agent_hook(provider, &payload) {
                        event.at = &now;
                        agent.activity.observe_hook(event, approvals);
                    }
                    let mut stepped = agent.note_hook_tools(
                        provider,
                        &payload,
                        &now,
                        inner._endpoint.paths().workspace(),
                    );
                    if payload["hook_event_name"] == "SubagentStop"
                        && let Some(id) = payload["agent_id"].as_str()
                    {
                        stepped |= agent.steps.settle_subagent(id, &now);
                    }
                    let after = (agent.activity.status(), agent.activity.ask_state());
                    if stepped || after != before {
                        inner.agent_changes.send_replace(());
                    }
                    inner.edit_captures.observe(
                        &agent.reporter(provider, &entry.launch_root),
                        None,
                        &payload,
                        panels.as_deref(),
                    );
                    inner.process_activity_changed(state);
                }
                Ok((reply, relation_panel, root, introduce, moved))
            })
            .await
            .map_err(TrustedProcessError::Trust)??;
        if opens_span {
            self.inner.edit_captures.watched(&root).await;
        }
        let introduction = match introduce {
            true => self.introduce_skills(digest, peer, root).await,
            false => None,
        };
        if let Some(panel) = relation_panel {
            // Compiled at the last moment, so relation edits made right
            // before the submit are honored (legacy `promptContext.consume`).
            let relations = self
                .consume_relation_context(digest, peer, panel, document)
                .await;
            reply.prompt_context = match (relations, reply.prompt_context.take()) {
                (Some(relations), Some(attachments)) => {
                    Some(format!("{relations}\n\n{attachments}"))
                }
                (relations, attachments) => relations.or(attachments),
            };
        }
        if let Some(skills) = introduction {
            reply.prompt_context = Some(match reply.prompt_context.take() {
                Some(context) => format!("{context}\n\n{skills}"),
                None => skills,
            });
        }
        if let Some((from, to)) = moved {
            let note = moves::note(&from, &to);
            reply.prompt_context = Some(match reply.prompt_context.take() {
                Some(context) => format!("{note}\n\n{context}"),
                None => note,
            });
        }
        Ok(reply)
    }

    /// The skills every agent gets, for the first prompt of a conversation.
    /// Without its files the next prompt asks again.
    async fn introduce_skills(
        &self,
        digest: [u8; 32],
        peer: HookPeer,
        folder: PathBuf,
    ) -> Option<String> {
        let skills = self.inner.prompt_skills.get()?.upgrade()?;
        let block = skills.introduction(folder).await?;
        // A busy worker leaves the next prompt to say it again.
        let _ = self
            .process_work_with_capacity(true, move |inner, state| {
                if let Ok(entry) = agent_entry(inner, state, digest, peer)
                    && let Some(agent) = &mut entry.agent
                {
                    agent.prompts.introduced = true;
                }
            })
            .await;
        Some(block)
    }

    async fn caller_identity(
        &self,
        token: &cate_protocol::CallerToken,
        command: Option<Option<cate_protocol::external_api::ApiCommand>>,
    ) -> Result<cate_protocol::terminal_rpc::SessionId, TrustedProcessError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            authorize_caller(inner, state, digest, command)?
                .session()
                .ok_or(TrustedProcessError::Unknown)
        })
        .await
        .map_err(TrustedProcessError::Trust)?
    }
    pub(crate) async fn caller_target(
        &self,
        token: &cate_protocol::CallerToken,
        command: cate_protocol::external_api::ApiCommand,
    ) -> Result<cate_protocol::external_api::TargetState, TrustedProcessError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            Ok(authorize_caller(inner, state, digest, Some(Some(command)))?
                .target
                .clone())
        })
        .await
        .map_err(TrustedProcessError::Trust)?
    }
    pub(crate) async fn change_caller_target(
        &self,
        token: &cate_protocol::CallerToken,
        request: cate_protocol::external_api::TargetChange,
        resolved: Result<Option<cate_model::PanelId>, cate_protocol::external_api::TargetRejection>,
    ) -> Result<cate_protocol::external_api::TargetChanged, CallerTargetError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            authorize_caller(
                inner,
                state,
                digest,
                Some(Some(cate_protocol::external_api::TARGET_CHANGE)),
            )
            .map_err(CallerTargetError::Native)?
            .change_target(request, resolved)
        })
        .await
        .map_err(|e| CallerTargetError::Native(TrustedProcessError::Trust(e)))?
    }
    pub(crate) async fn terminal_catalog(
        &self,
    ) -> Result<cate_protocol::terminal_rpc::TerminalCatalog, TrustedProcessError> {
        self.terminal_catalog_with_capacity(false).await
    }
    /// The same for a `cate` command, which waits for a busy worker.
    pub(crate) async fn caller_terminal_catalog(
        &self,
    ) -> Result<cate_protocol::terminal_rpc::TerminalCatalog, TrustedProcessError> {
        self.terminal_catalog_with_capacity(true).await
    }
    async fn terminal_catalog_with_capacity(
        &self,
        wait: bool,
    ) -> Result<cate_protocol::terminal_rpc::TerminalCatalog, TrustedProcessError> {
        use std::os::unix::process::ExitStatusExt;
        self.process_work_with_capacity(wait, |inner, state| {
            let epoch = inner._endpoint.epoch().clone();
            let processes = &mut state.processes;
            processes.programs.retain(|id| {
                processes
                    .entries
                    .get(id)
                    .is_some_and(|entry| entry.foreground_group().is_some())
            });
            processes.shell_directories.refresh(
                &processes
                    .entries
                    .values()
                    .filter_map(Entry::shell_process)
                    .collect(),
            );
            let private = inner._endpoint.paths().directory();
            for entry in processes.entries.values_mut() {
                if let Some(shell) = entry.shell_process()
                    && let Some(current) = processes.shell_directories.of(shell)
                    && let Some(directory) = entry.directory.as_mut()
                {
                    directory.observe(private, &current);
                }
            }
            let terminals =
                processes
                    .entries
                    .iter()
                    .filter_map(|(id, entry)| {
                        let mut info = entry.visible_screen()?.info(epoch.clone(), id.0);
                        info.foreground = entry
                            .foreground_group()
                            .map(|group| processes.programs.program(*id, group));
                        if entry.finished {
                            info.exit = entry.status.exit.map(|exit| {
                                cate_protocol::screen_rpc::ScreenExit {
                                    code: exit.code().and_then(|n| u32::try_from(n).ok()),
                                    signal: exit.signal().and_then(|n| u16::try_from(n).ok()),
                                }
                            });
                        }
                        Some(info)
                    })
                    .collect();
            let catalog = cate_protocol::terminal_rpc::TerminalCatalog { epoch, terminals };
            if !catalog.valid() {
                return Err(TrustedProcessError::Unknown);
            }
            Ok(catalog)
        })
        .await?
    }
    /// What runs now and would end with the runtime. A program is unnamed
    /// until its name has been read.
    pub(crate) async fn running_work(&self) -> Result<Vec<ActiveWork>, TrustError> {
        self.process_work_with_capacity(true, |_, state| {
            let Processes {
                entries, programs, ..
            } = &mut state.processes;
            // An update or a stop may follow.
            entries.values().for_each(|entry| entry.prompt.forget());
            entries
                .iter()
                .filter_map(|(id, entry)| {
                    let kind = entry.work()?;
                    let program = (kind == WorkKind::Commands).then(|| {
                        let group = entry.foreground_group().unwrap_or(entry.status.pid);
                        programs.program(*id, group)
                    });
                    Some(ActiveWork {
                        kind,
                        panel: entry
                            .credential
                            .as_ref()
                            .map(|credential| credential.scope.session.panel.clone()),
                        program,
                    })
                })
                .collect()
        })
        .await
    }
    /// The completion port runs on the actual native worker, even when its
    /// asynchronous observer is canceled. It may retain the exact result receipt.
    pub(crate) async fn control_terminal<T: Send + 'static>(
        &self,
        terminal: u64,
        action: cate_protocol::terminal_rpc::TerminalAction,
        connection: u64,
        open: Arc<AtomicBool>,
        complete: impl FnOnce(
            Result<cate_protocol::terminal_rpc::TerminalOutcome, TrustedProcessError>,
        ) -> T
        + Send
        + 'static,
    ) -> Result<T, TrustedProcessError> {
        self.process_work(move |inner, state| {
            let result = (|| {
                // This check is the native admission point. Disconnect prevents
                // queued commands from starting; already admitted work may finish.
                if !open.load(Ordering::Acquire) {
                    return Err(TrustedProcessError::Closing);
                }
                let current = inner.verify(state).map_err(TrustedProcessError::Trust)?;
                if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
                    return Err(TrustedProcessError::Untrusted);
                }
                inner.verify_process_root(state)?;
                terminal_action(&inner.holders, state, terminal, connection, action)
            })();
            complete(result)
        })
        .await
        .map_err(TrustedProcessError::Trust)
    }
    pub(crate) fn cached_terminal_finished(
        &self,
        id: TrustedProcessId,
    ) -> Result<Option<bool>, TrustError> {
        self.inner
            .state
            .try_lock()
            .map(|state| state.processes.entries.get(&id).map(|entry| entry.finished))
            .map_err(|_| TrustError::Capacity)
    }
    pub(crate) fn process_exits(&self) -> watch::Receiver<(usize, u64)> {
        self.inner.process_exits.subscribe()
    }
    /// Where the retained screen of an ended terminal stands.
    pub(crate) async fn finished_cursor(
        &self,
        id: TrustedProcessId,
    ) -> Result<Option<cate_protocol::terminal_screen::Cursor>, TrustError> {
        self.process_work(move |inner, state| {
            let entry = state
                .processes
                .entries
                .get(&id)
                .filter(|entry| entry.finished)?;
            Some(
                entry
                    .visible_screen()?
                    .info(inner._endpoint.epoch().clone(), id.number())
                    .cursor,
            )
        })
        .await
    }
    /// The work closing the terminal would end: a live process other than a
    /// shell at its prompt. Reads the PTY's foreground now.
    pub(crate) fn terminal_work(&self, id: TrustedProcessId) -> Result<TerminalWork, TrustError> {
        let mut state = self
            .inner
            .state
            .try_lock()
            .map_err(|_| TrustError::Capacity)?;
        let Processes {
            entries, programs, ..
        } = &mut state.processes;
        let Some(entry) = entries.get(&id).filter(|entry| !entry.finished) else {
            return Ok(TerminalWork::None);
        };
        // A close may follow.
        entry.prompt.forget();
        let group = match entry.foreground_group() {
            Some(group) => group,
            None if matches!(entry.kind, ProcessKind::Shell) => return Ok(TerminalWork::None),
            None => entry.status.pid,
        };
        Ok(programs
            .read_program(id, group)
            .map_or(TerminalWork::Reading, |program| {
                TerminalWork::Program(program.name)
            }))
    }
    pub(crate) fn cached_terminal_resume_provider(
        &self,
        id: TrustedProcessId,
    ) -> Result<Option<AgentProvider>, TrustError> {
        let state = self
            .inner
            .state
            .try_lock()
            .map_err(|_| TrustError::Capacity)?;
        Ok(state.processes.entries.get(&id).and_then(|entry| {
            let agent = entry.agent.as_ref()?;
            let provider = agent.activity.provider();
            (entry.finished
                && RESUME_PROVIDERS.contains(&provider)
                && (provider != AgentProvider::Pi || agent.resume_binding.is_some())
                && agent
                    .resume_binding
                    .as_ref()
                    .is_none_or(|binding| binding.matches_grant(&state))
                && agent
                    .transcript
                    .as_ref()
                    .is_some_and(conversation::Transcript::has_resume)
                && self.inner.settings.hooks_on(provider))
            .then_some(provider)
        }))
    }
    /// The panels whose agent ran, or had just ended, when the runtime
    /// stopped.
    pub(crate) async fn stamped_panels(&self) -> std::collections::BTreeSet<PanelId> {
        self.process_work_with_capacity(true, |inner, _| {
            RESUME_PROVIDERS
                .into_iter()
                .filter(|provider| resumes(inner, *provider))
                .filter_map(|provider| {
                    resume::Stamps::load(inner._endpoint.paths().directory(), provider)
                        .ok()
                        .flatten()
                })
                .flat_map(resume::Stamps::panels)
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    pub(crate) async fn recover_agent_sources(
        &self,
        profiles: BTreeMap<AgentProvider, crate::AgentLaunchProfile>,
        callers: Vec<(CallerScope, Option<crate::WorktreeBindingReservation>)>,
    ) -> Vec<(cate_protocol::terminal_rpc::SessionId, TrustedProcess)> {
        self.process_work_with_capacity(true, move |inner, state| {
            if !inner.verify(state).is_ok_and(|current| current.trusted)
                || inner.verify_process_root(state).is_err()
            {
                return Vec::new();
            }
            let evidence: Vec<_> = profiles
                .into_iter()
                .filter_map(|(provider, profile)| {
                    if !resumes(inner, provider) {
                        return None;
                    }
                    let stamps =
                        resume::Stamps::load(inner._endpoint.paths().directory(), provider)
                            .ok()??;
                    Some((provider, profile_spec(profile), stamps))
                })
                .collect();
            let mut recovered = Vec::new();
            for (caller, worktree) in callers {
                if state.processes.entries.len() >= MAX_MANAGED_TERMINALS
                    || !caller.open.load(Ordering::Acquire)
                {
                    continue;
                }
                let mut matching = evidence.iter().filter_map(|(provider, spec, stamps)| {
                    Some((*provider, spec, stamps.get(&caller.session.panel)?))
                });
                let Some((provider, spec, stamp)) = matching.next() else {
                    continue;
                };
                if matching.next().is_some() {
                    continue;
                }
                recovered.extend(inner.recover_agent(
                    state,
                    (provider, spec),
                    stamp,
                    caller,
                    worktree.as_ref(),
                    |current| current == &stamp.binding,
                ));
            }
            inner.process_activity_changed(state);
            recovered
        })
        .await
        .unwrap_or_default()
    }
    pub fn tracked_processes(&self) -> Result<usize, TrustError> {
        self.inner
            .state
            .try_lock()
            .map(|state| state.processes.entries.len())
            .map_err(|_| TrustError::Capacity)
    }
    /// Cached exit evidence remains inspectable after the owner stops. This
    /// never probes or signals a PID which may already have been reused.
    pub fn cached_process_status(
        &self,
        id: TrustedProcessId,
    ) -> Result<Option<TrustedProcessStatus>, TrustError> {
        self.inner
            .state
            .try_lock()
            .map(|state| state.processes.entries.get(&id).map(|entry| entry.status))
            .map_err(|_| TrustError::Capacity)
    }
    pub fn process_activity(&self) -> watch::Receiver<usize> {
        self.inner.process_activity.subscribe()
    }
    pub(crate) fn process_lifetime(&self) -> watch::Receiver<ProcessLifetime> {
        self.inner.process_lifetime.subscribe()
    }
    pub async fn start_process(
        &self,
        spec: TrustedProcessSpec,
    ) -> Result<TrustedProcess, TrustedProcessError> {
        self.start_native(spec, None, None).await
    }
    /// Start an explicitly configured PTY under the same trust and lifetime
    /// authority as ordinary children. This does not create a terminal panel.
    pub async fn start_pty(
        &self,
        spec: TrustedProcessSpec,
        size: NativePtySize,
    ) -> Result<TrustedProcess, TrustedProcessError> {
        self.start_native(spec, Some(size), None).await
    }
    pub async fn start_terminal(
        &self,
        spec: TrustedProcessSpec,
        size: NativePtySize,
        options: TerminalOptions,
    ) -> Result<TrustedProcess, TrustedProcessError> {
        self.start_native(spec, Some(size), Some(options)).await
    }
    async fn start_native(
        &self,
        spec: TrustedProcessSpec,
        size: Option<NativePtySize>,
        options: Option<TerminalOptions>,
    ) -> Result<TrustedProcess, TrustedProcessError> {
        self.start_native_owned(
            spec,
            NativeStart {
                continuation: None,
                size,
                options,
                scope: None,
                capture: None,
                kind: ProcessKind::Other,
                prompt: None,
                hook_bridge: None,
            },
            |result| result,
        )
        .await?
    }
    #[cfg(test)]
    pub(crate) async fn start_terminal_owned<T: Send + 'static>(
        &self,
        spec: TrustedProcessSpec,
        size: NativePtySize,
        options: TerminalOptions,
        open: Arc<AtomicBool>,
        caller: Option<CallerScope>,
        complete: impl FnOnce(Result<TrustedProcess, TrustedProcessError>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        self.start_terminal_authorized(
            spec,
            size,
            options,
            TerminalLaunchScope {
                open,
                caller,
                authorized_by: None,
                worktree: None,
            },
            TerminalProcessLaunch::Other,
            complete,
        )
        .await
    }
    pub(crate) async fn start_terminal_authorized<T: Send + 'static>(
        &self,
        spec: TrustedProcessSpec,
        size: NativePtySize,
        options: TerminalOptions,
        scope: TerminalLaunchScope,
        launch: TerminalProcessLaunch,
        complete: impl FnOnce(Result<TrustedProcess, TrustedProcessError>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        let (kind, prompt, hook_bridge) = match launch {
            TerminalProcessLaunch::Other => (ProcessKind::Other, None, None),
            TerminalProcessLaunch::Command => (ProcessKind::Command, None, None),
            TerminalProcessLaunch::Shell => (ProcessKind::Shell, None, None),
            TerminalProcessLaunch::Agent {
                provider,
                prompt,
                hook_bridge,
            } => (ProcessKind::Agent(provider), prompt, hook_bridge),
        };
        self.start_native_owned(
            spec,
            NativeStart {
                continuation: None,
                size: Some(size),
                options: Some(options),
                scope: Some(scope),
                capture: None,
                kind,
                prompt,
                hook_bridge,
            },
            complete,
        )
        .await
    }
    pub(crate) async fn continue_terminal_owned<T: Send + 'static>(
        &self,
        spec: TrustedProcessSpec,
        source: cate_protocol::terminal_screen::Cursor,
        scope: TerminalLaunchScope,
        complete: impl FnOnce(Result<TrustedProcess, TrustedProcessError>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        self.start_native_owned(
            spec,
            NativeStart {
                continuation: Some(NativeContinuation::Shell(source)),
                size: None,
                options: None,
                scope: Some(scope),
                capture: None,
                kind: ProcessKind::Shell,
                prompt: None,
                hook_bridge: None,
            },
            complete,
        )
        .await
    }
    pub(crate) async fn resume_agent_terminal_owned<T: Send + 'static>(
        &self,
        spec: TrustedProcessSpec,
        source: cate_protocol::terminal_screen::Cursor,
        scope: TerminalLaunchScope,
        provider: AgentProvider,
        hook_bridge: Option<PathBuf>,
        complete: impl FnOnce(Result<TrustedProcess, TrustedProcessError>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        self.start_native_owned(
            spec,
            NativeStart {
                continuation: Some(NativeContinuation::ResumeAgent(source)),
                size: None,
                options: None,
                scope: Some(scope),
                capture: None,
                kind: ProcessKind::Agent(provider),
                prompt: None,
                hook_bridge,
            },
            complete,
        )
        .await
    }
    pub(crate) async fn start_capture_owned<T: Send + 'static>(
        &self,
        spec: TrustedProcessSpec,
        options: CaptureOptions,
        scope: TerminalLaunchScope,
        complete: impl FnOnce(Result<TrustedProcess, TrustedProcessError>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        if !options.valid() {
            return Err(TrustedProcessError::InvalidCommand);
        }
        self.start_native_owned(
            spec,
            NativeStart {
                continuation: None,
                size: None,
                options: None,
                scope: Some(scope),
                capture: Some(options),
                kind: ProcessKind::Other,
                prompt: None,
                hook_bridge: None,
            },
            complete,
        )
        .await
    }
    async fn start_native_owned<T: Send + 'static>(
        &self,
        mut spec: TrustedProcessSpec,
        start: NativeStart,
        complete: impl FnOnce(Result<TrustedProcess, TrustedProcessError>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        let NativeStart {
            continuation,
            mut size,
            options,
            mut scope,
            capture,
            kind,
            prompt,
            hook_bridge,
        } = start;
        if !spec.valid() {
            return Err(TrustedProcessError::InvalidCommand);
        }
        self.process_work(move |inner, state| {
            let result = (|| {
                let resume_agent =
                    matches!(&continuation, Some(NativeContinuation::ResumeAgent(_)));
                let source = continuation
                    .as_ref()
                    .map(|continuation| match continuation {
                        NativeContinuation::Shell(source)
                        | NativeContinuation::ResumeAgent(source) => source,
                    });
                if scope
                    .as_ref()
                    .is_some_and(|scope| !scope.open.load(Ordering::Acquire))
                {
                    return Err(TrustedProcessError::Closing);
                }
                if let Some(token) = scope.as_ref().and_then(|s| s.authorized_by.as_ref()) {
                    authorize_caller(
                        inner,
                        state,
                        caller::digest(token),
                        Some(Some(if continuation.is_some() {
                            cate_protocol::external_api::TERMINAL_CONTINUE
                        } else {
                            cate_protocol::external_api::TERMINAL_LAUNCH
                        })),
                    )?;
                }
                let current = inner.verify(state).map_err(TrustedProcessError::Trust)?;
                if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
                    return Err(TrustedProcessError::Untrusted);
                }
                if !inner.process_admission.load(Ordering::Acquire) {
                    return Err(TrustedProcessError::Closing);
                }
                if state.processes.entries.len() >= MAX_TRUSTED_PROCESSES && continuation.is_none()
                {
                    return Err(TrustedProcessError::Capacity);
                }
                inner.verify_process_root(state)?;
                let caller = scope.as_ref().and_then(|scope| scope.caller.as_ref());
                let checkout = scope
                    .as_ref()
                    .and_then(|scope| scope.worktree.as_ref())
                    .map(|binding| {
                        let panel = &caller.ok_or(TrustedProcessError::Closing)?.session.panel;
                        TerminalCheckout::open(inner, binding, panel)
                    })
                    .transpose()?;
                let mut resume_binding = caller
                    .and_then(|caller| resume_binding(inner, state, caller, checkout.as_ref()));
                if let Some(source) = source {
                    let entry = state
                        .processes
                        .entries
                        .get(&TrustedProcessId(source.terminal))
                        .ok_or(TrustedProcessError::Unknown)?;
                    let screen = entry.visible_screen().ok_or(TrustedProcessError::Unknown)?;
                    if source.epoch != *inner._endpoint.epoch()
                        || !entry.finished
                        || !screen.can_continue(source)
                    {
                        return Err(TrustedProcessError::StaleScreen);
                    }
                    size = Some(screen.continuation_size());
                    if resume_agent {
                        let ProcessKind::Agent(provider) = &kind else {
                            return Err(TrustedProcessError::Unknown);
                        };
                        if *provider != entry.provider()? || !RESUME_PROVIDERS.contains(provider) {
                            return Err(TrustedProcessError::Unknown);
                        }
                        let session = scope
                            .as_ref()
                            .and_then(|scope| scope.caller.as_ref())
                            .map(|caller| &caller.session)
                            .ok_or(TrustedProcessError::Unknown)?;
                        let agent = entry
                            .agent
                            .as_ref()
                            .filter(|agent| &agent.session == session)
                            .ok_or(TrustedProcessError::Unknown)?;
                        if (*provider == AgentProvider::Pi && agent.resume_binding.is_none())
                            || agent
                                .resume_binding
                                .as_ref()
                                .is_some_and(|binding| Some(binding) != resume_binding.as_ref())
                        {
                            return Err(TrustedProcessError::Untrusted);
                        }
                        resume_binding = agent.resume_binding.clone();
                        spec.args = agent
                            .transcript
                            .as_ref()
                            .and_then(|transcript| transcript.resume_args(&spec))
                            .ok_or(TrustedProcessError::Unknown)?;
                        if !spec.valid() {
                            return Err(TrustedProcessError::InvalidCommand);
                        }
                    }
                }
                let id = TrustedProcessId(
                    state
                        .processes
                        .next
                        .checked_add(1)
                        .ok_or(TrustedProcessError::Capacity)?,
                );
                let screen = if let Some(options) = options {
                    if state
                        .processes
                        .entries
                        .values()
                        .filter(|entry| entry.screen.is_some() && !entry.finished)
                        .count()
                        >= MAX_MANAGED_TERMINALS
                    {
                        return Err(TrustedProcessError::Capacity);
                    }
                    let size = size.ok_or(TrustedProcessError::InvalidCommand)?;
                    let screen = TerminalScreen::new_workspace(size, options);
                    Some(screen.map_err(TrustedProcessError::Screen)?)
                } else {
                    None
                };
                let durable_panel = caller.map(|caller| caller.session.panel.clone());
                let caller = scope.as_mut().and_then(|s| s.caller.take());
                let screen_open = caller
                    .as_ref()
                    .and_then(|caller| caller.screen_open.clone())
                    .map(|open| Arc::new(Mutex::new(open)));
                let credential = if let Some(scope) = caller {
                    if size.is_none()
                        || (screen.is_none() && continuation.is_none())
                        || !scope.session.valid()
                        || scope.session.epoch != inner._endpoint.epoch().clone()
                        || !scope.open.load(Ordering::Acquire)
                    {
                        return Err(TrustedProcessError::Closing);
                    }
                    let (token, mut credential) =
                        Credential::mint(inner._endpoint.paths().runtime_id(), scope)
                            .map_err(TrustedProcessError::Io)?;
                    // The child gets only these actual runtime values, even
                    // when the explicit native caller supplied stale ones.
                    spec.environment.insert(
                        OsString::from("CATE_SOCKET"),
                        inner._endpoint.caller_socket().as_os_str().to_owned(),
                    );
                    spec.environment
                        .insert(OsString::from("CATE_TOKEN"), OsString::from(token.as_str()));
                    if !spec.valid() {
                        return Err(TrustedProcessError::InvalidCommand);
                    }
                    if size.is_some() && inner.settings.cli_policy().enabled {
                        credential.launcher = launch_with_cli(
                            inner,
                            &credential.scope.session.panel,
                            &kind,
                            &token,
                            &mut spec,
                        );
                    }
                    if state.processes.entries.values().any(|e| {
                        e.credential
                            .as_ref()
                            .is_some_and(|c| c.digest == credential.digest)
                    }) {
                        return Err(TrustedProcessError::Capacity);
                    }
                    Some(credential)
                } else {
                    None
                };
                if scope
                    .as_ref()
                    .is_some_and(|scope| !scope.open.load(Ordering::Acquire))
                {
                    return Err(TrustedProcessError::Closing);
                }
                // Configure the parent's pipe before fork. No fallible capture
                // setup can strand an already-started, unpublished child.
                let (capture, stdout) = if let Some(options) = capture {
                    let (capture, stdout) =
                        capture::Capture::prepare(options).map_err(TrustedProcessError::Io)?;
                    (Some(capture), stdout)
                } else {
                    (None, Stdio::null())
                };
                let cwd = checkout
                    .as_ref()
                    .map_or(inner._endpoint.paths().workspace(), |checkout| {
                        checkout.cwd.as_path()
                    });
                let identity = |file: &fs::File| {
                    file.metadata()
                        .map(|metadata| (metadata.dev(), metadata.ino()))
                };
                let checkout_identity = checkout
                    .as_ref()
                    .map(|checkout| identity(&checkout.directory))
                    .transpose()
                    .map_err(TrustedProcessError::Io)?;
                if let Some(source) = source {
                    let previous = &state.processes.entries[&TrustedProcessId(source.terminal)];
                    let source_identity = previous
                        .checkout
                        .as_ref()
                        .map(identity)
                        .transpose()
                        .map_err(TrustedProcessError::Io)?;
                    // A panel that Undo brought back after its worktree was
                    // discarded belongs to the main checkout now, and a shell
                    // follows it there.
                    if source_identity != checkout_identity
                        && (resume_agent || checkout_identity.is_some())
                    {
                        return Err(TrustedProcessError::Closing);
                    }
                }
                if size.is_some() {
                    let clis = inner
                        .agent_clis
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                    let codex = super::agent_policy::prepare_checkout(
                        &inner.settings,
                        &clis,
                        match kind {
                            ProcessKind::Agent(provider) => Some(provider),
                            _ => None,
                        },
                        cwd,
                        checkout_identity.unwrap_or(inner.root_identity),
                        inner._endpoint.paths().workspace(),
                        spec.environment
                            .get(std::ffi::OsStr::new("HOME"))
                            .map(Path::new),
                    );
                    if matches!(kind, ProcessKind::Shell) {
                        // Only an agent Cate starts names itself; a shell's
                        // hooks say which CLI reports.
                        spec.environment
                            .remove(std::ffi::OsStr::new("CATE_AGENT_PROVIDER"));
                        // Codex's own exec server would run hooks elsewhere.
                        if codex {
                            spec.environment
                                .entry("CODEX_EXEC_SERVER_URL".into())
                                .or_default();
                        }
                    }
                }
                // A resumed agent goes on in the folder of its session.
                let folder = source
                    .filter(|_| resume_agent)
                    .and_then(|source| {
                        let entry = state
                            .processes
                            .entries
                            .get(&TrustedProcessId(source.terminal))?;
                        Some(
                            entry
                                .agent
                                .as_ref()?
                                .transcript
                                .as_ref()?
                                .folder()
                                .to_owned(),
                        )
                    })
                    .filter(|folder| folder != cwd);
                let mut agent = match kind {
                    ProcessKind::Agent(provider) => {
                        let session = credential
                            .as_ref()
                            .ok_or(TrustedProcessError::InvalidCommand)?
                            .scope
                            .session
                            .clone();
                        // Without its hooks a resumed agent could not prove
                        // its session.
                        if resume_agent && !inner.settings.hooks_on(provider) {
                            return Err(TrustedProcessError::Unknown);
                        }
                        let installed = prepare_agent(
                            &inner.settings,
                            provider,
                            hook_bridge.as_deref(),
                            &mut spec,
                            cwd,
                            checkout_identity.unwrap_or(inner.root_identity),
                            inner._endpoint.paths().workspace(),
                        )?;
                        // Nor could a prompt be confirmed.
                        if prompt.is_some() && !installed {
                            return Err(TrustedProcessError::AgentHooksOff);
                        }
                        Some({
                            let file_route = prompts::FileRoute::of(provider, installed);
                            let takes_files = file_route != prompts::FileRoute::None
                                && cate_foundation::ConfinedDirectory::open(cwd)
                                    .and_then(|directory| directory.durable_identity())
                                    .is_ok_and(|(identity, _)| {
                                        identity == checkout_identity.unwrap_or(inner.root_identity)
                                    });
                            let codex_hooks = (provider == AgentProvider::Codex && installed)
                                .then(|| Arc::new(codex_hook_probe(&spec, cwd)));
                            let mut prompts = prompts::Queue::new(
                                inner.agent_changes.clone(),
                                takes_files.then_some(cwd),
                                file_route,
                            );
                            if let Some(prompt) = &prompt {
                                prompts.start_with(prompt.clone());
                            }
                            AgentEntry {
                                session,
                                activity: answers::new_activity(provider),
                                prompts,
                                context: context::Memory::default(),
                                boot: boot::Boot::new(provider, installed, codex_hooks.clone()),
                                receivable: (false, None),
                                confirm_interrupt: None,
                                running_since: None,
                                transcript: conversation::Transcript::configured(
                                    provider, &spec, cwd,
                                )
                                .map(|mut transcript| {
                                    if let Some(folder) = &folder {
                                        transcript.start_in(folder.clone());
                                    }
                                    transcript
                                }),
                                resume_binding: resume_binding.clone(),
                                stamped: None,
                                stamp_due: false,
                                steps: Default::default(),
                                steps_since: step_time(),
                                progress: Default::default(),
                                workers: Default::default(),
                                killed: Default::default(),
                                answering: false,
                                writing_answer: false,
                                codex_hooks,
                                moved: None,
                                typed: None,
                                folder_of: None,
                                files: Default::default(),
                                nested: Default::default(),
                            }
                        })
                    }
                    _ => None,
                };
                // A document shell reopens in its saved directory, confined
                // to the same launch root; continuations keep their own.
                let (directory, restored) = match (&kind, &durable_panel, source) {
                    (ProcessKind::Shell, Some(panel), None) if size.is_some() => {
                        let (directory, restored) = directories::LaunchDirectory::restore(
                            inner._endpoint.paths().directory(),
                            panel.clone(),
                            checkout.as_ref().map(|checkout| checkout.id.clone()),
                            cwd,
                            checkout_identity.unwrap_or(inner.root_identity),
                        );
                        (Some(directory), restored)
                    }
                    _ => (None, None),
                };
                let restored = match &folder {
                    Some(folder) => {
                        let below = folder
                            .strip_prefix(cwd)
                            .map_err(|_| TrustedProcessError::Closing)?;
                        let file = cate_foundation::ConfinedDirectory::open(cwd)
                            .and_then(|root| root.open_unaliased_directory(below))
                            .map_err(|_| TrustedProcessError::Closing)?;
                        Some((folder.clone(), file))
                    }
                    None => restored,
                };
                if let Some(panel) = durable_panel {
                    // A resumed agent keeps its session until a hook of the
                    // new process names it again.
                    let resumed = source.filter(|_| resume_agent).and_then(|source| {
                        state
                            .processes
                            .entries
                            .get_mut(&TrustedProcessId(source.terminal))?
                            .resume_stamp()
                    });
                    match &resumed {
                        Some((provider, stamp)) => {
                            state.processes.closed_agents.keep(*provider, stamp.clone());
                        }
                        None => state.processes.closed_agents.forget(&panel),
                    }
                    let root = inner._endpoint.paths().directory();
                    for provider in RESUME_PROVIDERS {
                        // It continues after the next restart too.
                        if let Some((_, stamp)) =
                            resumed.as_ref().filter(|(resumed, _)| *resumed == provider)
                        {
                            resume::Stamps::replace(root, provider, &panel, Some(stamp.clone()))
                                .map_err(|_| {
                                    TrustedProcessError::Io(io::Error::other(
                                        "could not keep the agent resume stamp",
                                    ))
                                })?;
                            if let Some(agent) = &mut agent {
                                agent.stamped = Some(stamp.transcript.clone());
                            }
                            continue;
                        }
                        if resume::Stamps::load(root, provider)
                            .ok()
                            .flatten()
                            .is_some_and(|stamps| stamps.get(&panel).is_some())
                        {
                            resume::Stamps::replace(root, provider, &panel, None).map_err(
                                |_| {
                                    TrustedProcessError::Io(io::Error::other(
                                        "could not retire the previous agent resume stamp",
                                    ))
                                },
                            )?;
                        }
                    }
                }
                let shell = matches!(kind, ProcessKind::Shell).then(|| {
                    Box::new(ShellStart {
                        launch: spec.clone(),
                        binding: resume_binding.clone(),
                    })
                });
                let reported = Arc::new(AtomicBool::new(matches!(kind, ProcessKind::Agent(_))));
                let (child, pty) = if let Some(size) = size {
                    let (cwd, start) = match restored {
                        Some((path, file)) => (path, Some(file)),
                        None => (
                            cwd.to_owned(),
                            checkout
                                .as_ref()
                                .map(|checkout| checkout.directory.try_clone())
                                .transpose()
                                .map_err(TrustedProcessError::Io)?,
                        ),
                    };
                    let (pty, child) = NativePty::spawn_with_directory(
                        &spec.program,
                        &spec.args,
                        &spec.environment,
                        &cwd,
                        size,
                        start,
                    )
                    .map_err(TrustedProcessError::Io)?;
                    (child, Some(pty))
                } else {
                    let child = Command::new(spec.program)
                        .args(spec.args)
                        .env_clear()
                        .envs(spec.environment)
                        .current_dir(inner._endpoint.paths().workspace())
                        .stdin(Stdio::null())
                        .stdout(stdout)
                        .stderr(Stdio::null())
                        .process_group(0)
                        .spawn()
                        .map_err(TrustedProcessError::Io)?;
                    (child, None)
                };
                // Every fallible spawn step precedes transfer.
                let screen = if let Some(source) = source {
                    let mut previous = state
                        .processes
                        .entries
                        .remove(&TrustedProcessId(source.terminal))
                        .expect("validated finished continuation source");
                    if !resume_agent && let Some(screen) = previous.screen.as_mut() {
                        screen.prepare_shell_continuation();
                    }
                    previous.screen.take()
                } else {
                    screen
                };
                let status = TrustedProcessStatus {
                    pid: child.id(),
                    exit: None,
                };
                let stop = Arc::new(AtomicBool::new(false));
                let leased = Arc::new(AtomicBool::new(true));
                state.processes.entries.insert(
                    id,
                    Entry {
                        reported: reported.clone(),
                        shell,
                        prompt: Default::default(),
                        credential,
                        child: Some(child),
                        kind,
                        agent,
                        pty,
                        launch_root: cwd.to_owned(),
                        checkout: checkout.map(|checkout| checkout.directory),
                        directory,
                        capture,
                        screen,
                        screen_open: screen_open.clone(),
                        finished: false,
                        status,
                        stop: stop.clone(),
                        leased: leased.clone(),
                        kept: false,
                    },
                );
                state.processes.next = id.0;
                if matches!(kind, ProcessKind::Agent(_)) {
                    let root = &state.processes.entries[&id].launch_root;
                    inner.edit_captures.agent_started(root);
                }
                inner.process_activity_changed(state);
                if !inner.accepting.load(Ordering::Acquire) {
                    leased.store(false, Ordering::Release);
                    inner
                        .stop_processes(state)
                        .map_err(TrustedProcessError::Trust)?;
                    return Err(TrustedProcessError::Closing);
                }
                Ok(TrustedProcess {
                    id,
                    pid: status.pid,
                    stop,
                    leased,
                    activity: inner.process_activity.clone(),
                    cleanup_requested: inner.cleanup_requested.clone(),
                    screen_open,
                    agent: reported,
                })
            })();
            complete(result)
        })
        .await
        .map_err(TrustedProcessError::Trust)
    }
    /// Owned native screen projection; observing it never consumes PTY output.
    pub(crate) async fn watch_terminal_guarded<T: Send + 'static>(
        &self,
        id: TrustedProcessId,
        guard: T,
    ) -> Result<
        (
            watch::Receiver<crate::terminal_screen::ScreenRevision>,
            Option<watch::Receiver<bool>>,
            T,
        ),
        TrustedProcessError,
    > {
        self.process_work(move |_, state| {
            state
                .processes
                .entries
                .get(&id)
                .and_then(|entry| {
                    entry.visible_screen().map(|screen| {
                        let open = entry
                            .screen_open
                            .as_ref()
                            .map(|open| open.lock().unwrap_or_else(|p| p.into_inner()).clone());
                        (screen.changes(), open, guard)
                    })
                })
                .ok_or(TrustedProcessError::Unknown)
        })
        .await?
    }
    pub(crate) async fn search_terminal_owned<T: Send + 'static>(
        &self,
        request: cate_protocol::terminal_rpc::TerminalSearchRequest,
        complete: impl FnOnce(
            Result<cate_protocol::terminal_rpc::TerminalSearchReply, cate_protocol::RpcErrorCode>,
        ) -> T
        + Send
        + 'static,
    ) -> Result<T, TrustedProcessError> {
        self.process_work(move |inner, state| {
            use cate_protocol::RpcErrorCode as E;
            let result = if request.cursor.epoch != *inner._endpoint.epoch() {
                Err(E::Conflict)
            } else {
                state
                    .processes
                    .entries
                    .get(&TrustedProcessId(request.cursor.terminal))
                    .and_then(Entry::visible_screen)
                    .ok_or(E::Gone)
                    .and_then(|screen| screen.search_text(request))
            };
            Ok(complete(result))
        })
        .await?
    }
    pub(crate) async fn capture_terminal_text_owned<T: Send + 'static>(
        &self,
        request: cate_protocol::terminal_rpc::TerminalTextRequest,
        complete: impl FnOnce(Result<Vec<u8>, cate_protocol::RpcErrorCode>) -> T + Send + 'static,
    ) -> Result<T, TrustedProcessError> {
        self.process_work(move |inner, state| {
            use cate_protocol::RpcErrorCode as E;
            let result = if request.target.epoch() != inner._endpoint.epoch() {
                Err(E::Conflict)
            } else {
                state
                    .processes
                    .entries
                    .get(&TrustedProcessId(request.target.terminal()))
                    .and_then(Entry::visible_screen)
                    .ok_or(E::Gone)
                    .and_then(|screen| screen.selected_text(&request))
            };
            Ok(complete(result))
        })
        .await?
    }
    pub(crate) async fn terminal_frame_guarded<T: Send + 'static>(
        &self,
        id: TrustedProcessId,
        position: crate::terminal_screen::ScrollPosition,
        guard: T,
    ) -> Result<(cate_protocol::terminal_screen::Frame, Option<ExitStatus>, T), TrustedProcessError>
    {
        // The change that woke this reader was made by a worker that may still
        // be finishing.
        self.process_work_with_capacity(true, move |inner, state| {
            let entry = state
                .processes
                .entries
                .get(&id)
                .ok_or(TrustedProcessError::Unknown)?;
            let frame = entry
                .visible_screen()
                .ok_or(TrustedProcessError::Unknown)?
                .frame_for(inner._endpoint.epoch().clone(), id.0, position)
                .map_err(TrustedProcessError::Projection)?;
            Ok((
                frame,
                if entry.finished {
                    entry.status.exit
                } else {
                    None
                },
                guard,
            ))
        })
        .await?
    }
    /// What the viewer behind `tap` has to take, read in one step with the
    /// screen's revision. Without a tap, one is attached.
    pub(crate) async fn terminal_vt_guarded<T: Send + 'static>(
        &self,
        id: TrustedProcessId,
        tap: Option<Arc<VtTap>>,
        scrollback: u16,
        guard: T,
    ) -> Result<(VtRead, T), TrustedProcessError> {
        self.process_work_with_capacity(true, move |inner, state| {
            let entry = state
                .processes
                .entries
                .get_mut(&id)
                .ok_or(TrustedProcessError::Unknown)?;
            let exit = if entry.finished {
                entry.status.exit
            } else {
                None
            };
            let screen = entry
                .visible_screen_mut()
                .ok_or(TrustedProcessError::Unknown)?;
            let tap = tap.unwrap_or_else(|| screen.vt_attach(scrollback));
            let chunk = screen.vt_take(&tap);
            Ok((
                VtRead {
                    lost: chunk.is_some(),
                    chunk,
                    epoch: inner._endpoint.epoch().clone(),
                    revision: screen.revision(),
                    exit,
                    tap,
                },
                guard,
            ))
        })
        .await?
    }
    pub async fn terminal_frame(
        &self,
        id: TrustedProcessId,
    ) -> Result<cate_protocol::terminal_screen::Frame, TrustedProcessError> {
        self.process_work(move |inner, state| {
            state
                .processes
                .entries
                .get(&id)
                .and_then(Entry::visible_screen)
                .ok_or(TrustedProcessError::Unknown)?
                .frame(inner._endpoint.epoch().clone(), id.0)
                .map_err(TrustedProcessError::Projection)
        })
        .await?
    }
    /// Native backend projection retained for engine inspection.
    pub async fn terminal_snapshot(
        &self,
        id: TrustedProcessId,
    ) -> Result<TerminalSnapshot, TrustedProcessError> {
        self.process_work(move |_, state| {
            state
                .processes
                .entries
                .get(&id)
                .and_then(Entry::visible_screen)
                .map(TerminalScreen::snapshot)
                .ok_or(TrustedProcessError::Unknown)
        })
        .await?
    }
    /// Raw byte reads are unavailable for a managed screen: parsing owns output.
    pub async fn read_pty(&self, id: TrustedProcessId) -> Result<Vec<u8>, TrustedProcessError> {
        self.process_work(move |_, state| {
            if state
                .processes
                .entries
                .get(&id)
                .is_some_and(|entry| entry.screen.is_some())
            {
                return Err(TrustedProcessError::Unknown);
            }
            let pty = state
                .processes
                .entries
                .get_mut(&id)
                .and_then(|entry| entry.pty.as_mut())
                .ok_or(TrustedProcessError::Unknown)?;
            let mut bytes = vec![0; MAX_PTY_IO_BYTES];
            let count = pty.read(&mut bytes).map_err(TrustedProcessError::Io)?;
            bytes.truncate(count);
            Ok(bytes)
        })
        .await?
    }
    /// One bounded nonblocking write, reporting the actual accepted prefix.
    pub async fn write_pty(
        &self,
        id: TrustedProcessId,
        bytes: Vec<u8>,
    ) -> Result<usize, TrustedProcessError> {
        if bytes.len() > MAX_PTY_IO_BYTES {
            return Err(TrustedProcessError::Capacity);
        }
        self.process_work(move |_, state| {
            let entry = state
                .processes
                .entries
                .get_mut(&id)
                .ok_or(TrustedProcessError::Unknown)?;
            entry.write_input(&bytes)
        })
        .await?
    }
    /// Resizing is explicit; attaching or reading never changes dimensions.
    pub async fn resize_pty(
        &self,
        id: TrustedProcessId,
        size: NativePtySize,
    ) -> Result<(), TrustedProcessError> {
        self.process_work(move |_, state| {
            let entry = state
                .processes
                .entries
                .get_mut(&id)
                .ok_or(TrustedProcessError::Unknown)?;
            entry.resize(size)
        })
        .await?
    }
    pub async fn pty_size(
        &self,
        id: TrustedProcessId,
    ) -> Result<NativePtySize, TrustedProcessError> {
        self.process_work(move |_, state| {
            state
                .processes
                .entries
                .get(&id)
                .and_then(|entry| entry.pty.as_ref())
                .ok_or(TrustedProcessError::Unknown)?
                .size()
                .map_err(TrustedProcessError::Io)
        })
        .await?
    }
    pub async fn process_status(
        &self,
        id: TrustedProcessId,
    ) -> Result<TrustedProcessStatus, TrustedProcessError> {
        self.process_work(move |_, state| {
            state
                .processes
                .entries
                .get(&id)
                .map(|entry| entry.status)
                .ok_or(TrustedProcessError::Unknown)
        })
        .await?
    }
    /// Consume a reaped result; pending children cannot be forgotten.
    pub async fn take_process_exit(
        &self,
        id: TrustedProcessId,
    ) -> Result<Option<ExitStatus>, TrustedProcessError> {
        self.process_work(move |inner, state| {
            let entry = state
                .processes
                .entries
                .get(&id)
                .ok_or(TrustedProcessError::Unknown)?;
            if entry.child.is_some() || (entry.screen.is_some() && entry.pty.is_some()) {
                return Ok(None);
            }
            let exit = entry.status.exit;
            state.processes.entries.remove(&id);
            inner.process_activity_changed(state);
            Ok(exit)
        })
        .await?
    }
    pub async fn stop_process(
        &self,
        id: TrustedProcessId,
    ) -> Result<TrustedProcessStatus, TrustedProcessError> {
        self.process_work(move |inner, state| {
            let entry = state
                .processes
                .entries
                .get_mut(&id)
                .ok_or(TrustedProcessError::Unknown)?;
            let stopped = entry.stop();
            let status = entry.status;
            inner.process_activity_changed(state);
            stopped.map_err(TrustedProcessError::Io)?;
            Ok(status)
        })
        .await?
    }
    pub async fn reap_processes(&self) -> Result<(), TrustError> {
        let handle = self.clone();
        self.process_work(move |inner, state| {
            // Acquire prior lease drops before scanning; later drops stay flagged.
            let _ = inner.cleanup_requested.swap(false, Ordering::AcqRel);
            let allowed = {
                let current = inner.changed.borrow();
                current.trusted && current.health == TrustHealth::Ready
            };
            let result = if allowed {
                state.processes.reap(inner._endpoint.paths().directory())
            } else {
                state.processes.stop_all()
            };
            state
                .processes
                .observe_outside_agents(inner._endpoint.paths().directory());
            let now = Instant::now();
            for entry in state.processes.entries.values_mut() {
                if let (Some(agent), Some(screen)) = (&mut entry.agent, &entry.screen) {
                    agent.boot.observe_input(screen.reads_input(), now);
                }
            }
            if allowed
                && result.is_ok()
                && state.processes.entries.values().any(|entry| {
                    entry.agent.as_ref().is_some_and(|agent| {
                        agent.confirm_interrupt.is_some()
                            || agent.prompts.retains(agent.can_receive_prompt())
                            || agent.wants_interrupt()
                            || agent
                                .transcript
                                .as_ref()
                                .is_some_and(conversation::Transcript::needs_drive)
                    })
                })
                && inner.process_admission.load(Ordering::Acquire)
            {
                let current = inner.verify(state)?;
                if current.trusted
                    && current.health == TrustHealth::Ready
                    && inner.verify_process_root(state).is_ok()
                {
                    for entry in state.processes.entries.values_mut() {
                        if entry.drive_transcript() {
                            if let Some(agent) = &entry.agent
                                && !agent.activity.in_turn()
                            {
                                inner.edit_captures.end(|source| *source == agent.session);
                            }
                            inner.agent_changes.send_replace(());
                        }
                        entry.drive_interrupt();
                        entry.drive_send_now();
                        entry.drive_agent_prompt();
                    }
                }
            }
            let half_typed = state.processes.entries.values().any(|entry| {
                entry
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.prompts.half_typed())
            });
            inner
                .typing_long_prompt
                .store(half_typed, Ordering::Release);
            if allowed && result.is_ok() {
                handle.ask_hook_trust(state);
                handle.look_at_workers(state);
                for entry in state.processes.entries.values_mut() {
                    if entry.settle_killed(now) {
                        inner.agent_changes.send_replace(());
                    }
                }
                // An agent can come to take a prompt without a status change.
                for agent in state
                    .processes
                    .entries
                    .values_mut()
                    .filter_map(|entry| entry.agent.as_mut())
                {
                    let receivable = (agent.can_receive_prompt(), agent.hooks_issue());
                    if std::mem::replace(&mut agent.receivable, receivable) != receivable {
                        inner.agent_changes.send_replace(());
                    }
                }
            }
            inner.process_activity_changed(state);
            result.map_err(|_| {
                inner.block();
                TrustError::Work
            })
        })
        .await?
    }
    pub(crate) async fn drive_processes(&self) -> Result<(), TrustError> {
        let mut activity = self.process_activity();
        let needs_reap =
            |active| active != 0 || self.inner.cleanup_requested.load(Ordering::Acquire);
        loop {
            let active = *activity.borrow_and_update();
            if needs_reap(active) {
                // A terminal takes about a kilobyte at once.
                let typing = self.inner.typing_long_prompt.load(Ordering::Acquire);
                let pause = if typing { 5 } else { 100 };
                tokio::time::sleep(std::time::Duration::from_millis(pause)).await;
            } else {
                activity.changed().await.map_err(|_| TrustError::Stopped)?;
            }
            if !needs_reap(*activity.borrow()) {
                continue;
            }
            match self.reap_processes().await {
                Err(TrustError::Capacity) => {}
                result => result?,
            }
        }
    }
    pub(crate) fn freeze_process_admission(&self, quiet: Quiet) -> Result<Freeze, TrustError> {
        let state = match self.inner.state.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(Freeze::LockHeld),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(TrustError::Storage),
        };
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TrustError::Stopped);
        }
        (state.processes.entries.values()).for_each(|entry| entry.prompt.forget());
        let running = match quiet {
            Quiet::Any => false,
            Quiet::NamedWork => {
                let lifetime = state.processes.lifetime();
                lifetime.agent_active || lifetime.command_active
            }
            Quiet::Retaining => state.processes.lifetime().retains(true),
            Quiet::Processes => state.processes.active() != 0,
        };
        if running {
            return Ok(Freeze::Refused);
        }
        self.inner.process_admission.store(false, Ordering::Release);
        Ok(Freeze::Frozen)
    }
    pub(crate) fn resume_process_admission(&self) {
        if self.inner.accepting.load(Ordering::Acquire) {
            self.inner.process_admission.store(true, Ordering::Release);
        }
    }
    /// Work for a request. It waits in the bounded line while the worker is
    /// busy, so nothing a person or an agent asks for fails for that alone.
    pub(super) async fn process_work<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, &mut State) -> T + Send + 'static,
    ) -> Result<T, TrustError> {
        self.process_work_with_capacity(true, work).await
    }

    /// Work for one `cate` command. Nobody repeats a command by itself, so it
    /// waits in the bounded line instead of failing while the worker is busy.
    pub(super) async fn caller_work<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, &mut State) -> T + Send + 'static,
    ) -> Result<T, TrustError> {
        self.process_work_with_capacity(true, work).await
    }

    /// Work of a driver that watches the processes. It takes the state and
    /// not the worker, which refuses a request while it is busy.
    pub(super) async fn driver_work<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, &mut State) -> T + Send + 'static,
    ) -> Result<T, TrustError> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = inner.state.lock().map_err(|_| {
                inner.block();
                TrustError::Storage
            })?;
            if !inner.accepting.load(Ordering::Acquire) {
                return Err(TrustError::Stopped);
            }
            Ok(work(&inner, &mut state))
        })
        .await
        .map_err(|_| {
            self.inner.block();
            TrustError::Work
        })?
    }

    pub(super) async fn process_work_with_capacity<T: Send + 'static>(
        &self,
        wait: bool,
        work: impl FnOnce(&Inner, &mut State) -> T + Send + 'static,
    ) -> Result<T, TrustError> {
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TrustError::Stopped);
        }
        let permit = if wait {
            self.worker().await?
        } else {
            let workers = self.inner.workers.clone();
            workers
                .try_acquire_owned()
                .map_err(|_| TrustError::Capacity)?
        };
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TrustError::Stopped);
        }
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if !inner.accepting.load(Ordering::Acquire) {
                return Err(TrustError::Stopped);
            }
            let mut state = inner.state.lock().map_err(|_| {
                inner.block();
                TrustError::Storage
            })?;
            if !inner.accepting.load(Ordering::Acquire) {
                return Err(TrustError::Stopped);
            }
            Ok(work(&inner, &mut state))
        })
        .await
        .map_err(|_| {
            self.inner.block();
            TrustError::Work
        })?
    }
}
