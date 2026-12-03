//! Native mobile bridge. UniFFI exports are pending.

mod direct;
mod navigation;
mod workspace_control;
mod workspace_sync;

pub use direct::{MobileDirectInvitation, MobileDirectPairing, MobileDirectTransport};
pub use navigation::{
    InvalidMobileHistory, MobileNavigation, MobileSceneSnapshot, MobileWorkspace,
    MobileWorkspaceOpen,
};
pub use workspace_control::{
    MobilePowerState, MobileTerminalConversationInterruptPhase,
    MobileTerminalConversationInterruptReceipt, MobileTerminalConversationPromptPhase,
    MobileTerminalConversationPromptReceipt, MobileTerminalConversationPromptSnapshot,
    MobileTerminalConversationPromptState, MobileTerminalConversationSnapshot,
    MobileTerminalConversationState, MobileTerminalCopyResult, MobileTerminalFindState,
    MobileTerminalHistory, MobileTerminalHistoryAction, MobileTerminalResumeState,
    MobileTerminalState, MobileWorkspaceControl, mobile_terminal_rows,
};
pub use workspace_sync::{MobileWorkspaceSession, MobileWorkspaceSync};
