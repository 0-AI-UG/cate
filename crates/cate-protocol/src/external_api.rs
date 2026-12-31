use crate::{
    MethodSpec, RpcMethod,
    cli_rpc::{ApiAccess, ApiOptIn},
    terminal_rpc::SessionId,
};
use cate_model::{EpochId, PanelId, PanelKind};
use serde::{Deserialize, Serialize};
pub const MAX_PANELS: u16 = 128;
pub const DEFAULT_LIMIT: u16 = 64;
pub const TARGET_ARG: &str = "panel";
/// The message of a refusal that gives no further reason.
pub const UNAVAILABLE_MESSAGE: &str = "API operation unavailable";
mod agent;
pub use agent::*;
mod browser;
pub use browser::*;
mod canvas;
pub use canvas::*;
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
    ListNotes, LIST_NOTES, "api.canvas.note.list", () => Vec<NoteRow>, ExternalApi, 5000;
    AddNote, ADD_NOTE, "api.canvas.note.add", NoteAddRequest => NoteNamed, ExternalApi, 5000;
    EditNote, EDIT_NOTE, "api.canvas.note.edit", NoteEditRequest => NoteNamed, ExternalApi, 5000;
    RemoveNote, REMOVE_NOTE, "api.canvas.note.remove", NoteRemoveRequest => NoteNamed, ExternalApi, 5000;
    ListCanvasSkills, LIST_CANVAS_SKILLS, "api.canvas.skill.list", () => Vec<CanvasSkillRow>, ExternalApi, 5000;
    AddCanvasSkill, ADD_CANVAS_SKILL, "api.canvas.skill.add", CanvasSkillAddRequest => CanvasSkillNamed, ExternalApi, 5000;
    RemoveCanvasSkill, REMOVE_CANVAS_SKILL, "api.canvas.skill.remove", CanvasSkillRemoveRequest => CanvasSkillNamed, ExternalApi, 5000;
    ListAreas, LIST_AREAS, "api.canvas.area.list", () => Vec<AreaRow>, ExternalApi, 5000;
    SendNotification, SEND_NOTIFICATION, "api.notification.send", NotificationSend => (), ExternalApi, 5000;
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
    BrowserTabs, BROWSER_TABS, "api.browser.tabs", BrowserTabsRequest => BrowserTabsReply, ExternalApi, 5000;
    BrowserEdit, BROWSER_EDIT, "api.browser.edit", BrowserEditRequest => BrowserEditReply, ExternalApi, 5000;
    BrowserDrive, BROWSER_DRIVE, "api.browser.drive", BrowserDriveRequest => BrowserDriveReply, ExternalApi, 15000;
    StoreOutput, STORE_OUTPUT, "api.file.store", StoreOutputRequest => StoredOutput, ExternalApi, 15000;
}
/// The most of a sent message's text and title a request carries.
pub const MAX_NOTIFICATION_TEXT_BYTES: usize = 16 * 1024;
/// `cate notify`: a message somebody sends the person on purpose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationSend {
    pub text: String,
    /// Default: the title of the calling panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}
impl NotificationSend {
    pub fn valid(&self) -> bool {
        let words = |text: &str| !text.is_empty() && text.len() <= MAX_NOTIFICATION_TEXT_BYTES;
        words(&self.text) && self.title.as_deref().is_none_or(words)
    }
}
/// What a command's output is too big or binary to print. Not a command: the
/// CLI stores it on its way to printing the path. No Debug: it holds what a
/// page shows.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreOutputRequest {
    pub name: String,
    /// The bytes as base64.
    pub data: String,
}
/// Where the output lies, in `.cate/tmp` of the caller's checkout.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredOutput {
    pub path: String,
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
    /// The panel the most recently active client has in focus.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiTarget {
    None,
    Panel,
    Terminal,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFormat {
    Acknowledgement,
    PanelList,
    PanelTarget,
    NoteList,
    CanvasSkillList,
    AreaList,
    Terminal,
    TerminalText,
    EditorOpened,
    ControlCursor,
    Preparation,
    ShellProfile,
    LoginStatus,
    LoginCapture,
    Shell,
    Continue,
    Launch,
    Stop,
    Control,
    PromptId,
    AgentRuns,
    AgentConversation,
    AgentWait,
    AgentPrompts,
    WithdrawnPrompt,
    AgentStarted,
    AgentTypes,
    BrowserTabs,
    BrowserEdit,
    BrowserDrive,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiArguments {
    Notify,
    None,
    PanelSet,
    PanelClear,
    PanelCreate,
    PanelClose,
    PanelTitle,
    NoteList,
    NoteAdd,
    NoteEdit,
    NoteRemove,
    CanvasSkillAdd,
    CanvasSkillList,
    CanvasSkillRemove,
    AreaList,
    TerminalResolve,
    TerminalRead,
    EditorOpen,
    EditorActive,
    TerminalCursor,
    Prepare,
    ShellProfile,
    LoginStatus,
    LoginCapture,
    Shell,
    Continue,
    Launch,
    Stop,
    TerminalType,
    TerminalPress,
    Resize,
    AgentSend,
    AgentList,
    AgentRead,
    AgentWait,
    AgentPrompts,
    AgentWithdraw,
    AgentInterrupt,
    AgentStart,
    AgentTypes,
    BrowserTabs,
    BrowserGoto,
    BrowserOpenTab,
    BrowserSelectTab,
    BrowserCloseTab,
    BrowserBack,
    BrowserForward,
    BrowserReload,
    BrowserClick,
    BrowserType,
    BrowserPress,
    BrowserScroll,
    BrowserSnapshot,
    BrowserFind,
    BrowserFill,
    BrowserLogin,
    BrowserSignup,
    BrowserAttribute,
    BrowserWait,
    BrowserSelectText,
    BrowserScreenshot,
    BrowserHover,
    BrowserCheck,
    BrowserSelect,
    BrowserDrag,
    BrowserUpload,
    BrowserDialog,
    BrowserConsole,
    BrowserNetwork,
    BrowserViewport,
    BrowserResize,
    BrowserDownload,
    BrowserDownloads,
}
#[derive(Debug, Clone, Copy)]
pub struct ApiCommand {
    pub method: MethodSpec,
    /// The group and its command, which can be two words (`note add`).
    pub words: [&'static str; 2],
    pub help: &'static str,
    pub access: ApiAccess,
    pub opt_in: Option<ApiOptIn>,
    pub target: ApiTarget,
    pub format: ApiFormat,
    pub arguments: ApiArguments,
}
impl ApiCommand {
    /// The public name an error begins with (`cate.terminal.read`).
    pub fn name(&self) -> String {
        match self.words {
            ["panel", "create"] => "cate.canvas.createPanel".into(),
            ["panel", "title"] => "cate.panel.setTitle".into(),
            ["panel", word @ ("set" | "current" | "clear")] => format!("cate.panel.target.{word}"),
            [group, word] => format!("cate.{group}.{}", word.replace(' ', ".")),
        }
    }
}
pub const PANEL_LIST: ApiCommand = ApiCommand {
    method: Panels::SPEC,
    words: ["panel", "list"],
    help: "List the open panels",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::PanelList,
    arguments: ApiArguments::None,
};
pub const PANEL_CLOSE: ApiCommand = ApiCommand {
    method: ClosePanel::SPEC,
    words: ["panel", "close"],
    help: "Close a panel",
    access: ApiAccess::Control,
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::PanelClose,
    ..PANEL_LIST
};
pub const PANEL_TITLE: ApiCommand = ApiCommand {
    method: RenamePanel::SPEC,
    words: ["panel", "title"],
    help: "Rename a panel (defaults to the calling panel)",
    access: ApiAccess::Control,
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::PanelTitle,
    ..PANEL_LIST
};
/// `cate notify`, a command of one word.
pub const NOTIFY: ApiCommand = ApiCommand {
    method: SendNotification::SPEC,
    words: ["notification", "send"],
    help: "Send the person a notification",
    access: ApiAccess::Control,
    opt_in: Some(ApiOptIn::Notify),
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::Notify,
    ..PANEL_LIST
};
pub const TARGET_CHANGE: ApiCommand = ApiCommand {
    method: ChangeTarget::SPEC,
    words: ["panel", "set"],
    help: "Select the panel later commands target",
    format: ApiFormat::PanelTarget,
    arguments: ApiArguments::PanelSet,
    ..PANEL_LIST
};
pub const TARGET_READ: ApiCommand = ApiCommand {
    method: Target::SPEC,
    words: ["panel", "current"],
    help: "Print the selected panel",
    format: ApiFormat::PanelTarget,
    ..PANEL_LIST
};
pub const TARGET_CLEAR: ApiCommand = ApiCommand {
    method: ChangeTarget::SPEC,
    words: ["panel", "clear"],
    help: "Clear the selected panel",
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::PanelClear,
    ..PANEL_LIST
};
pub const PANEL_CREATE: ApiCommand = ApiCommand {
    method: CreatePanel::SPEC,
    words: ["panel", "create"],
    help: "Create a panel next to the calling panel",
    access: ApiAccess::Control,
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::PanelCreate,
    ..PANEL_LIST
};
/// What reading one panel (`api.panel`) requires. The CLI has no command for it.
pub const PANEL_GET: ApiCommand = ApiCommand {
    method: Panel::SPEC,
    words: ["panel", "get"],
    help: "Inspect one resolved panel",
    target: ApiTarget::Panel,
    ..PANEL_LIST
};
pub const TERMINAL_INSPECT: ApiCommand = ApiCommand {
    method: InspectTerminal::SPEC,
    words: ["terminal", "inspect"],
    help: "Inspect a terminal session without resizing it",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Terminal,
    arguments: ApiArguments::TerminalResolve,
};
pub const TERMINAL_READ: ApiCommand = ApiCommand {
    method: ReadTerminal::SPEC,
    words: ["terminal", "read"],
    help: "Print the rendered screen and scrollback",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::TerminalText,
    arguments: ApiArguments::TerminalRead,
};
pub const EDITOR_OPEN: ApiCommand = ApiCommand {
    method: OpenEditorFile::SPEC,
    words: ["editor", "open"],
    help: "Open a file in the workspace, optionally at a line",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::EditorOpened,
    arguments: ApiArguments::EditorOpen,
};
pub const EDITOR_ACTIVE: ApiCommand = ApiCommand {
    method: ActiveEditor::SPEC,
    words: ["editor", "active"],
    help: "Print which file the target editor shows",
    target: ApiTarget::Panel,
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::EditorActive,
    ..PANEL_LIST
};
pub const CONTROL_CURSOR: ApiCommand = ApiCommand {
    method: TerminalCursor::SPEC,
    words: ["terminal", "cursor"],
    help: "Show this caller's terminal operation cursor",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::ControlCursor,
    arguments: ApiArguments::TerminalCursor,
};
pub const TERMINAL_TYPE: ApiCommand = ApiCommand {
    method: ControlTerminal::SPEC,
    words: ["terminal", "type"],
    help: "Type text into the terminal (no Enter is appended)",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Control,
    arguments: ApiArguments::TerminalType,
};
pub const TERMINAL_PRESS: ApiCommand = ApiCommand {
    words: ["terminal", "press"],
    help: "Press keys: enter, tab, escape, backspace, space, arrows, pageup/pagedown, home, end, ctrl-<letter>",
    arguments: ApiArguments::TerminalPress,
    ..TERMINAL_TYPE
};
pub const TERMINAL_RESIZE: ApiCommand = ApiCommand {
    method: ControlTerminal::SPEC,
    words: ["terminal", "resize"],
    help: "Explicitly resize a terminal",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Control,
    arguments: ApiArguments::Resize,
};
pub const TERMINAL_PREPARE: ApiCommand = ApiCommand {
    method: PrepareTerminal::SPEC,
    words: ["terminal", "prepare"],
    help: "Prepare a generation-bound terminal operation",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Preparation,
    arguments: ApiArguments::Prepare,
};
pub const TERMINAL_LAUNCH: ApiCommand = ApiCommand {
    method: LaunchTerminal::SPEC,
    words: ["terminal", "launch"],
    help: "Launch an explicit program in an idle terminal session",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Launch,
    arguments: ApiArguments::Launch,
};
pub const TERMINAL_STOP: ApiCommand = ApiCommand {
    method: StopTerminal::SPEC,
    words: ["terminal", "stop"],
    help: "Stop a bound terminal session and observe joined exit",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Stop,
    arguments: ApiArguments::Stop,
};
pub const TERMINAL_SHELL_PROFILE: ApiCommand = ApiCommand {
    method: ShellProfile::SPEC,
    words: ["terminal", "shell-profile"],
    help: "Show configured shell metadata without starting a process",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::ShellProfile,
    arguments: ApiArguments::ShellProfile,
};
pub const TERMINAL_SHELL: ApiCommand = ApiCommand {
    method: LaunchShell::SPEC,
    words: ["terminal", "shell"],
    help: "Launch the runtime's configured shell in an idle terminal",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Shell,
    arguments: ApiArguments::Shell,
};
pub const CONTINUE_REQUEST_ARG: &str = "request-json";
pub const TERMINAL_CONTINUE: ApiCommand = ApiCommand {
    method: ContinueShell::SPEC,
    words: ["terminal", "continue"],
    help: "Continue an exited command using its retained screen",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Continue,
    arguments: ApiArguments::Continue,
};
pub const TERMINAL_LOGIN_STATUS: ApiCommand = ApiCommand {
    method: LoginStatus::SPEC,
    words: ["terminal", "login-status"],
    help: "Show login capture status without environment values",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::LoginStatus,
    arguments: ApiArguments::LoginStatus,
};
pub const TERMINAL_LOGIN_CAPTURE: ApiCommand = ApiCommand {
    method: CaptureLogin::SPEC,
    words: ["terminal", "capture-login"],
    help: "Capture the configured shell's login environment before shell launch",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::LoginCapture,
    arguments: ApiArguments::LoginCapture,
};
pub const COMMANDS: &[ApiCommand] = &[
    PANEL_LIST,
    PANEL_CLOSE,
    PANEL_TITLE,
    NOTIFY,
    TARGET_CHANGE,
    TARGET_READ,
    TARGET_CLEAR,
    PANEL_CREATE,
    NOTE_ADD,
    NOTE_LIST,
    NOTE_EDIT,
    NOTE_REMOVE,
    SKILL_ADD,
    SKILL_LIST,
    SKILL_REMOVE,
    AREA_LIST,
    TERMINAL_LOGIN_STATUS,
    TERMINAL_LOGIN_CAPTURE,
    TERMINAL_SHELL_PROFILE,
    TERMINAL_SHELL,
    TERMINAL_CONTINUE,
    TERMINAL_PREPARE,
    TERMINAL_LAUNCH,
    TERMINAL_STOP,
    TERMINAL_INSPECT,
    TERMINAL_READ,
    CONTROL_CURSOR,
    TERMINAL_TYPE,
    TERMINAL_PRESS,
    TERMINAL_RESIZE,
    EDITOR_OPEN,
    EDITOR_ACTIVE,
    AGENT_START,
    AGENT_TYPES,
    AGENT_SEND,
    AGENT_LIST,
    AGENT_READ,
    AGENT_WAIT,
    AGENT_PROMPTS,
    AGENT_WITHDRAW,
    AGENT_INTERRUPT,
    BROWSER_TABS_LIST,
    BROWSER_GOTO,
    BROWSER_OPEN_TAB,
    BROWSER_SELECT_TAB,
    BROWSER_CLOSE_TAB,
    BROWSER_BACK,
    BROWSER_FORWARD,
    BROWSER_RELOAD,
    BROWSER_CLICK,
    BROWSER_TYPE,
    BROWSER_PRESS,
    BROWSER_SCROLL,
    BROWSER_SNAPSHOT,
    BROWSER_FIND,
    BROWSER_FILL,
    BROWSER_LOGIN,
    BROWSER_SIGNUP,
    BROWSER_ATTRIBUTE,
    BROWSER_WAIT,
    BROWSER_SELECT_TEXT,
    BROWSER_SCREENSHOT,
    BROWSER_HOVER,
    BROWSER_CHECK,
    BROWSER_SELECT,
    BROWSER_DRAG,
    BROWSER_UPLOAD,
    BROWSER_DIALOG,
    BROWSER_CONSOLE,
    BROWSER_NETWORK,
    BROWSER_VIEWPORT,
    BROWSER_RESIZE,
    BROWSER_DOWNLOAD,
    BROWSER_DOWNLOADS,
];
pub const BROWSER_TABS_LIST: ApiCommand = ApiCommand {
    method: BrowserTabs::SPEC,
    words: ["browser", "tab list"],
    help: "List the stored tabs of a resolved Browser panel",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::Panel,
    format: ApiFormat::BrowserTabs,
    arguments: ApiArguments::BrowserTabs,
};
const fn browser_edit(
    words: [&'static str; 2],
    help: &'static str,
    arguments: ApiArguments,
) -> ApiCommand {
    ApiCommand {
        method: BrowserEdit::SPEC,
        words,
        help,
        access: ApiAccess::Control,
        opt_in: None,
        target: ApiTarget::Panel,
        format: ApiFormat::BrowserEdit,
        arguments,
    }
}
pub const BROWSER_GOTO: ApiCommand = browser_edit(
    ["browser", "goto"],
    "Navigate a Browser tab to a URL (the driving client loads it)",
    ApiArguments::BrowserGoto,
);
pub const BROWSER_OPEN_TAB: ApiCommand = browser_edit(
    ["browser", "tab new"],
    "Open a Browser tab and make it active",
    ApiArguments::BrowserOpenTab,
);
pub const BROWSER_SELECT_TAB: ApiCommand = browser_edit(
    ["browser", "tab select"],
    "Make a Browser tab active",
    ApiArguments::BrowserSelectTab,
);
pub const BROWSER_CLOSE_TAB: ApiCommand = browser_edit(
    ["browser", "tab close"],
    "Close a Browser tab (default: the active one)",
    ApiArguments::BrowserCloseTab,
);
const fn browser_drive(
    words: [&'static str; 2],
    help: &'static str,
    arguments: ApiArguments,
) -> ApiCommand {
    ApiCommand {
        method: BrowserDrive::SPEC,
        words,
        help,
        access: ApiAccess::Control,
        opt_in: None,
        target: ApiTarget::Panel,
        format: ApiFormat::BrowserDrive,
        arguments,
    }
}
pub const BROWSER_BACK: ApiCommand = browser_drive(
    ["browser", "back"],
    "Go back in the active tab's page history",
    ApiArguments::BrowserBack,
);
pub const BROWSER_FORWARD: ApiCommand = browser_drive(
    ["browser", "forward"],
    "Go forward in the active tab's page history",
    ApiArguments::BrowserForward,
);
pub const BROWSER_RELOAD: ApiCommand = browser_drive(
    ["browser", "reload"],
    "Reload the active tab's page",
    ApiArguments::BrowserReload,
);
pub const BROWSER_CLICK: ApiCommand = browser_drive(
    ["browser", "click"],
    "Click an element by id, --role/--name, or a viewport point (X Y or [X,Y])",
    ApiArguments::BrowserClick,
);
pub const BROWSER_TYPE: ApiCommand = browser_drive(
    ["browser", "type"],
    "Type text into the active tab's focused element",
    ApiArguments::BrowserType,
);
pub const BROWSER_PRESS: ApiCommand = browser_drive(
    ["browser", "press"],
    "Press a key or shortcut (Enter, Escape, Meta+a)",
    ApiArguments::BrowserPress,
);
pub const BROWSER_SCROLL: ApiCommand = browser_drive(
    ["browser", "scroll"],
    "Scroll the page or an element",
    ApiArguments::BrowserScroll,
);
/// A page operation that only reads the page.
const fn browser_read(
    words: [&'static str; 2],
    help: &'static str,
    arguments: ApiArguments,
) -> ApiCommand {
    ApiCommand {
        access: ApiAccess::Read,
        ..browser_drive(words, help, arguments)
    }
}
pub const BROWSER_SNAPSHOT: ApiCommand = browser_read(
    ["browser", "snapshot"],
    "Print the active tab's accessibility tree with element ids",
    ApiArguments::BrowserSnapshot,
);
pub const BROWSER_FIND: ApiCommand = browser_read(
    ["browser", "find"],
    "List the page elements that match --role and --name",
    ApiArguments::BrowserFind,
);
pub const BROWSER_FILL: ApiCommand = browser_drive(
    ["browser", "fill"],
    "Replace a field's text by typing it",
    ApiArguments::BrowserFill,
);
/// A command that uses saved passwords has a switch of its own.
const fn browser_passwords(
    words: [&'static str; 2],
    help: &'static str,
    arguments: ApiArguments,
) -> ApiCommand {
    ApiCommand {
        opt_in: Some(ApiOptIn::BrowserPasswords),
        ..browser_drive(words, help, arguments)
    }
}
pub const BROWSER_LOGIN: ApiCommand = browser_passwords(
    ["browser", "login"],
    "Fill a saved login into the sign-in form (the password never reaches you)",
    ApiArguments::BrowserLogin,
);
pub const BROWSER_SIGNUP: ApiCommand = browser_passwords(
    ["browser", "signup"],
    "Fill a supplied or generated password into the sign-up form and save it as this site's login (generated passwords are never returned)",
    ApiArguments::BrowserSignup,
);
pub const BROWSER_ATTRIBUTE: ApiCommand = browser_read(
    ["browser", "attr"],
    "Print an attribute of an element",
    ApiArguments::BrowserAttribute,
);
pub const BROWSER_WAIT: ApiCommand = browser_read(
    ["browser", "wait"],
    "Wait for text or an element state",
    ApiArguments::BrowserWait,
);
pub const BROWSER_SELECT_TEXT: ApiCommand = browser_drive(
    ["browser", "select-text"],
    "Select text inside an element",
    ApiArguments::BrowserSelectText,
);
pub const BROWSER_SCREENSHOT: ApiCommand = browser_read(
    ["browser", "screenshot"],
    "Save an image of the active tab's viewport and print its path",
    ApiArguments::BrowserScreenshot,
);
pub const BROWSER_HOVER: ApiCommand = browser_drive(
    ["browser", "hover"],
    "Move the mouse over an element (or [X,Y])",
    ApiArguments::BrowserHover,
);
pub const BROWSER_CHECK: ApiCommand = browser_drive(
    ["browser", "check"],
    "Check a checkbox or radio (--no-checked unchecks)",
    ApiArguments::BrowserCheck,
);
pub const BROWSER_SELECT: ApiCommand = browser_drive(
    ["browser", "select"],
    "Choose an option of a select by label or value",
    ApiArguments::BrowserSelect,
);
pub const BROWSER_DRAG: ApiCommand = browser_drive(
    ["browser", "drag"],
    "Drag with the mouse from one point to another",
    ApiArguments::BrowserDrag,
);
pub const BROWSER_UPLOAD: ApiCommand = browser_drive(
    ["browser", "upload"],
    "Choose workspace files for a file input or drop area",
    ApiArguments::BrowserUpload,
);
pub const BROWSER_DIALOG: ApiCommand = browser_drive(
    ["browser", "dialog"],
    "Answer the alert, confirm or prompt the page waits on",
    ApiArguments::BrowserDialog,
);
pub const BROWSER_CONSOLE: ApiCommand = browser_read(
    ["browser", "console"],
    "Print the page's console messages and uncaught errors",
    ApiArguments::BrowserConsole,
);
pub const BROWSER_NETWORK: ApiCommand = browser_read(
    ["browser", "network"],
    "Print the page's network requests",
    ApiArguments::BrowserNetwork,
);
pub const BROWSER_RESIZE: ApiCommand = browser_edit(
    ["browser", "resize"],
    "Resize the Browser panel on its canvas",
    ApiArguments::BrowserResize,
);
pub const BROWSER_DOWNLOAD: ApiCommand = browser_drive(
    ["browser", "download"],
    "Download a URL through the tab",
    ApiArguments::BrowserDownload,
);
pub const BROWSER_DOWNLOADS: ApiCommand = browser_read(
    ["browser", "downloads"],
    "List the panel's downloads",
    ApiArguments::BrowserDownloads,
);
pub const BROWSER_VIEWPORT: ApiCommand = browser_edit(
    ["browser", "viewport"],
    "Set the page's viewport size (compact follows the panel)",
    ApiArguments::BrowserViewport,
);
