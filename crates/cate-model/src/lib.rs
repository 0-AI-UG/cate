//! Pure domain declarations and deterministic logic.

/// Product version; owned by workspace.package.version in the root manifest.
pub const PRODUCT_VERSION: &str = env!("CARGO_PKG_VERSION");
mod agents;
pub use agents::{
    AgentActivity, AgentAnswer, AgentAsk, AgentAskContent, AgentBackgroundKind,
    AgentBackgroundWork, AgentDeclaredState, AgentFileEdit, AgentHookEvent, AgentHookKind,
    AgentHookMode, AgentHookTool, AgentProvider, AgentProviderDefinition, AgentQuestion,
    AgentQuestionOption, AgentStatus, AgentStep, AgentStepLog, AgentStepState, AgentSubagent,
    AgentTold, AgentToolCall, AgentToolPhase, AgentToolUse, AgentWork, Interruptible,
    MAX_ASK_BYTES, MAX_ASK_ID_BYTES, MAX_BACKGROUND_WORK, MAX_FAILURE_CHARS, MAX_FILE_ID_BYTES,
    MAX_STEP_DETAIL_CHARS, MAX_STEP_ID_BYTES, MAX_STEP_OUTPUT_CHARS, MAX_STEP_SUBJECT_CHARS,
    MAX_SUBAGENT_DOING_CHARS, MAX_SUBAGENT_TITLE_CHARS, MAX_SUBAGENTS, PERMISSION_DETAIL_CHARS,
    RecordedAgent, TakesInterrupt, agent_tool_call, agent_tool_is_command, agent_tool_uses,
    agents_off, normalize_agent_hook, preview_type_of, step_shown, tool_name, tool_shown,
    valid_file_id, with_agent_hook_mode,
};

mod document;
pub use document::{
    AreaId, AreaPatch, AreaPort, Axis, Batch, Canvas, CanvasArea, CanvasId, CanvasItem,
    CanvasItemId, CanvasItemPatch, CanvasNode, CanvasNote, CanvasRectChange, CanvasSkill,
    CanvasSkillId, CanvasThings, Change, ClientId, Discard, Dock, DockId, Document, DocumentError,
    EpochId, MAX_ITEM_NAME, MAX_NOTE_TEXT, NewPanelIds, NodeId, NoteId, NotePatch, Operation,
    PRIMARY_WORKTREE_COLOR, Panel, PanelClosure, PanelId, PanelKind, Placement,
    PlacementRootChange, PlacementSubject, PlacementTarget, Placing, Point, Rect, Relation,
    RelationEnd, RelationId, ResizeAnchors, SKILL_HEADER, SKILL_ROW, Side, SkillPatch, SplitLayout,
    TerminalCloseReceipt, WORKTREE_COLORS, Window, WindowId, WindowPlace, Worktree, WorktreeId,
    WorktreeStatus, discards, is_workspace_folder,
};

/// Dock geometry and drag-and-drop rules.
pub mod canvas;
/// Canvas actions and their default keys.
pub mod interaction;

mod file_path;
pub use file_path::{FilePath, MAX_FILE_PATH_UNITS};

mod browser;
pub use browser::{
    BROWSER_NEW_TAB_URL, BROWSER_ZOOM_FACTORS, BrowserPanelState, BrowserTab, BrowserTabOpener,
    BrowserTabOperation, BrowserTitleLease, BrowserViewport, BrowserZoom, MAX_BROWSER_TABS,
    MAX_BROWSER_TITLE_BYTES, MAX_BROWSER_URL_BYTES, MAX_BROWSER_VIEWPORT_SIDE, valid_browser_title,
};
mod panels;
pub use panels::{
    BROWSER_DEFINITION, CANVAS_DEFINITION, DRAFT_FOLDER, EDITOR_DEFINITION, MAX_AGENT_TITLE_CHARS,
    PanelClaim, PanelDefinition, PanelOpen, PanelRegistry, PanelSize, REVIEW_DEFINITION,
    SURFACE_DEFINITION, TERMINAL_DEFINITION, TERMINAL_TITLE_OVERRIDE, agent_title, is_editor_draft,
    is_fallback_title, node_minimum, valid_agent_title,
};

/// The directional relation graph and the prompt context it makes.
pub mod relations;

/// Declared settings with scope, defaults and per-key validation.
pub mod review;
pub mod settings;
pub mod skills;

mod text;
pub mod theme;
pub use text::{
    TextActorId, TextBufferId, TextEdit, TextError, TextHistoryUsage, TextInverse, TextLimits,
    TextMergeError, TextMirror, TextReplace, TextReplaceTarget, TextSearch, TextSearchOptions,
    TextSnapshot, TextVersion, find_text, matches_search, merge_text, rebase_text_selection,
    text_splice,
};
