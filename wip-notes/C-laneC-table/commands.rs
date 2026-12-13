//! Every `cate` command: its words, arguments, help and what it needs. The
//! CLI parses, explains and reports errors from this table alone; the runtime
//! reads the access of each method from it. A method without words is for API
//! clients only.
use super::*;

/// A value a command line gives, and how it is checked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ApiValue {
    /// Any text, also empty.
    Text,
    /// Text that is not blank, of at most this many characters.
    NonEmpty { max: usize },
    /// A panel id or unique prefix.
    Panel,
    /// A file, resolved against the caller's directory.
    Path,
    Switch { default: bool },
    Integer { min: i64, max: i64 },
    Number { min: f64 },
    Choice(&'static [&'static str]),
    /// An element id from the latest snapshot, or a viewport point `[x,y]`.
    Element,
    Point,
    /// Like `Element`, or `chooser` for the file chooser an action opened.
    UploadTarget,
    /// A tab handle such as `t2`.
    Tab,
    /// Option values: words, or one JSON array.
    OptionValues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiPlace {
    Flag,
    Positional,
    /// All remaining words.
    Rest,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ApiArgument {
    pub key: &'static str,
    pub value: ApiValue,
    pub place: ApiPlace,
    /// The flag's name; a positional may also be given as one.
    pub flag: Option<&'static str>,
    /// What help calls the value.
    pub shown: &'static str,
    pub required: bool,
    pub help: &'static str,
    /// The default help names.
    pub default: Option<&'static str>,
}

impl ApiArgument {
    const fn new(
        place: ApiPlace,
        key: &'static str,
        value: ApiValue,
        shown: &'static str,
        help: &'static str,
    ) -> Self {
        Self {
            key,
            value,
            place,
            flag: None,
            shown,
            required: true,
            help,
            default: None,
        }
    }
    const fn word(
        key: &'static str,
        value: ApiValue,
        shown: &'static str,
        help: &'static str,
    ) -> Self {
        Self::new(ApiPlace::Positional, key, value, shown, help)
    }
    const fn rest(
        key: &'static str,
        value: ApiValue,
        shown: &'static str,
        help: &'static str,
    ) -> Self {
        Self::new(ApiPlace::Rest, key, value, shown, help)
    }
    /// Optional, as flags are unless `needed`.
    const fn flag(
        flag: &'static str,
        value: ApiValue,
        shown: &'static str,
        help: &'static str,
    ) -> Self {
        Self::new(ApiPlace::Flag, flag, value, shown, help)
            .or_flag(flag)
            .optional()
    }
    const fn switch(flag: &'static str, help: &'static str) -> Self {
        Self::flag(flag, ApiValue::Switch { default: false }, flag, help)
    }
    const fn or_flag(self, flag: &'static str) -> Self {
        Self {
            flag: Some(flag),
            ..self
        }
    }
    const fn optional(self) -> Self {
        Self {
            required: false,
            ..self
        }
    }
    const fn needed(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }
    const fn default(self, text: &'static str) -> Self {
        Self {
            default: Some(text),
            ..self
        }
    }
}

/// The panel a command acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiTarget {
    None,
    /// `--panel`, the selected panel, or the one panel of this type nearby.
    Panel(PanelKind),
    /// `--panel` or the selected panel only: a misresolved read is noise, a
    /// misresolved keystroke runs in the wrong shell.
    Selected(PanelKind),
}

impl ApiTarget {
    pub fn kind(self) -> Option<PanelKind> {
        match self {
            Self::None => None,
            Self::Panel(kind) | Self::Selected(kind) => Some(kind),
        }
    }
}

/// How the CLI prints a result without `--json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFormat {
    Generic,
    PanelList,
    PanelTarget,
    CreatedPanel,
    TerminalText,
    AgentRuns,
    AgentWait,
    Conversation,
    PromptId,
    WithdrawnPrompt,
    PrettyJson,
    BrowserTabs,
    BrowserObservation,
    BrowserElements,
    BrowserConsole,
    BrowserNetwork,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ApiCommand {
    pub method: MethodSpec,
    /// The public name in errors (`cate.terminal.read`).
    pub name: &'static str,
    /// Empty: not a command.
    pub words: &'static [&'static str],
    pub summary: &'static str,
    pub access: ApiAccess,
    pub opt_in: Option<ApiOptIn>,
    pub target: ApiTarget,
    pub arguments: &'static [ApiArgument],
    pub format: ApiFormat,
}

impl ApiCommand {
    const fn api_only(method: MethodSpec, access: ApiAccess) -> Self {
        Self {
            method,
            name: "",
            words: &[],
            summary: "",
            access,
            opt_in: None,
            target: ApiTarget::None,
            arguments: &[],
            format: ApiFormat::Generic,
        }
    }
    const fn read(
        method: MethodSpec,
        name: &'static str,
        words: &'static [&'static str],
        summary: &'static str,
    ) -> Self {
        Self {
            name,
            words,
            summary,
            ..Self::api_only(method, ApiAccess::Read)
        }
    }
    const fn control(
        method: MethodSpec,
        name: &'static str,
        words: &'static [&'static str],
        summary: &'static str,
    ) -> Self {
        Self {
            access: ApiAccess::Control,
            ..Self::read(method, name, words, summary)
        }
    }
    const fn on(self, target: ApiTarget) -> Self {
        Self { target, ..self }
    }
    const fn takes(self, arguments: &'static [ApiArgument]) -> Self {
        Self { arguments, ..self }
    }
    const fn prints(self, format: ApiFormat) -> Self {
        Self { format, ..self }
    }
}

/// The command groups in the order help lists them.
pub const GROUPS: &[(&str, &str)] = &[
    ("panel", "List, create, select, rename and close panels"),
    (
        "terminal",
        "Read terminal panels and send them text and keys",
    ),
    ("browser", "Control browser panels"),
    ("editor", "Open files in editor panels"),
    (
        "agent",
        "Start agents, and observe and prompt the agents running in panels",
    ),
];

const ANY: ApiValue = ApiValue::NonEmpty { max: usize::MAX };
const PANEL_ID: ApiArgument = ApiArgument::word(
    "panelId",
    ApiValue::Panel,
    "panelId",
    "Panel id or unique prefix, from cate panel list",
)
.or_flag("panel");

// ---- Panels ------------------------------------------------------------------

pub const PANEL_LIST: ApiCommand = ApiCommand::read(
    Panels::SPEC,
    "cate.panel.list",
    &["panel", "list"],
    "List the open panels",
)
.prints(ApiFormat::PanelList);
pub const PANEL_CLOSE: ApiCommand = ApiCommand::control(
    ClosePanel::SPEC,
    "cate.panel.close",
    &["panel", "close"],
    "Close a panel",
)
.takes(&[
    PANEL_ID,
    ApiArgument::switch(
        "discard",
        "Discard unsaved changes instead of failing with dirty",
    ),
]);
pub const PANEL_TITLE: ApiCommand = ApiCommand::control(
    RenamePanel::SPEC,
    "cate.panel.setTitle",
    &["panel", "title"],
    "Rename a panel (defaults to the calling panel)",
)
.takes(&[
    ApiArgument::rest("title", ANY, "title", "The new title"),
    ApiArgument::flag(
        "panel",
        ApiValue::Panel,
        "id",
        "Panel to rename (default: the calling panel)",
    ),
]);
pub const TARGET_CHANGE: ApiCommand = ApiCommand::read(
    ChangeTarget::SPEC,
    "cate.panel.target.set",
    &["panel", "set"],
    "Select the panel later commands target",
)
.takes(&[PANEL_ID])
.prints(ApiFormat::PanelTarget);
pub const TARGET_READ: ApiCommand = ApiCommand::read(
    Target::SPEC,
    "cate.panel.target.current",
    &["panel", "current"],
    "Print the selected panel",
)
.prints(ApiFormat::PanelTarget);
pub const TARGET_CLEAR: ApiCommand = ApiCommand::read(
    ChangeTarget::SPEC,
    "cate.panel.target.clear",
    &["panel", "clear"],
    "Clear the selected panel",
);
pub const PANEL_CREATE: ApiCommand = ApiCommand::control(
    CreatePanel::SPEC,
    "cate.canvas.createPanel",
    &["panel", "create"],
    "Create a panel next to the calling panel",
)
.takes(&[
    ApiArgument::word(
        "type",
        ANY,
        "type",
        "The panel type: terminal, editor, browser, review, canvas, surface",
    ),
    ApiArgument::word("url", ApiValue::Text, "url", "Browser panels: the page to open").optional(),
    ApiArgument::flag(
        "file",
        ApiValue::Path,
        "path",
        "Editor panels: the file to open",
    ),
])
.prints(ApiFormat::CreatedPanel);
pub const PANEL_GET: ApiCommand = ApiCommand::api_only(Panel::SPEC, ApiAccess::Read);

// ---- Terminals ---------------------------------------------------------------

const TERMINAL: ApiTarget = ApiTarget::Panel(PanelKind::Terminal);
pub const TERMINAL_READ: ApiCommand = ApiCommand::read(
    ReadTerminal::SPEC,
    "cate.terminal.read",
    &["terminal", "read"],
    "Print the rendered screen and scrollback",
)
.on(TERMINAL)
.takes(&[ApiArgument::flag(
    "lines",
    ApiValue::Integer {
        min: 1,
        max: u32::MAX as i64,
    },
    "lines",
    "Print only the last <lines> lines",
)])
.prints(ApiFormat::TerminalText);
pub const TERMINAL_SEND: ApiCommand = ApiCommand::control(
    ControlTerminal::SPEC,
    "cate.terminal.type",
    &["terminal", "type"],
    "Type text into the terminal (no Enter is appended)",
)
.on(ApiTarget::Selected(PanelKind::Terminal))
.takes(&[ApiArgument::rest(
    "text",
    ApiValue::Text,
    "text",
    "Text to type (no Enter)",
)]);
pub const TERMINAL_PRESS: ApiCommand = ApiCommand::control(
    ControlTerminal::SPEC,
    "cate.terminal.press",
    &["terminal", "press"],
    "Press keys: enter, tab, escape, backspace, space, arrows, pageup/pagedown, home, end, ctrl-<letter>",
)
.on(ApiTarget::Selected(PanelKind::Terminal))
.takes(&[ApiArgument::rest(
    "keys",
    ANY,
    "key",
    "Key names, pressed in order",
)]);
const fn terminal_api(method: MethodSpec, access: ApiAccess) -> ApiCommand {
    ApiCommand::api_only(method, access).on(TERMINAL)
}
pub const TERMINAL_INSPECT: ApiCommand = terminal_api(InspectTerminal::SPEC, ApiAccess::Read);
pub const TERMINAL_PREPARE: ApiCommand = terminal_api(PrepareTerminal::SPEC, ApiAccess::Control);
pub const TERMINAL_LAUNCH: ApiCommand = terminal_api(LaunchTerminal::SPEC, ApiAccess::Control);
pub const TERMINAL_STOP: ApiCommand = terminal_api(StopTerminal::SPEC, ApiAccess::Control);
pub const TERMINAL_SHELL: ApiCommand = terminal_api(LaunchShell::SPEC, ApiAccess::Control);
pub const TERMINAL_CONTINUE: ApiCommand = terminal_api(ContinueShell::SPEC, ApiAccess::Control);
pub const CONTROL_CURSOR: ApiCommand =
    ApiCommand::api_only(TerminalCursor::SPEC, ApiAccess::Control);
pub const TERMINAL_SHELL_PROFILE: ApiCommand =
    ApiCommand::api_only(ShellProfile::SPEC, ApiAccess::Read);
pub const TERMINAL_LOGIN_STATUS: ApiCommand =
    ApiCommand::api_only(LoginStatus::SPEC, ApiAccess::Read);
pub const TERMINAL_LOGIN_CAPTURE: ApiCommand =
    ApiCommand::api_only(CaptureLogin::SPEC, ApiAccess::Control);

// ---- Editors -----------------------------------------------------------------

const POSITION: ApiValue = ApiValue::Integer {
    min: 1,
    max: u32::MAX as i64,
};
pub const EDITOR_OPEN: ApiCommand = ApiCommand::control(
    OpenEditorFile::SPEC,
    "cate.editor.openFile",
    &["editor", "open"],
    "Open a file in the workspace, optionally at a line",
)
.takes(&[
    ApiArgument::word(
        "path",
        ApiValue::Path,
        "path[:line[:column]]",
        "File to open, relative to this directory",
    ),
    ApiArgument::flag("line", POSITION, "line", "Reveal this line"),
    ApiArgument::flag("column", POSITION, "column", "Reveal this column"),
])
.prints(ApiFormat::CreatedPanel);
pub const EDITOR_ACTIVE: ApiCommand = ApiCommand::read(
    ActiveEditor::SPEC,
    "cate.editor.active",
    &["editor", "active"],
    "Print which file the target editor shows",
)
.on(ApiTarget::Panel(PanelKind::Editor));

// ---- Agents ------------------------------------------------------------------

const AGENT_PANEL: ApiArgument = ApiArgument::word(
    "panelId",
    ApiValue::Panel,
    "panelId",
    "Agent panel id or unique prefix, from cate agent list",
)
.or_flag("panel");
pub const AGENT_START: ApiCommand = ApiCommand::control(
    StartAgent::SPEC,
    "cate.agent.start",
    &["agent", "start"],
    "Start an agent on a prompt in a new terminal panel, or in an idle one",
)
.takes(&[
    ApiArgument::rest(
        "prompt",
        ApiValue::NonEmpty {
            max: MAX_AGENT_START_PROMPT_BYTES,
        },
        "prompt",
        "The first prompt",
    ),
    ApiArgument::flag(
        "agent",
        ApiValue::Text,
        "id",
        "Agent CLI: claude-code, codex, opencode or pi (default: one set up in this workspace)",
    ),
    ApiArgument::flag(
        "panel",
        ApiValue::Panel,
        "id",
        "Run in this idle terminal panel instead of a new one (its shell is replaced)",
    ),
    ApiArgument::flag(
        "title",
        ApiValue::NonEmpty {
            max: MAX_AGENT_START_TITLE_CHARS,
        },
        "title",
        "Panel title, at most 80 characters",
    ),
    ApiArgument::flag(
        "worktree",
        ApiValue::Text,
        "id",
        "Run in this existing worktree (default: the calling panel's checkout)",
    ),
    ApiArgument::flag(
        "new-worktree",
        ApiValue::Text,
        "name",
        "Create a worktree with this name and run in it",
    ),
    ApiArgument::flag(
        "canvas",
        ApiValue::Panel,
        "id",
        "Place the panel on this canvas panel's canvas (default: next to the calling panel)",
    ),
])
.prints(ApiFormat::CreatedPanel);
pub const AGENT_TYPES: ApiCommand = ApiCommand::read(
    ListAgentTypes::SPEC,
    "cate.agent.types",
    &["agent", "types"],
    "List the agent CLIs: whether each can start in a terminal here (its Cate integration is on)",
)
.prints(ApiFormat::PrettyJson);
pub const AGENT_LIST: ApiCommand = ApiCommand::read(
    ListAgents::SPEC,
    "cate.agent.list",
    &["agent", "list"],
    "List live agent panels",
)
.prints(ApiFormat::AgentRuns);
pub const AGENT_READ: ApiCommand = ApiCommand::read(
    ReadAgentConversation::SPEC,
    "cate.agent.read",
    &["agent", "read"],
    "Print an agent panel's conversation",
)
.takes(&[AGENT_PANEL])
.prints(ApiFormat::Conversation);
pub const AGENT_WAIT: ApiCommand = ApiCommand::read(
    WaitForAgents::SPEC,
    "cate.agent.wait",
    &["agent", "wait"],
    "Wait until the agent panels are ready for a prompt and the prompts sent to them went out (or one was not taken)",
)
.takes(&[
    ApiArgument::rest(
        "panelIds",
        ApiValue::Panel,
        "panelId",
        "Agent panels to wait for (default: every live agent panel)",
    )
    .optional(),
    ApiArgument::flag(
        "wait-timeout",
        ApiValue::Integer {
            min: AGENT_WAIT_MIN_MS as i64,
            max: AGENT_WAIT_MAX_MS as i64,
        },
        "ms",
        "Give up after this many milliseconds, 5000 to 60000",
    )
    .default("30000"),
])
.prints(ApiFormat::AgentWait);
pub const AGENT_SEND: ApiCommand = ApiCommand::control(
    SendAgentPrompt::SPEC,
    "cate.agent.send",
    &["agent", "send"],
    "Send a prompt to an agent panel: it goes out once the agent can take one, after those before it; prints its id",
)
.takes(&[
    AGENT_PANEL,
    ApiArgument::rest("prompt", ANY, "prompt", "The prompt"),
])
.prints(ApiFormat::PromptId);
pub const AGENT_WITHDRAW: ApiCommand = ApiCommand::control(
    WithdrawAgentPrompt::SPEC,
    "cate.agent.withdraw",
    &["agent", "withdraw"],
    "Take back a queued or failed prompt (a failed one's text may still be in the agent's input); prints its text",
)
.takes(&[
    AGENT_PANEL,
    ApiArgument::word(
        "promptId",
        ANY,
        "promptId",
        "The prompt id, from cate agent send or cate agent read",
    ),
])
.prints(ApiFormat::WithdrawnPrompt);
pub const AGENT_INTERRUPT: ApiCommand = ApiCommand::control(
    InterruptAgent::SPEC,
    "cate.agent.interrupt",
    &["agent", "interrupt"],
    "Stop an agent panel's turn, as Esc or Ctrl-C would",
)
.takes(&[AGENT_PANEL]);
pub const AGENT_PROMPTS: ApiCommand = ApiCommand::api_only(ListAgentPrompts::SPEC, ApiAccess::Read);

// ---- Browser -----------------------------------------------------------------

const BROWSER: ApiTarget = ApiTarget::Panel(PanelKind::Browser);
const TAB: ApiArgument = ApiArgument::flag(
    "tab",
    ApiValue::Tab,
    "id",
    "Fail unless this tab is the active one",
);
const ROLE: ApiArgument = ApiArgument::flag(
    "role",
    ANY,
    "role",
    "Find the element by role (button, link, textbox) instead of an id",
);
const NAME: ApiArgument = ApiArgument::flag(
    "name",
    ANY,
    "name",
    "Find the element by name: the quoted text in the snapshot (contains, any case)",
);
const EXACT: ApiArgument =
    ApiArgument::switch("exact", "--name must be the whole name, same case");
const ELEMENT: ApiArgument = ApiArgument::word(
    "id",
    ApiValue::Element,
    "id",
    "Element id from the latest snapshot, or [x,y]; or use --role/--name",
)
.optional();
const LOG_LIMIT: ApiArgument = ApiArgument::flag(
    "limit",
    ApiValue::Integer {
        min: 1,
        max: crate::browser_data_rpc::MAX_PAGE_LOG_ENTRIES as i64,
    },
    "limit",
    "How many of the newest to print (default 100)",
);

/// An edit of the panel's tabs.
const fn tabs(
    name: &'static str,
    words: &'static [&'static str],
    summary: &'static str,
) -> ApiCommand {
    ApiCommand::control(BrowserEdit::SPEC, name, words, summary).on(BROWSER)
}
pub const BROWSER_TABS_LIST: ApiCommand = ApiCommand::read(
    BrowserTabs::SPEC,
    "cate.browser.listTabs",
    &["browser", "tab", "list"],
    "List the tabs of the browser panel",
)
.on(BROWSER)
.prints(ApiFormat::BrowserTabs);
pub const BROWSER_SELECT_TAB: ApiCommand = tabs(
    "cate.browser.selectTab",
    &["browser", "tab", "select"],
    "Switch the panel to a tab and print its page",
)
.takes(&[ApiArgument::word(
    "tabId",
    ApiValue::Tab,
    "tab",
    "Tab to show (from cate browser tab list)",
)]);
pub const BROWSER_OPEN_TAB: ApiCommand = tabs(
    "cate.browser.createTab",
    &["browser", "tab", "new"],
    "Open a new tab, switch to it and print its handle",
)
.takes(&[ApiArgument::word(
    "url",
    ApiValue::Text,
    "url",
    "URL to load (default: the new tab page)",
)
.optional()]);
pub const BROWSER_CLOSE_TAB: ApiCommand = tabs(
    "cate.browser.closeTab",
    &["browser", "tab", "close"],
    "Close a tab (default: the active one), or every tab you opened",
)
.takes(&[
    ApiArgument::word(
        "tabId",
        ApiValue::Tab,
        "tab",
        "Tab to close (default: the active one)",
    )
    .optional(),
    ApiArgument::switch(
        "mine",
        "Close every tab you opened with cate browser tab new",
    ),
]);
pub const BROWSER_GOTO: ApiCommand = tabs(
    "cate.browser.goto",
    &["browser", "goto"],
    "Load a URL in the tab",
)
.takes(&[TAB, ApiArgument::word("url", ANY, "url", "URL or host")])
.prints(ApiFormat::BrowserObservation);

/// An action in the page; `page_read` only looks at it.
const fn page(
    name: &'static str,
    words: &'static [&'static str],
    summary: &'static str,
    arguments: &'static [ApiArgument],
) -> ApiCommand {
    ApiCommand::control(BrowserDrive::SPEC, name, words, summary)
        .on(BROWSER)
        .takes(arguments)
        .prints(ApiFormat::BrowserObservation)
}
const fn page_read(
    name: &'static str,
    words: &'static [&'static str],
    summary: &'static str,
    arguments: &'static [ApiArgument],
) -> ApiCommand {
    ApiCommand {
        access: ApiAccess::Read,
        ..page(name, words, summary, arguments)
    }
}
pub const BROWSER_BACK: ApiCommand =
    page("cate.browser.back", &["browser", "back"], "Go back", &[TAB]);
pub const BROWSER_FORWARD: ApiCommand = page(
    "cate.browser.forward",
    &["browser", "forward"],
    "Go forward",
    &[TAB],
);
pub const BROWSER_RELOAD: ApiCommand = page(
    "cate.browser.reload",
    &["browser", "reload"],
    "Reload the page",
    &[TAB],
);
pub const BROWSER_SNAPSHOT: ApiCommand = page_read(
    "cate.browser.getAXState",
    &["browser", "snapshot"],
    "Print the accessibility tree with element ids",
    &[
        TAB,
        ApiArgument::word(
            "id",
            ApiValue::Integer {
                min: 1,
                max: u32::MAX as i64,
            },
            "id",
            "Print only this element and what is inside it (an id from an earlier snapshot, such as the main landmark)",
        )
        .optional(),
        ApiArgument::switch("screenshot", "Also save a screenshot"),
    ],
);
pub const BROWSER_SCREENSHOT: ApiCommand = page_read(
    "cate.browser.getScreenshot",
    &["browser", "screenshot"],
    "Save a screenshot of the viewport",
    &[TAB],
);
pub const BROWSER_FIND: ApiCommand = page_read(
    "cate.browser.find",
    &["browser", "find"],
    "List the elements of the page that match --role and --name",
    &[TAB, ROLE, NAME, EXACT],
)
.prints(ApiFormat::BrowserElements);
pub const BROWSER_ATTRIBUTE: ApiCommand = page_read(
    "cate.browser.getAttribute",
    &["browser", "attr"],
    "Print an attribute of an element",
    &[
        TAB,
        ELEMENT,
        ROLE,
        NAME,
        EXACT,
        ApiArgument::word(
            "attribute",
            ANY,
            "name",
            "Attribute name (href, src, value)",
        ),
    ],
);
pub const BROWSER_WAIT: ApiCommand = page_read(
    "cate.browser.waitFor",
    &["browser", "wait"],
    "Wait for text, a URL or an element state",
    &[
        TAB,
        ApiArgument::flag(
            "text",
            ApiValue::Text,
            "text",
            "Wait until the page shows this text",
        ),
        ApiArgument::flag(
            "url",
            ApiValue::Text,
            "url",
            "Wait until the URL matches this glob (**/done)",
        ),
        ApiArgument::flag(
            "element",
            ApiValue::Integer {
                min: 1,
                max: u32::MAX as i64,
            },
            "id",
            "Wait for this element to reach --state",
        ),
        ROLE,
        NAME,
        EXACT,
        ApiArgument::flag(
            "state",
            ApiValue::Choice(&[
                "visible",
                "hidden",
                "checked",
                "unchecked",
                "enabled",
                "disabled",
            ]),
            "state",
            "State the element must reach (default visible)",
        ),
        ApiArgument::flag(
            "timeout",
            ApiValue::Integer {
                min: 1,
                max: crate::browser_data_rpc::MAX_PAGE_WAIT_MS as i64,
            },
            "ms",
            "How long to wait (default 5000)",
        ),
    ],
);
pub const BROWSER_CLICK: ApiCommand = page(
    "cate.browser.click",
    &["browser", "click"],
    "Click an element (or [x,y])",
    &[
        TAB,
        ELEMENT,
        ROLE,
        NAME,
        EXACT,
        ApiArgument::flag(
            "timeout",
            ApiValue::Integer {
                min: 0,
                max: crate::browser_data_rpc::MAX_PAGE_WAIT_MS as i64,
            },
            "ms",
            "How long to wait for the element (default 5000)",
        ),
    ],
);
pub const BROWSER_HOVER: ApiCommand = page(
    "cate.browser.hover",
    &["browser", "hover"],
    "Move the mouse over an element (or [x,y])",
    &[TAB, ELEMENT, ROLE, NAME, EXACT],
);
pub const BROWSER_FILL: ApiCommand = page(
    "cate.browser.setValue",
    &["browser", "fill"],
    "Replace the text of a field",
    &[
        TAB,
        ELEMENT,
        ROLE,
        NAME,
        EXACT,
        ApiArgument::word("value", ApiValue::Text, "text", "The new text"),
    ],
);
pub const BROWSER_TYPE: ApiCommand = page(
    "cate.browser.typeText",
    &["browser", "type"],
    "Type text at the focused field",
    &[
        TAB,
        ApiArgument::rest(
            "text",
            ApiValue::Text,
            "text",
            "Text to insert at the selection",
        ),
    ],
);
pub const BROWSER_PRESS: ApiCommand = page(
    "cate.browser.pressKey",
    &["browser", "press"],
    "Press a key or shortcut (Enter, Escape, Meta+a)",
    &[
        TAB,
        ApiArgument::word("key", ANY, "key", "Key name or shortcut"),
    ],
);
pub const BROWSER_SCROLL: ApiCommand = page(
    "cate.browser.scroll",
    &["browser", "scroll"],
    "Scroll the page or an element",
    &[
        TAB,
        ApiArgument::word(
            "direction",
            ApiValue::Choice(&["up", "down", "left", "right"]),
            "direction",
            "Direction to scroll",
        ),
        ApiArgument::flag(
            "target",
            ApiValue::Element,
            "id",
            "Element (or [x,y]) to scroll; default: the viewport",
        ),
        ApiArgument::flag(
            "pages",
            ApiValue::Number { min: 0.0 },
            "pages",
            "Viewports to scroll",
        )
        .default("1"),
    ],
);
pub const BROWSER_DRAG: ApiCommand = page(
    "cate.browser.drag",
    &["browser", "drag"],
    "Drag with the mouse from one point to another",
    &[
        TAB,
        ApiArgument::word(
            "from",
            ApiValue::Point,
            "from",
            "Where to press, [x,y] in the viewport",
        ),
        ApiArgument::word("to", ApiValue::Point, "to", "Where to release, [x,y]"),
    ],
);
pub const BROWSER_SELECT_TEXT: ApiCommand = page(
    "cate.browser.selectText",
    &["browser", "select-text"],
    "Select text inside a field or element",
    &[
        TAB,
        ELEMENT,
        ROLE,
        NAME,
        EXACT,
        ApiArgument::word(
            "text",
            ANY,
            "text",
            "The text inside the element to select",
        ),
        ApiArgument::flag(
            "cursor",
            ApiValue::Choice(&["before", "after"]),
            "cursor",
            "Put the cursor before or after the text instead of selecting it",
        ),
    ],
);
pub const BROWSER_CHECK: ApiCommand = page(
    "cate.browser.setChecked",
    &["browser", "check"],
    "Check a checkbox or radio (--no-checked unchecks)",
    &[
        TAB,
        ELEMENT,
        ROLE,
        NAME,
        EXACT,
        ApiArgument::flag(
            "checked",
            ApiValue::Switch { default: true },
            "checked",
            "--no-checked to uncheck",
        ),
    ],
);
pub const BROWSER_SELECT: ApiCommand = page(
    "cate.browser.selectOption",
    &["browser", "select"],
    "Choose an option of a select by label or value",
    &[
        TAB,
        ELEMENT,
        ROLE,
        NAME,
        EXACT,
        ApiArgument::rest(
            "values",
            ApiValue::OptionValues,
            "value",
            "Option label or value, or a JSON array for a multiple select",
        ),
    ],
);
pub const BROWSER_UPLOAD: ApiCommand = page(
    "cate.browser.upload",
    &["browser", "upload"],
    "Choose files for a file input",
    &[
        TAB,
        ApiArgument::word(
            "id",
            ApiValue::UploadTarget,
            "id",
            "The file input, its label, or the button that opens the file chooser; \"chooser\" for the chooser an action opened",
        )
        .optional(),
        ROLE,
        NAME,
        EXACT,
        ApiArgument::rest(
            "files",
            ApiValue::Path,
            "file",
            "Files to upload (several for an input that takes several)",
        ),
    ],
);
pub const BROWSER_DIALOG: ApiCommand = page(
    "cate.browser.dialog",
    &["browser", "dialog"],
    "Answer the alert, confirm or prompt the page waits on",
    &[
        TAB,
        ApiArgument::word(
            "action",
            ApiValue::Choice(&["accept", "dismiss"]),
            "action",
            "accept (OK) or dismiss (Cancel)",
        ),
        ApiArgument::flag(
            "text",
            ApiValue::Text,
            "text",
            "The answer to a prompt (default: its default text)",
        ),
    ],
);
pub const BROWSER_CONSOLE: ApiCommand = page_read(
    "cate.browser.console",
    &["browser", "console"],
    "Print the page's console messages and uncaught errors",
    &[
        TAB,
        ApiArgument::flag(
            "level",
            ApiValue::Choice(&["all", "error", "warning"]),
            "level",
            "Only errors, or errors and warnings (default all)",
        ),
        LOG_LIMIT,
        ApiArgument::switch("clear", "Forget the messages after printing them"),
    ],
)
.prints(ApiFormat::BrowserConsole);
pub const BROWSER_NETWORK: ApiCommand = page_read(
    "cate.browser.network",
    &["browser", "network"],
    "Print the page's network requests",
    &[
        TAB,
        ApiArgument::switch(
            "failed",
            "Only failed requests and error statuses (4xx, 5xx)",
        ),
        ApiArgument::flag(
            "filter",
            ApiValue::Text,
            "filter",
            "Only URLs containing this text",
        ),
        LOG_LIMIT,
        ApiArgument::switch("clear", "Forget the requests after printing them"),
    ],
)
.prints(ApiFormat::BrowserNetwork);
const SIDE: ApiValue = ApiValue::Integer {
    min: 1,
    max: cate_model::MAX_BROWSER_VIEWPORT_SIDE as i64,
};
pub const BROWSER_VIEWPORT: ApiCommand = tabs(
    "cate.browser.setViewport",
    &["browser", "viewport"],
    "Set the page's viewport size",
)
.takes(&[
    TAB,
    ApiArgument::word(
        "preset",
        ApiValue::Choice(&["compact", "mobile", "desktop", "custom"]),
        "preset",
        "compact follows the panel size; custom takes --width and --height",
    ),
    ApiArgument::flag("width", SIDE, "width", "Viewport width in CSS pixels"),
    ApiArgument::flag("height", SIDE, "height", "Viewport height in CSS pixels"),
])
.prints(ApiFormat::BrowserObservation);
pub const BROWSER_RESIZE: ApiCommand = ApiCommand::control(
    ResizePanel::SPEC,
    "cate.browser.resize",
    &["browser", "resize"],
    "Resize the browser panel on its canvas",
)
.on(BROWSER)
.takes(&[
    TAB,
    ApiArgument::word("width", ApiValue::Number { min: 1.0 }, "width", "Panel width"),
    ApiArgument::word(
        "height",
        ApiValue::Number { min: 1.0 },
        "height",
        "Panel height",
    ),
]);

/// Every command and every method with an access of its own.
pub const COMMANDS: &[ApiCommand] = &[
    PANEL_LIST,
    PANEL_CLOSE,
    PANEL_TITLE,
    TARGET_CHANGE,
    TARGET_READ,
    TARGET_CLEAR,
    PANEL_CREATE,
    PANEL_GET,
    TERMINAL_READ,
    TERMINAL_SEND,
    TERMINAL_PRESS,
    TERMINAL_LOGIN_STATUS,
    TERMINAL_LOGIN_CAPTURE,
    TERMINAL_SHELL_PROFILE,
    TERMINAL_SHELL,
    TERMINAL_CONTINUE,
    TERMINAL_PREPARE,
    TERMINAL_LAUNCH,
    TERMINAL_STOP,
    TERMINAL_INSPECT,
    CONTROL_CURSOR,
    BROWSER_TABS_LIST,
    BROWSER_SELECT_TAB,
    BROWSER_OPEN_TAB,
    BROWSER_CLOSE_TAB,
    BROWSER_GOTO,
    BROWSER_BACK,
    BROWSER_FORWARD,
    BROWSER_RELOAD,
    BROWSER_SNAPSHOT,
    BROWSER_SCREENSHOT,
    BROWSER_FIND,
    BROWSER_ATTRIBUTE,
    BROWSER_WAIT,
    BROWSER_CLICK,
    BROWSER_HOVER,
    BROWSER_FILL,
    BROWSER_TYPE,
    BROWSER_PRESS,
    BROWSER_SCROLL,
    BROWSER_DRAG,
    BROWSER_SELECT_TEXT,
    BROWSER_CHECK,
    BROWSER_SELECT,
    BROWSER_UPLOAD,
    BROWSER_DIALOG,
    BROWSER_CONSOLE,
    BROWSER_NETWORK,
    BROWSER_VIEWPORT,
    BROWSER_RESIZE,
    EDITOR_OPEN,
    EDITOR_ACTIVE,
    AGENT_START,
    AGENT_TYPES,
    AGENT_LIST,
    AGENT_READ,
    AGENT_WAIT,
    AGENT_SEND,
    AGENT_WITHDRAW,
    AGENT_INTERRUPT,
    AGENT_PROMPTS,
];

/// The commands of the `cate` CLI.
pub fn cli_commands() -> impl Iterator<Item = &'static ApiCommand> {
    COMMANDS.iter().filter(|command| !command.words.is_empty())
}
