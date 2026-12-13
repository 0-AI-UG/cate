use crate::{
    MethodSpec, RpcMethod,
    cli_rpc::{ApiAccess, ApiOptIn},
    terminal_rpc::SessionId,
};
use cate_model::{EpochId, PanelId, PanelKind};
use serde::{Deserialize, Serialize};
pub const MAX_PANELS: u16 = 128;
pub const DEFAULT_LIMIT: u16 = 64;
/// The message of a refusal that gives no further reason.
pub const UNAVAILABLE_MESSAGE: &str = "API operation unavailable";
mod agent;
pub use agent::*;
mod browser;
pub use browser::*;
mod commands;
pub use commands::*;
mod editor;
pub use editor::*;
mod panel;
pub use panel::*;
mod targeting;
pub use targeting::*;
mod terminal;
pub use terminal::*;
crate::rpc::methods! {
    include [Version: crate::api::Version];
    Panels, PANELS, "api.panels", PanelsRequest => PanelsReply, ExternalApi, 5000;
    Panel, PANEL, "api.panel", PanelRequest => PanelReply, ExternalApi, 5000;
    CreatePanel, CREATE_PANEL, "api.panel.create", PanelCreateRequest => PanelCreated, ExternalApi, 5000;
    ClosePanel, CLOSE_PANEL, "api.panel.close", PanelCloseRequest => PanelsClosed, ExternalApi, 10000;
    RenamePanel, RENAME_PANEL, "api.panel.title", PanelTitleRequest => PanelTitled, ExternalApi, 5000;
    Target, TARGET, "api.target", () => TargetState, ExternalApi, 5000;
    ChangeTarget, CHANGE_TARGET, "api.target.change", TargetChange => TargetChanged, ExternalApi, 5000;
    PrepareTerminal, PREPARE_TERMINAL, "api.terminal.prepare", TerminalResolve => SessionPreparation, ExternalApi, 5000;
    LoginStatus, LOGIN_STATUS, "api.terminal.login.status", () => crate::terminal_rpc::LoginCaptureState, ExternalApi, 5000;
    CaptureLogin, CAPTURE_LOGIN, "api.terminal.login.capture", crate::terminal_rpc::LoginCaptureCommand => crate::terminal_rpc::LoginCaptureSummary, ExternalApi, 5000;
    ShellProfile, SHELL_PROFILE, "api.terminal.shell.profile", () => crate::terminal_rpc::ShellProfileState, ExternalApi, 5000;
    ContinueShell, CONTINUE_SHELL, "api.terminal.continue", crate::terminal_rpc::ContinueShellRequest => crate::terminal_rpc::ContinueShellReply, ExternalApi, 10000;
    LaunchShell, LAUNCH_SHELL, "api.terminal.shell", crate::terminal_rpc::ShellLaunchRequest => crate::terminal_rpc::ShellLaunchReply, ExternalApi, 10000;
    LaunchTerminal, LAUNCH_TERMINAL, "api.terminal.launch", crate::terminal_rpc::LaunchRequest => crate::terminal_rpc::LaunchReply, ExternalApi, 10000;
    StopTerminal, STOP_TERMINAL, "api.terminal.stop", crate::terminal_rpc::StopRequest => crate::terminal_rpc::StopReply, ExternalApi, 5000;
    InspectTerminal, INSPECT_TERMINAL, "api.terminal.inspect", TerminalResolve => TerminalInspection, ExternalApi, 5000;
    ReadTerminal, READ_TERMINAL, "api.terminal.read", TerminalReadRequest => TerminalReadReply, ExternalApi, 5000;
    OpenEditorFile, OPEN_EDITOR_FILE, "api.editor.open", EditorOpenRequest => EditorOpened, ExternalApi, 5000;
    ActiveEditor, ACTIVE_EDITOR, "api.editor.active", EditorActiveRequest => EditorActive, ExternalApi, 5000;
    TerminalCursor, TERMINAL_CURSOR, "api.terminal.cursor", () => ControlCursor, ExternalApi, 5000;
    ControlTerminal, CONTROL_TERMINAL, "api.terminal.control", ControlRequest => ControlReply, ExternalApi, 5000;
    ListAgents, LIST_AGENTS, "api.agent.list", () => Vec<AgentRun>, ExternalApi, 5000;
    ReadAgentConversation, READ_AGENT_CONVERSATION, "api.agent.read", AgentPromptTarget => crate::agent_rpc::ConversationPage, ExternalApi, 5000;
    WaitForAgents, WAIT_FOR_AGENTS, "api.agent.wait", AgentWaitRequest => AgentWaitReply, ExternalApi, 65000;
    SendAgentPrompt, SEND_AGENT_PROMPT, "api.agent.send", AgentPromptSend => AgentPromptReceipt, ExternalApi, 5000;
    ListAgentPrompts, LIST_AGENT_PROMPTS, "api.agent.prompts", AgentPromptTarget => AgentPromptList, ExternalApi, 5000;
    WithdrawAgentPrompt, WITHDRAW_AGENT_PROMPT, "api.agent.withdraw", AgentPromptWithdraw => AgentPromptEntry, ExternalApi, 5000;
    InterruptAgent, INTERRUPT_AGENT, "api.agent.interrupt", AgentPromptTarget => (), ExternalApi, 5000;
    StartAgent, START_AGENT, "api.agent.start", AgentStartRequest => AgentStarted, ExternalApi, 90000;
    ListAgentTypes, LIST_AGENT_TYPES, "api.agent.types", () => Vec<AgentType>, ExternalApi, 90000;
    ReportAgentHook, REPORT_AGENT_HOOK, "api.agent.hook", AgentHookReport => AgentHookReply, ExternalApi, 5000;
    BrowserTabs, BROWSER_TABS, "api.browser.tabs", BrowserTabsRequest => BrowserTabsReply, ExternalApi, 5000;
    BrowserEdit, BROWSER_EDIT, "api.browser.edit", BrowserEditRequest => BrowserEditReply, ExternalApi, 5000;
    ResizePanel, RESIZE_PANEL, "api.browser.resize", BrowserResizeRequest => BrowserResized, ExternalApi, 5000;
    BrowserDrive, BROWSER_DRIVE, "api.browser.drive", BrowserDriveRequest => BrowserDriveReply, ExternalApi, 15000;
}
/// The payload field in which Cate's CLI names the provider of a hook from an
/// agent no launch named, one the person started in a shell.
pub const HOOK_PROVIDER_FIELD: &str = "cateProvider";
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHookReport {
    pub payload: serde_json::Map<String, serde_json::Value>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHookReply {
    pub prompt_context: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelsRequest {
    pub after: Option<PanelId>,
    pub limit: u16,
}
impl PanelsRequest {
    pub fn valid(&self) -> bool {
        self.limit > 0 && self.limit <= MAX_PANELS
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiPanel {
    pub id: PanelId,
    pub kind: PanelKind,
    pub title: String,
}
/// A panel as `cate panel list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelRow {
    pub id: PanelId,
    pub kind: PanelKind,
    pub title: String,
    /// The panel the workspace's most recently active client has in focus.
    pub focused: bool,
    pub worktree: Option<cate_model::WorktreeId>,
    /// The file an editor shows.
    pub file: Option<String>,
    /// The address of a browser's active tab.
    pub url: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelsReply {
    pub caller: SessionId,
    pub epoch: EpochId,
    pub sequence: u64,
    pub panels: Vec<PanelRow>,
    pub next: Option<PanelId>,
}
impl PanelsReply {
    pub fn matches(&self, request: &PanelsRequest) -> bool {
        request.valid()
            && self.caller.valid()
            && self.caller.epoch == self.epoch
            && self.panels.len() <= usize::from(request.limit)
            && self
                .panels
                .iter()
                .all(|p| p.title.len() <= 4096 && request.after.as_ref().is_none_or(|a| p.id > *a))
            && self.panels.windows(2).all(|w| w[0].id < w[1].id)
            && self.next.as_ref().is_none_or(|next| {
                self.panels.len() == usize::from(request.limit)
                    && self.panels.last().is_some_and(|p| &p.id == next)
            })
    }
}
