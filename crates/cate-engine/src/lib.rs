//! Explicit engine construction. Constructors perform no resource startup.
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use std::{io, path::Path};
#[cfg(unix)]
mod runtime;
#[cfg(unix)]
pub use runtime::RuntimeEndpoint;
#[cfg(unix)]
mod server;
#[cfg(unix)]
pub use server::{DirectPairingInvitation, DirectRuntimeAccess, LocalServeReport};
mod agent_client;
#[cfg(unix)]
mod checkout_copies;
mod push;
pub use push::{
    ConnectPush, PushDelivery, PushEvent, PushRegistrationError, PushSender, PushService,
};
#[cfg(unix)]
mod devices;
mod editor_drafts;
#[cfg(unix)]
pub use devices::{LocalClient, LocalDeviceRegistry};
#[cfg(unix)]
mod browser_data_rpc;
#[cfg(unix)]
pub mod browser_passwords;
#[cfg(unix)]
mod document_rpc;
#[cfg(unix)]
mod file_rpc;
#[cfg(unix)]
mod presence_rpc;
#[cfg(unix)]
mod runtime_rpc;
#[cfg(unix)]
mod screen_publisher;
#[cfg(unix)]
mod screen_rpc;
mod terminal_holders;
#[cfg(unix)]
pub use screen_rpc::{
    MAX_SCREEN_RETAINED_BYTES, MAX_SCREEN_VIEWERS, SCREEN_SCRATCH_BYTES, ScreenFeedMonitor,
    ScreenFeedUsage,
};
#[cfg(unix)]
#[path = "services/agent_hooks.rs"]
mod agent_hooks;
#[path = "services/agent_usage.rs"]
mod agent_usage;
#[cfg(unix)]
pub use agent_usage::{
    CodexUsageScan, HistoricalCodexUsage, HistoricalUsageIncrement, UsageScanBatch,
};
pub use agent_usage::{
    UsageAggregationError, UsageBucket, UsagePrices, UsageRate, UsageRecord, UsageTokens,
    aggregate_agent_usage,
};
#[cfg(unix)]
mod caller_rpc;
#[cfg(unix)]
mod terminal_rpc;
#[cfg(unix)]
mod terminal_screen;
#[cfg(unix)]
pub use screen_publisher::ScreenPublisher;
#[cfg(unix)]
mod trust_rpc;
#[cfg(unix)]
pub use document_rpc::DocumentService;
#[cfg(unix)]
pub use terminal_screen::{
    MAX_MANAGED_TERMINALS, TerminalOptions, TerminalPalette, TerminalScreenError, TerminalSnapshot,
};
#[cfg(unix)]
mod bulk_resources;
#[cfg(unix)]
pub use bulk_resources::{
    BulkCapture, BulkPublication, BulkPublisher, BulkRead, BulkResourceError, BulkResourceUsage,
    BulkResources, BulkSession, BulkTicketSource, BulkUpload, BulkUploaded,
};
#[cfg(unix)]
pub use cate_foundation::WorkspaceOverlap;
#[cfg(unix)]
mod machine_settings;
mod workspace;
#[cfg(unix)]
mod workspace_notifications;
#[cfg(unix)]
mod workspace_runtime;
#[cfg(unix)]
mod workspace_thread;
pub(crate) use workspace::TerminalWork;
#[cfg(unix)]
pub use workspace::{
    DocumentCommit, DocumentGuard, DocumentHandle, DocumentInitial, DocumentResumeSubscription,
    DocumentSubscription, DocumentTask, MAX_PTY_IO_BYTES, MAX_TRUSTED_PROCESSES, MachineSettings,
    PresenceError, PresenceOwner, PresenceSession, SettingsView, TrustError, TrustHandle,
    TrustOwner, TrustedHistoricalCodexUsage, TrustedProcess, TrustedProcessError, TrustedProcessId,
    TrustedProcessSpec, TrustedProcessStatus, WorktreeBindingReservation,
};
#[cfg(unix)]
mod direct_access_rpc;
#[cfg(unix)]
mod direct_identity;
#[cfg(unix)]
pub use direct_identity::read_direct_host_key;
#[cfg(unix)]
mod direct_network;
#[cfg(unix)]
mod local_runtime;
#[cfg(unix)]
mod machine_daemon;
#[cfg(unix)]
mod machine_runtime;
#[cfg(unix)]
mod network_home;
#[cfg(unix)]
pub use machine_daemon::folders::reply as folder_reply;
#[cfg(unix)]
pub use machine_daemon::{ComposeWorkspace, Composing, MachineDaemon, MachineReady};
#[cfg(unix)]
mod machine_socket;
#[cfg(unix)]
mod repository;
#[cfg(unix)]
mod skills;
#[cfg(unix)]
pub use local_runtime::LocalRuntime;
#[cfg(unix)]
mod bridge;
#[cfg(unix)]
pub use bridge::connect_or_start_local;
#[cfg(unix)]
mod panels;
#[cfg(unix)]
pub use panels::PanelDocumentGuard;
mod api;
pub use api::VersionService;
mod epoch;
pub use epoch::{EpochSource, OsEpochSource};

#[derive(Debug)]
pub struct EngineConfig {
    pub runtime: WorkspacePaths,
    pub data: DataPaths,
    #[cfg(unix)]
    bundled_skill_root: Option<std::path::PathBuf>,
    #[cfg(unix)]
    github_stand_in: Option<u16>,
    #[cfg(unix)]
    github_credential: Option<std::sync::Arc<repository::pull_request::GitHubCredential>>,
    #[cfg(unix)]
    git_silence: Option<std::time::Duration>,
    #[cfg(unix)]
    browser_passwords: Option<std::sync::Arc<browser_passwords::PasswordStore>>,
    #[cfg(target_os = "macos")]
    bonjour_helper: Option<std::path::PathBuf>,
    /// Set for a workspace the machine serves: it takes a lease instead of
    /// binding a socket of its own.
    #[cfg(unix)]
    machine: Option<machine_runtime::MachineLink>,
}

impl EngineConfig {
    pub fn new(workspace: &Path, data_root: &Path) -> io::Result<Self> {
        let data = DataPaths::new(data_root)?;
        Ok(Self {
            runtime: WorkspacePaths::new(workspace, &data)?,
            data,
            #[cfg(unix)]
            bundled_skill_root: None,
            #[cfg(unix)]
            github_stand_in: None,
            #[cfg(unix)]
            github_credential: None,
            #[cfg(unix)]
            git_silence: None,
            #[cfg(unix)]
            browser_passwords: None,
            #[cfg(target_os = "macos")]
            bonjour_helper: None,
            #[cfg(unix)]
            machine: None,
        })
    }

    #[cfg(unix)]
    pub fn with_bundled_skill_root(mut self, root: &Path) -> io::Result<Self> {
        self.bundled_skill_root = Some(self.runtime.external_data_directory(root)?);
        Ok(self)
    }

    /// Read skills from a server on this machine in place of GitHub, for tests.
    #[cfg(unix)]
    pub fn with_github_stand_in(mut self, port: u16) -> Self {
        self.github_stand_in = Some(port);
        self
    }

    /// Load an explicitly supplied private credential for one GitHub repository.
    #[cfg(unix)]
    pub fn with_github_credential_file(mut self, path: &Path) -> io::Result<Self> {
        self.github_credential = Some(std::sync::Arc::new(
            repository::pull_request::GitHubCredential::from_file(path, self.runtime.workspace())?,
        ));
        Ok(self)
    }

    /// Stop Git that runs the user's hooks once it wrote nothing for `silence`,
    /// instead of after two minutes.
    #[cfg(unix)]
    pub fn with_git_silence(mut self, silence: std::time::Duration) -> Self {
        self.git_silence = Some(silence);
        self
    }

    /// Keep saved Browser passwords in `vault`. Items are named by this
    /// workspace's browser profile id, `local-<runtime id>`, the profile the
    /// desktop opens for a local workspace. Without a vault the password
    /// methods are unavailable.
    #[cfg(unix)]
    pub fn with_browser_passwords(
        mut self,
        vault: Box<dyn browser_passwords::PasswordVault>,
    ) -> io::Result<Self> {
        let profile = format!("local-{}", self.runtime.runtime_id());
        self.browser_passwords = Some(std::sync::Arc::new(browser_passwords::PasswordStore::new(
            vault, &profile,
        )?));
        Ok(self)
    }
}

#[cfg(unix)]
mod terminal_shell;
#[cfg(unix)]
pub use terminal_shell::{
    MAX_SHELL_CANDIDATES, ShellCandidate, ShellLaunchReply, ShellLaunchRequest, ShellProfileError,
    ShellRejection, ShellResolution, ShellSource, TerminalShellProfile,
};
#[cfg(unix)]
mod computer_agents;
#[cfg(unix)]
pub use computer_agents::ComputerConfig;
#[cfg(unix)]
mod terminal_sessions;
#[cfg(unix)]
pub use terminal_sessions::{
    AgentLaunch, AgentLaunchProfile, CodexApproval, LoginCaptureFailure, LoginCaptureOutcome,
    LoginCaptureRequest, LoginCaptureSummary, MAX_TERMINAL_SESSIONS, TerminalSessionError,
    TerminalSessionId, TerminalSessionInfo, TerminalSessionState, TerminalSessions,
    read_codex_approval,
};

#[cfg(unix)]
mod text_buffers;
#[cfg(unix)]
pub use text_buffers::{
    TextBufferError, TextBufferOptions, TextBuffers, TextConflictResolution, TextDiskVersion,
    TextFileSnapshot, TextSaveInfo, TextSaveOutcome, TextSaveStatus,
};
