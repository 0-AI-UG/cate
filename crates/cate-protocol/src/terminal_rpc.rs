use crate::{
    screen_rpc::ScreenExit,
    terminal_screen::{Cursor, Size},
};
use cate_model::EpochId;
use serde::{Deserialize, Serialize};

pub const MAX_SHELL_CANDIDATES: usize = 16;
pub const MAX_TERMINALS: usize = 8;
pub const MAX_INPUT_BYTES: usize = 16 * 1024;
pub const MIN_WORKSPACE_SCROLLBACK: u16 = 100;
pub const MAX_WORKSPACE_SCROLLBACK: u16 = 10_000;
crate::rpc::methods! {
    include [];
    Scrollback, SCROLLBACK, "terminal.scrollback", () => ScrollbackSnapshot, Workspace, 1000;
    SetScrollback, SET_SCROLLBACK, "terminal.setScrollback", ScrollbackChange => ScrollbackSnapshot, Workspace, 5000;
    List, LIST, "terminal.list", () => TerminalCatalog, Workspace, 5000;
    Control, CONTROL, "terminal.control", TerminalCommand => TerminalAck, Workspace, 5000;
    Search, SEARCH, "terminal.search", TerminalSearchRequest => TerminalSearchReply, Workspace, 5000;
    CopyText, COPY_TEXT, "terminal.text.copy", TerminalTextRequest => TerminalTextReply, Workspace, 5000;
    ReleaseText, RELEASE_TEXT, "terminal.text.release", crate::BulkHandle => bool, Workspace, 1000;
    Sessions, SESSIONS, "terminal.sessions", () => SessionCatalog, Workspace, 5000;
    Launch, LAUNCH, "terminal.launch", LaunchRequest => LaunchReply, Workspace, 10000;
    LoginStatus, LOGIN_STATUS, "terminal.login.status", () => LoginCaptureState, Workspace, 5000;
    CaptureLogin, CAPTURE_LOGIN, "terminal.login.capture", LoginCaptureCommand => LoginCaptureSummary, Workspace, 5000;
    ShellProfile, SHELL_PROFILE, "terminal.shellProfile", () => ShellProfileState, Workspace, 5000;
    ContinueShell, CONTINUE_SHELL, "terminal.continue", ContinueShellRequest => ContinueShellReply, Workspace, 10000;
    Shell, SHELL, "terminal.shell", ShellLaunchRequest => ShellLaunchReply, Workspace, 10000;
    AgentProviders, AGENT_PROVIDERS, "agent.providers", () => Vec<cate_model::AgentProvider>, Workspace, 1000;
    AgentSetups, AGENT_SETUPS, "agent.setup", () => Vec<AgentSetup>, Workspace, 30000;
    AgentLimitsProbe, AGENT_LIMITS, "agent.limits", () => Vec<AgentLimits>, Workspace, 45000;
    LaunchAgent, LAUNCH_AGENT, "agent.launch", AgentLaunchRequest => LaunchReply, Workspace, 10000;
    ResumeAgent, RESUME_AGENT, "agent.resume", ResumeAgentRequest => ResumeAgentReply, Workspace, 10000;
    Stop, STOP, "terminal.stop", StopRequest => StopReply, Workspace, 5000;
    ResolveLink, RESOLVE_LINK, "terminal.resolveLink", TerminalLinkRequest => TerminalLinkReply, Workspace, 5000;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScrollbackSnapshot {
    pub epoch: EpochId,
    pub revision: u64,
    pub lines: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScrollbackChange {
    pub epoch: EpochId,
    pub expected_revision: u64,
    pub lines: Option<u16>,
}

pub fn valid_workspace_scrollback(lines: Option<u16>) -> bool {
    lines.is_none_or(|lines| (MIN_WORKSPACE_SCROLLBACK..=MAX_WORKSPACE_SCROLLBACK).contains(&lines))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalInfo {
    pub cursor: Cursor,
    pub size: Size,
    pub blocked: bool,
    pub exit: Option<ScreenExit>,
    /// A program a shell runs in the foreground of this PTY (its own
    /// process group), absent at the prompt and once the terminal exits.
    #[serde(default)]
    pub foreground: Option<ForegroundProgram>,
    /// The latest clipboard text a program set with OSC 52. Clients that
    /// write the system clipboard copy each new sequence they observe.
    #[serde(default)]
    pub clipboard: Option<TerminalClipboard>,
    /// Listening TCP ports anywhere in the terminal's process tree,
    /// ascending; empty once the terminal exits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}
pub const MAX_PROGRAM_NAME_BYTES: usize = 64;
pub const MAX_TERMINAL_PORTS: usize = 32;
pub const MAX_LINK_PATH_BYTES: usize = 4096;
/// A file path as a terminal's output shows it, resolved by the runtime
/// against the terminal shell's working directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalLinkRequest {
    pub epoch: EpochId,
    pub terminal: u64,
    pub path: String,
}
impl TerminalLinkRequest {
    pub fn valid(&self) -> bool {
        self.terminal != 0
            && !self.path.is_empty()
            && self.path.len() <= MAX_LINK_PATH_BYTES
            && !self.path.chars().any(char::is_control)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalLinkReply {
    pub epoch: EpochId,
    pub terminal: u64,
    /// The file the path names, relative to the workspace or to `checkout`;
    /// absent when it names no regular file inside either.
    pub file: Option<crate::file_rpc::FilePath>,
    /// The workspace's linked Git worktree holding `file`.
    pub checkout: Option<crate::repository_rpc::WorktreeRepositorySelection>,
}
impl TerminalLinkReply {
    pub fn matches(&self, request: &TerminalLinkRequest) -> bool {
        self.epoch == request.epoch
            && self.terminal == request.terminal
            && self
                .file
                .as_ref()
                .is_none_or(|file| file.within_limit() && file.is_relative_file())
            && (self.checkout.is_none() || self.file.is_some())
            && crate::repository_rpc::valid_repository_checkout(self.checkout.as_ref())
    }
}
pub const MAX_CLIPBOARD_BYTES: usize = 16 * 1024;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalClipboard {
    /// Counts the terminal's clipboard writes from 1.
    pub sequence: u64,
    pub text: String,
}
impl TerminalClipboard {
    pub fn valid(&self) -> bool {
        self.sequence != 0 && !self.text.is_empty() && self.text.len() <= MAX_CLIPBOARD_BYTES
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundProgram {
    /// The program's executable name; absent until the runtime has read it.
    pub name: Option<String>,
}
impl ForegroundProgram {
    pub fn valid(&self) -> bool {
        self.name.as_ref().is_none_or(|name| {
            !name.is_empty()
                && name.len() <= MAX_PROGRAM_NAME_BYTES
                && !name.chars().any(char::is_control)
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalCatalog {
    pub epoch: EpochId,
    pub terminals: Vec<TerminalInfo>,
}
impl TerminalCatalog {
    pub fn valid(&self) -> bool {
        self.terminals.len() <= MAX_TERMINALS
            && self.terminals.iter().all(|t| {
                t.cursor.epoch == self.epoch
                    && t.cursor.terminal != 0
                    && t.cursor.viewport == 0
                    && t.size.cells().is_some()
                    && t.exit.is_none_or(ScreenExit::valid)
                    && t.foreground
                        .as_ref()
                        .is_none_or(|program| t.exit.is_none() && program.valid())
                    && t.clipboard.as_ref().is_none_or(TerminalClipboard::valid)
                    && t.ports.len() <= MAX_TERMINAL_PORTS
                    && (t.ports.is_empty() || t.exit.is_none())
                    && t.ports.first().is_none_or(|port| *port != 0)
                    && t.ports.windows(2).all(|w| w[0] < w[1])
            })
            && self
                .terminals
                .windows(2)
                .all(|w| w[0].cursor.terminal < w[1].cursor.terminal)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TerminalAction {
    Input {
        bytes: Vec<u8>,
    },
    Resize {
        size: Size,
    },
    /// Replace the colors a live screen answers OSC color queries with.
    SetPalette {
        palette: LaunchPalette,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalCommand {
    pub epoch: EpochId,
    pub sequence: u64,
    pub terminal: u64,
    pub action: TerminalAction,
}
impl TerminalCommand {
    pub fn valid(&self) -> bool {
        self.sequence != 0
            && self.terminal != 0
            && match &self.action {
                TerminalAction::Input { bytes } => {
                    !bytes.is_empty() && bytes.len() <= MAX_INPUT_BYTES
                }
                TerminalAction::Resize { size } => size.cells().is_some(),
                TerminalAction::SetPalette { .. } => true,
            }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalRejection {
    InvalidSize,
    Untrusted,
    Gone,
    Internal,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TerminalOutcome {
    Input { accepted: u32 },
    Resized,
    PaletteSet,
    Rejected { reason: TerminalRejection },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalAck {
    pub epoch: EpochId,
    pub sequence: u64,
    pub terminal: u64,
    pub outcome: TerminalOutcome,
}
impl TerminalAck {
    pub fn matches(&self, command: &TerminalCommand) -> bool {
        command.valid()
            && self.epoch == command.epoch
            && self.sequence == command.sequence
            && self.terminal == command.terminal
            && match (&self.outcome, &command.action) {
                (TerminalOutcome::Input { accepted }, TerminalAction::Input { bytes }) => {
                    u64::from(*accepted) <= bytes.len() as u64
                }
                (TerminalOutcome::Resized, TerminalAction::Resize { .. })
                | (TerminalOutcome::PaletteSet, TerminalAction::SetPalette { .. })
                | (TerminalOutcome::Rejected { .. }, _) => true,
                _ => false,
            }
    }
}

pub const MAX_SESSIONS: usize = 64;
pub const MAX_LAUNCH_BYTES: usize = 64 * 1024;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionId {
    pub epoch: EpochId,
    pub panel: cate_model::PanelId,
    pub generation: u64,
}
impl SessionId {
    pub fn valid(&self) -> bool {
        self.generation != 0
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionState {
    Idle,
    Starting,
    Continuing,
    Running,
    Stopping,
    Stopped,
    Exited,
    Unsupported,
    Unavailable,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionInfo {
    pub id: SessionId,
    pub state: SessionState,
    pub terminal: Option<u64>,
    pub launch_operation: u64,
    pub stop_operation: u64,
    pub continue_operation: u64,
    pub can_continue: bool,
    #[serde(default)]
    pub can_resume_agent: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCatalog {
    pub epoch: EpochId,
    pub sessions: Vec<SessionInfo>,
}
impl SessionCatalog {
    pub fn valid(&self) -> bool {
        let mut terminals = std::collections::BTreeSet::new();
        self.sessions.len() <= MAX_SESSIONS
            && self.sessions.iter().all(|s| {
                s.id.valid()
                    && s.id.epoch == self.epoch
                    && s.terminal.is_none_or(|t| t != 0 && terminals.insert(t))
                    && (!(s.can_continue || s.can_resume_agent) || s.state == SessionState::Exited)
                    && match s.state {
                        SessionState::Idle
                        | SessionState::Starting
                        | SessionState::Stopped
                        | SessionState::Unsupported => s.terminal.is_none(),
                        SessionState::Continuing
                        | SessionState::Running
                        | SessionState::Exited
                        | SessionState::Unavailable => s.terminal.is_some(),
                        SessionState::Stopping => true,
                    }
            })
            && self
                .sessions
                .windows(2)
                .all(|w| w[0].id.panel < w[1].id.panel)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchPalette {
    pub ansi: [[u8; 3]; 16],
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub cursor: [u8; 3],
}

pub fn valid_launch_viewport(size: Size, history_lines: u16) -> bool {
    size.cells().is_some()
        && history_lines <= 4096
        && (usize::from(size.rows) + usize::from(history_lines)) * usize::from(size.cols) <= 65536
}

/// Validate explicit launch data before binding a session or operation.
pub fn valid_launch_command(
    program: &crate::file_rpc::FilePath,
    args: &[String],
    environment: &std::collections::BTreeMap<String, String>,
) -> bool {
    let path_ok = program.within_limit()
        && match program {
            crate::file_rpc::FilePath::Utf8(p) => !p.contains('\0'),
            crate::file_rpc::FilePath::UnixBytes(p) => !p.contains(&0),
            crate::file_rpc::FilePath::WindowsUtf16(p) => !p.contains(&0),
        };
    path_ok
        && args.len() <= 256
        && environment.len() <= 128
        && args.iter().all(|a| !a.contains('\0'))
        && environment.iter().all(|(k, v)| {
            !k.is_empty()
                && !k.contains(['\0', '='])
                && !v.contains('\0')
                && !matches!(k.as_str(), "CATE_SOCKET" | "CATE_TOKEN")
        })
        && args
            .iter()
            .map(String::len)
            .chain(environment.iter().map(|(k, v)| k.len() + v.len()))
            .try_fold(0usize, usize::checked_add)
            .is_some_and(|n| n <= MAX_LAUNCH_BYTES)
}

/// Explicit command data only; never inherits the service process environment.
/// Deliberately omits Debug to avoid dumping arguments/environment in diagnostics.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchRequest {
    pub session: SessionId,
    pub operation: u64,
    pub program: crate::file_rpc::FilePath,
    pub args: Vec<String>,
    pub environment: std::collections::BTreeMap<String, String>,
    pub size: Size,
    pub history_lines: u16,
    pub palette: LaunchPalette,
}
impl LaunchRequest {
    pub fn valid(&self) -> bool {
        self.session.valid()
            && self.operation != 0
            && valid_launch_viewport(self.size, self.history_lines)
            && valid_launch_command(&self.program, &self.args, &self.environment)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchRejection {
    Stale,
    Untrusted,
    Capacity,
    InvalidCommand,
    Gone,
    Internal,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LaunchOutcome {
    Started { terminal: u64 },
    Rejected { reason: LaunchRejection },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchReply {
    pub session: SessionId,
    pub operation: u64,
    pub outcome: LaunchOutcome,
}
impl LaunchReply {
    pub fn matches(&self, request: &LaunchRequest) -> bool {
        request.valid()
            && self.session == request.session
            && self.operation == request.operation
            && match self.outcome {
                LaunchOutcome::Started { terminal } => terminal != 0,
                LaunchOutcome::Rejected { .. } => true,
            }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopRequest {
    pub session: SessionId,
    pub operation: u64,
    pub discard: bool,
}
impl StopRequest {
    pub fn valid(&self) -> bool {
        self.session.valid() && self.operation != 0
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum StopOutcome {
    Pending,
    NoProcess,
    DiscardRequired,
    Stopped { terminal: u64, exit: ScreenExit },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopReply {
    pub session: SessionId,
    pub operation: u64,
    pub outcome: StopOutcome,
}
impl StopReply {
    pub fn matches(&self, request: &StopRequest) -> bool {
        request.valid()
            && self.session == request.session
            && self.operation == request.operation
            && match self.outcome {
                StopOutcome::Stopped { terminal, exit } => terminal != 0 && exit.valid(),
                _ => true,
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShellRejection {
    InvalidPath,
    Disallowed,
    Missing,
    NotExecutable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ShellSource {
    Preferred,
    Fallback { index: u8 },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellResolution {
    pub program: crate::file_rpc::FilePath,
    pub source: ShellSource,
    pub preferred_rejection: Option<ShellRejection>,
}
impl ShellResolution {
    pub fn valid(&self) -> bool {
        let path = match &self.program {
            crate::file_rpc::FilePath::Utf8(s) => Some(s.as_str()),
            crate::file_rpc::FilePath::UnixBytes(b) => std::str::from_utf8(b).ok(),
            crate::file_rpc::FilePath::WindowsUtf16(_) => None,
        };
        path.is_some_and(|p| {
            p.starts_with('/')
                && p.len() <= 4096
                && !p.contains('\0')
                && !p.split('/').any(|s| s == "..")
                && p.rsplit('/')
                    .next()
                    .is_some_and(|n| matches!(n, "bash" | "zsh" | "sh" | "fish" | "dash" | "ksh"))
        }) && match self.source {
            ShellSource::Preferred => self.preferred_rejection.is_none(),
            ShellSource::Fallback { index } => usize::from(index) < MAX_SHELL_CANDIDATES,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellProfileState {
    pub epoch: EpochId,
    pub resolution: Option<ShellResolution>,
}
impl ShellProfileState {
    pub fn valid(&self) -> bool {
        self.resolution.as_ref().is_none_or(ShellResolution::valid)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellLaunchRequest {
    pub session: SessionId,
    pub operation: u64,
    pub size: Size,
    pub history_lines: u16,
    pub palette: LaunchPalette,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentLaunchRequest {
    pub provider: cate_model::AgentProvider,
    pub prompt: Option<String>,
    pub terminal: ShellLaunchRequest,
    /// Run the provider's install or sign-in command instead of the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<AgentSetupAction>,
}

impl AgentLaunchRequest {
    pub fn valid(&self) -> bool {
        self.terminal.valid()
            && (self.setup.is_none() || self.prompt.is_none())
            && self.prompt.as_ref().is_none_or(|prompt| {
                prompt.len() <= MAX_LAUNCH_BYTES
                    && !prompt.trim().is_empty()
                    && !prompt.contains('\0')
            })
    }
}
impl ShellLaunchRequest {
    pub fn valid(&self) -> bool {
        self.session.valid()
            && self.operation != 0
            && valid_launch_viewport(self.size, self.history_lines)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellLaunchReply {
    pub resolution: ShellResolution,
    pub launch: LaunchReply,
    pub login_capture: Option<LoginCaptureSummary>,
}
impl ShellLaunchReply {
    pub fn matches(&self, request: &ShellLaunchRequest) -> bool {
        request.valid()
            && self.login_capture.as_ref().is_none_or(|s| {
                s.valid()
                    && s.epoch == request.session.epoch
                    && s.outcome != LoginCaptureOutcome::Pending
            })
            && self.resolution.valid()
            && self.launch.session == request.session
            && self.launch.operation == request.operation
            && match self.launch.outcome {
                LaunchOutcome::Started { terminal } => terminal != 0,
                LaunchOutcome::Rejected { .. } => true,
            }
    }
}

mod login;
pub use login::*;

mod text;
pub use text::*;

mod search;
pub use search::*;

mod continuation;
pub use continuation::*;

mod agent_setup;
pub use agent_setup::*;

mod agent_limits;
pub use agent_limits::*;

#[cfg(test)]
mod link_tests {
    use super::*;
    use crate::{file_rpc::FilePath, repository_rpc::WorktreeRepositorySelection};

    #[test]
    fn a_worktree_link_reply_names_a_file_and_a_valid_checkout() {
        let request = TerminalLinkRequest {
            epoch: EpochId::new("links").unwrap(),
            terminal: 1,
            path: "src/main.rs".into(),
        };
        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("feature".into()),
            observation: "a".repeat(64),
        };
        let reply =
            |file: Option<&str>, checkout: Option<WorktreeRepositorySelection>| TerminalLinkReply {
                epoch: request.epoch.clone(),
                terminal: 1,
                file: file.map(|file| FilePath::Utf8(file.into())),
                checkout,
            };
        assert!(reply(Some("src/main.rs"), None).matches(&request));
        assert!(reply(Some("src/main.rs"), Some(checkout.clone())).matches(&request));
        assert!(reply(None, None).matches(&request));
        assert!(!reply(None, Some(checkout.clone())).matches(&request));
        let stale = WorktreeRepositorySelection {
            observation: "short".into(),
            ..checkout
        };
        assert!(!reply(Some("src/main.rs"), Some(stale)).matches(&request));
    }
}
