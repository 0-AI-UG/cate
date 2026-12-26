//! The Rust side of the iOS app: the client core behind a JSON contract, and
//! the C interface the app drives it through.

mod core;
mod direct;
mod ffi;
mod navigation;
mod workspace_control;
mod workspace_sync;

pub use crate::core::{Core, Event};

pub use direct::{MobileDirectInvitation, MobileDirectPairing, MobileDirectTransport};
pub use navigation::{
    InvalidMobileHistory, MobileNavigation, MobileSceneSnapshot, MobileWorkspace,
    MobileWorkspaceOpen,
};
pub use workspace_control::{
    MAX_MOBILE_FILE_BYTES, MobileAgentAttention, MobileDiffLine, MobileDiffLineKind,
    MobileFileContent, MobilePowerState, MobileReviewDiff, MobileReviewFile, MobileReviewLoad,
    MobileReviewRecord, MobileTerminalConversationInterruptPhase,
    MobileTerminalConversationInterruptReceipt, MobileTerminalConversationPromptPhase,
    MobileTerminalConversationPromptReceipt, MobileTerminalConversationPromptSnapshot,
    MobileTerminalConversationPromptState, MobileTerminalConversationSnapshot,
    MobileTerminalConversationState, MobileTerminalCopyResult, MobileTerminalFindState,
    MobileTerminalHistory, MobileTerminalHistoryAction, MobileTerminalResumeState,
    MobileTerminalState, MobileWorkspaceControl, display_path, mobile_terminal_rows,
};
pub use workspace_sync::{MobileWorkspaceSession, MobileWorkspaceSync};
