use crate::{
    MethodSpec, RpcMethod,
    cli_rpc::{ApiAccess, ApiArea, ApiExtra},
    terminal_rpc::SessionId,
};
use cate_model::{EpochId, PanelId, PanelKind};
use serde::{Deserialize, Serialize};
pub const MAX_PANELS: u16 = 128;
pub const DEFAULT_LIMIT: u16 = 64;
pub const AFTER_ARG: &str = "after";
pub const LIMIT_ARG: &str = "limit";
pub const TARGET_ARG: &str = "target";
pub const KIND_ARG: &str = "kind";
pub const CLEAR_ARG: &str = "clear";
/// The message of a refusal that gives no further reason.
pub const UNAVAILABLE_MESSAGE: &str = "API operation unavailable";
mod agent;
pub use agent::*;
mod browser;
pub use browser::*;
mod editor;
pub use editor::*;
mod targeting;
pub use targeting::*;
mod terminal;
pub use terminal::*;
crate::rpc::methods! {
    include [Version: crate::api::Version];
    Panels, PANELS, "api.panels", PanelsRequest => PanelsReply, ExternalApi, 5000;
    Panel, PANEL, "api.panel", PanelRequest => PanelReply, ExternalApi, 5000;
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
    BrowserDrive, BROWSER_DRIVE, "api.browser.drive", BrowserDriveRequest => BrowserDriveReply, ExternalApi, 15000;
}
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelsReply {
    pub caller: SessionId,
    pub epoch: EpochId,
    pub sequence: u64,
    pub panels: Vec<ApiPanel>,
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
    Panels,
    Panel,
    Target,
    TargetChanged,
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
    Page,
    Panel,
    None,
    TargetChange,
    TerminalResolve,
    TerminalRead,
    EditorOpen,
    TerminalCursor,
    Prepare,
    ShellProfile,
    LoginStatus,
    LoginCapture,
    Shell,
    Continue,
    Launch,
    Stop,
    Send,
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
}
#[derive(Debug, Clone, Copy)]
pub struct ApiCommand {
    pub method: MethodSpec,
    pub words: [&'static str; 2],
    pub help: &'static str,
    pub area: ApiArea,
    pub access: ApiAccess,
    pub extra: ApiExtra,
    pub target: ApiTarget,
    pub format: ApiFormat,
    pub arguments: ApiArguments,
}
pub const PANEL_LIST: ApiCommand = ApiCommand {
    method: Panels::SPEC,
    words: ["panels", "list"],
    help: "List one page of runtime panels",
    area: ApiArea::Panels,
    access: ApiAccess::Read,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::Panels,
    arguments: ApiArguments::Page,
};
pub const PANEL_GET: ApiCommand = ApiCommand {
    method: Panel::SPEC,
    words: ["panels", "get"],
    help: "Inspect one resolved panel",
    area: ApiArea::Panels,
    access: ApiAccess::Read,
    extra: ApiExtra::None,
    target: ApiTarget::Panel,
    format: ApiFormat::Panel,
    arguments: ApiArguments::Panel,
};
pub const TARGET_READ: ApiCommand = ApiCommand {
    method: Target::SPEC,
    words: ["panels", "current"],
    help: "Show this caller's sticky panel selection",
    area: ApiArea::Panels,
    access: ApiAccess::ReadOrControl,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::Target,
    arguments: ApiArguments::None,
};
pub const TARGET_CHANGE: ApiCommand = ApiCommand {
    method: ChangeTarget::SPEC,
    words: ["panels", "target"],
    help: "Set or clear this caller's sticky panel selection",
    area: ApiArea::Panels,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::TargetChanged,
    arguments: ApiArguments::TargetChange,
};
pub const TERMINAL_INSPECT: ApiCommand = ApiCommand {
    method: InspectTerminal::SPEC,
    words: ["terminal", "inspect"],
    help: "Inspect a terminal session without resizing it",
    area: ApiArea::Terminal,
    access: ApiAccess::Read,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Terminal,
    arguments: ApiArguments::TerminalResolve,
};
pub const TERMINAL_READ: ApiCommand = ApiCommand {
    method: ReadTerminal::SPEC,
    words: ["terminal", "read"],
    help: "Print the rendered screen and scrollback",
    area: ApiArea::Terminal,
    access: ApiAccess::Read,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::TerminalText,
    arguments: ApiArguments::TerminalRead,
};
pub const EDITOR_OPEN: ApiCommand = ApiCommand {
    method: OpenEditorFile::SPEC,
    words: ["editor", "open"],
    help: "Open a file in the workspace, optionally at a line",
    area: ApiArea::Editor,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::EditorOpened,
    arguments: ApiArguments::EditorOpen,
};
pub const CONTROL_CURSOR: ApiCommand = ApiCommand {
    method: TerminalCursor::SPEC,
    words: ["terminal", "cursor"],
    help: "Show this caller's terminal operation cursor",
    area: ApiArea::Terminal,
    access: ApiAccess::ReadOrControl,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::ControlCursor,
    arguments: ApiArguments::TerminalCursor,
};
pub const TERMINAL_SEND: ApiCommand = ApiCommand {
    method: ControlTerminal::SPEC,
    words: ["terminal", "send"],
    help: "Send bounded text to a terminal with confirmed byte counts",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Control,
    arguments: ApiArguments::Send,
};
pub const TERMINAL_RESIZE: ApiCommand = ApiCommand {
    method: ControlTerminal::SPEC,
    words: ["terminal", "resize"],
    help: "Explicitly resize a terminal",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Control,
    arguments: ApiArguments::Resize,
};
pub const TERMINAL_PREPARE: ApiCommand = ApiCommand {
    method: PrepareTerminal::SPEC,
    words: ["terminal", "prepare"],
    help: "Prepare a generation-bound terminal operation",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Preparation,
    arguments: ApiArguments::Prepare,
};
pub const TERMINAL_LAUNCH: ApiCommand = ApiCommand {
    method: LaunchTerminal::SPEC,
    words: ["terminal", "launch"],
    help: "Launch an explicit program in an idle terminal session",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Launch,
    arguments: ApiArguments::Launch,
};
pub const TERMINAL_STOP: ApiCommand = ApiCommand {
    method: StopTerminal::SPEC,
    words: ["terminal", "stop"],
    help: "Stop a bound terminal session and observe joined exit",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Stop,
    arguments: ApiArguments::Stop,
};
pub const TERMINAL_SHELL_PROFILE: ApiCommand = ApiCommand {
    method: ShellProfile::SPEC,
    words: ["terminal", "shell-profile"],
    help: "Show configured shell metadata without starting a process",
    area: ApiArea::Terminal,
    access: ApiAccess::Read,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::ShellProfile,
    arguments: ApiArguments::ShellProfile,
};
pub const TERMINAL_SHELL: ApiCommand = ApiCommand {
    method: LaunchShell::SPEC,
    words: ["terminal", "shell"],
    help: "Launch the runtime's configured shell in an idle terminal",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Shell,
    arguments: ApiArguments::Shell,
};
pub const CONTINUE_REQUEST_ARG: &str = "request-json";
pub const TERMINAL_CONTINUE: ApiCommand = ApiCommand {
    method: ContinueShell::SPEC,
    words: ["terminal", "continue"],
    help: "Continue an exited command using its retained screen",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Continue,
    arguments: ApiArguments::Continue,
};
pub const TERMINAL_LOGIN_STATUS: ApiCommand = ApiCommand {
    method: LoginStatus::SPEC,
    words: ["terminal", "login-status"],
    help: "Show login capture status without environment values",
    area: ApiArea::Terminal,
    access: ApiAccess::ReadOrControl,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::LoginStatus,
    arguments: ApiArguments::LoginStatus,
};
pub const TERMINAL_LOGIN_CAPTURE: ApiCommand = ApiCommand {
    method: CaptureLogin::SPEC,
    words: ["terminal", "capture-login"],
    help: "Capture the configured shell's login environment before shell launch",
    area: ApiArea::Terminal,
    access: ApiAccess::Control,
    extra: ApiExtra::None,
    target: ApiTarget::None,
    format: ApiFormat::LoginCapture,
    arguments: ApiArguments::LoginCapture,
};
pub const COMMANDS: &[ApiCommand] = &[
    PANEL_LIST,
    PANEL_GET,
    TARGET_READ,
    TARGET_CHANGE,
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
    TERMINAL_SEND,
    TERMINAL_RESIZE,
    EDITOR_OPEN,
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
];
pub const BROWSER_TABS_LIST: ApiCommand = ApiCommand {
    method: BrowserTabs::SPEC,
    words: ["browser", "tabs"],
    help: "List the stored tabs of a resolved Browser panel",
    area: ApiArea::Browser,
    access: ApiAccess::Read,
    extra: ApiExtra::None,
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
        area: ApiArea::Browser,
        access: ApiAccess::Control,
        extra: ApiExtra::None,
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
    ["browser", "new-tab"],
    "Open a Browser tab and make it active",
    ApiArguments::BrowserOpenTab,
);
pub const BROWSER_SELECT_TAB: ApiCommand = browser_edit(
    ["browser", "select-tab"],
    "Make a Browser tab active",
    ApiArguments::BrowserSelectTab,
);
pub const BROWSER_CLOSE_TAB: ApiCommand = browser_edit(
    ["browser", "close-tab"],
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
        area: ApiArea::Browser,
        access: ApiAccess::Control,
        extra: ApiExtra::None,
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
    "Press a named key in the active tab's page",
    ApiArguments::BrowserPress,
);
pub const BROWSER_SCROLL: ApiCommand = browser_drive(
    ["browser", "scroll"],
    "Scroll the active tab's page",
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
pub const BROWSER_VIEWPORT: ApiCommand = browser_edit(
    ["browser", "viewport"],
    "Set the page's viewport size (compact follows the panel)",
    ApiArguments::BrowserViewport,
);
