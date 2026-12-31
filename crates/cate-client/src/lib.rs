//! Portable UI-free client core. Native work and transport boot use injected ports.
mod checkout_names;
pub use checkout_names::{branch_at, folder_name, name_at, worktree_name};
mod closing;
mod link_targets;
pub use closing::{
    close_message, describe_losses, goes_along, move_question, switch_question,
    unsaved_switch_question,
};
pub use link_targets::{
    LinkPosition, document_worktree, file_link, is_loopback_url, split_link_position,
};
mod agent_activity_connection;
pub use agent_activity_connection::{AgentNotificationRequests, AgentNotificationSnapshot};
mod agent_conversation;
mod agent_threads;
pub use agent_threads::{
    AgentPhase, Thread, ThreadSources, ThreadWatch, WorkspaceThreads, agent_phase,
    panel_agent_entry,
};
mod computers;
pub use agent_conversation::{
    AgentConversationConnection, AgentConversationFeed, AgentThreadWatches,
    InvalidConversationUpdate, MAX_THREAD_WATCHES,
};
pub use computers::{
    ComputerKind, ComputerState, ComputerTarget, Computers, ComputersFile, LeaveVerb,
    ListedComputer, ListedWorkspace, NOT_A_PAIRING_CODE, Overlap, RECONNECT_GRACE, Redial,
    StoppingWorkspace, StoredComputer, StoredWorkspace, THIS_COMPUTER, UpdateState, computer_of,
    forget_warning, id_on_computer, lost, overlap_words, paired_key, paired_scope,
    pairing_invitation, placement_changes_at, reachable, reconnecting, remove_warning,
    stop_warning, stopping_warning, work_summary, workspace_id_on,
};
mod agent_prompt;
pub use agent_prompt::AgentPromptConnection;
mod agent_review;
pub use agent_review::{
    AgentReviewConnection, AgentReviewQuery, AgentReviewReply, MAX_REVIEW_PANELS,
};
mod bookmark_connection;
mod browser_address;
mod control_requests;
pub use bookmark_connection::{
    BookmarkChange, BookmarkConnection, BookmarkFailure, BrowserDataFailure,
};
pub use browser_address::{search_url, typed_address, typed_path, web_url};
pub use control_requests::{ControlRequests, MAX_PENDING_REQUESTS, RequestOrigin};
mod download_connection;
pub use download_connection::{
    BrowserDownloadPayload, BrowserDownloadTransfer, DownloadConnection,
};
mod history_connection;
pub use history_connection::{HistoryChange, HistoryConnection};
mod saved_passwords;
pub use saved_passwords::{SavedLogins, SavedPasswords, SavedPasswordsNews};
mod web_route;
pub use web_route::{WebRoute, web_route};
mod notification;
pub use notification::{
    AGENT_WAIT_SETTLE, AgentNotificationActivity, NotificationEvent, NotificationGate,
    NotificationSettings, SentMessages,
};
mod workspace_warnings;
pub use workspace_warnings::WorkspaceWarningRequests;
mod machine_settings;
pub use machine_settings::{
    InvalidMachineSetting, MachineSettingEdit, MachineSettings, MachineSettingsUpdate,
};
mod page_driver_connection;
pub use page_driver_connection::{PageDriverCommand, PageDriverConnection, PageDriverResult};
mod page_operation_connection;
pub use page_operation_connection::PageOperationConnection;
mod worktree_work;
pub use worktree_work::{KnownPullRequest, WorktreeStage, WorktreeWork, local_branch};
mod workspaces;
pub use workspaces::{
    MAX_WORKSPACE_HISTORY, WorkspaceHistory, WorkspaceHistoryError, reconcile_workspace,
};
mod document;
mod screen_connection;
mod terminal_screen;
pub use screen_connection::{
    MAX_CLIENT_SCREENS, ScreenBulkFetch, ScreenConnection, ScreenConnectionId,
    ScreenConnectionIssue, ScreenOutbound, ScreenRetry, ScreenViewId, ScreenViewState, TerminalFit,
    VtOutput,
};
pub use terminal_screen::{ScreenAttachment, ScreenProjection};
mod document_connection;
mod reconnect;
pub use document::{
    DOCUMENT_CHECKPOINT_VERSION, DocumentProjection, EditIssue, EditState, LayoutHistoryDirection,
    LayoutHistoryState, LocalEditId, MAX_DOCUMENT_CHECKPOINT_BYTES, PendingEdit, ProjectionError,
    WindowDocks,
};
pub use document_connection::{
    DocumentBulkFetch, DocumentBulkKind, DocumentBulkUpload, DocumentConnection,
    DocumentConnectionId, DocumentConnectionIssue, DocumentConnectionState, DocumentOutbound,
};
pub use reconnect::{
    ConnectionAttempt, ConnectionFailure, ReconnectAction, ReconnectController, ReconnectError,
    ReconnectState,
};

mod presence;
pub use presence::{PresenceAttachment, PresenceProjection, PresenceProjectionError};

mod directory_connection;
mod file_connection;
pub use directory_connection::{
    DirectoryAttachment, DirectoryConnection, DirectoryConnectionIssue, DirectoryFailure,
    DirectoryFailureReason, DirectoryListingId, DirectoryListingIds, DirectoryOutbound,
    DirectoryPage, DirectoryState, DirectoryWatchRetry, ListedDirectory,
};
mod presence_connection;
mod trust_connection;
pub use file_connection::{
    FileAttachment, FileBulkFetch, FileBytes, FileConnection, FileConnectionIssue, FileOutbound,
    FileReadFailure, FileReadId, FileReadResult,
};
pub use presence_connection::{
    PresenceConnection, PresenceConnectionIssue, PresenceConnectionState, PresenceOutbound,
    PresenceView,
};
pub use trust_connection::{
    TrustAttachment, TrustConnection, TrustConnectionIssue, TrustDecisionFailure,
    TrustDecisionResult, TrustOutbound, TrustRetry, TrustState,
};

mod session_connection;
mod terminal_connection;
pub use session_connection::{
    SessionActionFailure, SessionActionId, SessionActionOutcome, SessionActionResult,
    SessionAttachment, SessionConnection, SessionOutbound, SessionRetry,
};
pub use terminal_connection::{
    MAX_QUEUED_TERMINAL_INPUT, MAX_TERMINAL_INTENTS, TerminalAttachment, TerminalConnection,
    TerminalConnectionIssue, TerminalFailure, TerminalIntentId, TerminalIntentKind,
    TerminalOutbound, TerminalResult, TerminalRetry, TerminalRetryKind,
};

mod terminal_input;
pub use terminal_input::{
    TerminalEncodingError, TerminalInputEvent, TerminalKey, TerminalKeyEvent, TerminalKeyPhase,
    encode_terminal_input, modifiers as terminal_modifiers,
};

mod terminal_mouse;
pub use terminal_mouse::{
    TerminalMouseAction, TerminalMouseButton, TerminalMouseEvent, TerminalWheelDirection,
};

mod terminal_text_connection;
pub use terminal_text_connection::{
    TerminalTextAttachment, TerminalTextBulkFetch, TerminalTextBytes, TerminalTextConnection,
    TerminalTextFailure, TerminalTextIssue, TerminalTextOutbound, TerminalTextReadId,
    TerminalTextResult, TerminalTextRetry,
};
mod terminal_selection;
pub use terminal_selection::TerminalSelectionAnchor;

mod terminal_search;
pub use terminal_search::{
    TerminalSearchAttachment, TerminalSearchConnection, TerminalSearchFailure, TerminalSearchId,
    TerminalSearchIssue, TerminalSearchOutbound, TerminalSearchResult,
};

mod text_capture;
pub use text_capture::{CapturedText, verify_text_capture};

mod review_history;
pub use review_history::{ReviewHistory, review_hunks, reviews};

mod editor_connection;
pub use editor_connection::{
    EditorCapture, EditorCommand, EditorConnection, EditorFailure, EditorHistoryDirection,
    EditorHistoryState, EditorIssue, EditorResult, EditorValue,
};

mod editor_watch;
pub use editor_watch::{EditorWatch, EditorWatchUpdate};
mod runtime_update;
pub use runtime_update::{
    RuntimeUpdateOrder, runtime_release_is_older, runtime_repair_order, runtime_update_confirmed,
    runtime_update_order,
};

mod workspace_search;
pub use workspace_search::{
    WorkspaceSearchAttachment, WorkspaceSearchConnection, WorkspaceSearchFailure,
    WorkspaceSearchId, WorkspaceSearchIds, WorkspaceSearchIssue, WorkspaceSearchOutbound,
    WorkspaceSearchUpdate,
};

mod repository_review;
pub use repository_review::{RepositoryReview, RepositoryReviewRequest, ReviewRequestId};

mod review_diff_rows;
pub use review_diff_rows::{
    REVIEW_DIFF_PAGE_ROWS, ReviewDiffLine, ReviewDiffPage, ReviewDiffRow, ReviewDiffRows,
    ReviewDiffRowsError,
};
