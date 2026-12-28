mod document;
pub(crate) use document::{AGENT_START_CLIENT, GUARD_BUSY, ReservedWorktrees};
pub use document::{
    DocumentCommit, DocumentGuard, DocumentHandle, DocumentInitial, DocumentResumeSubscription,
    DocumentSubscription, DocumentTask, WorktreeBindingReservation,
};

mod departures;
pub(crate) use departures::{ClientConnection, Departures};
mod presence;
pub use presence::{PresenceError, PresenceOwner, PresenceSession};
mod files;
pub(crate) use files::{DirectoryEvents, FileOwner, native_path};
mod machine;
pub use crate::machine_settings::{MachineSettings, SettingsView};
pub(crate) use machine::this_machine;
mod power;
pub(crate) mod tunnel;
pub(crate) use power::{Computer, LidTools, PowerHandle, PowerOwner, follow_demand};
mod trust;
pub(crate) use trust::CallerScope;
pub(crate) use trust::CallerTargetError;
pub(crate) use trust::ConversationFeeds;
pub(crate) use trust::HookPeer;
pub(crate) use trust::TerminalLaunchScope;
pub(crate) use trust::TrustedHistoricalUsage;
pub(crate) use trust::process_directory;
pub(crate) use trust::{
    AgentClis, MovingAgent, ProcessLifetime, TerminalProcessLaunch, TerminalWork,
};
pub(crate) use trust::{
    CaptureFailure, CaptureOptions, CaptureOutput, MAX_CAPTURE_BYTES, MAX_CAPTURE_TIME,
};
pub(crate) use trust::{KEPT_AGENT, ReturnedAgent};
pub use trust::{
    MAX_PTY_IO_BYTES, MAX_TRUSTED_PROCESSES, TrustError, TrustHandle, TrustOwner,
    TrustedHistoricalCodexUsage, TrustedProcess, TrustedProcessError, TrustedProcessId,
    TrustedProcessSpec, TrustedProcessStatus,
};
pub(crate) use trust::{PromptSkills, SkillRead};
