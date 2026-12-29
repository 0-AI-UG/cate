//! Shared I/O primitives with no workspace business logic.
#[cfg(unix)]
mod confined_directory;
pub mod paths;
/// The Rust beta's own identity: it stands beside the Electron app `Cate`
/// (`com.cate.app`) and never replaces it. The browser broker's Objective-C
/// sources under `native/browser-broker` name it too.
pub const APP_NAME: &str = "Cate Beta";
pub const APP_IDENTIFIER: &str = "com.cate.app.beta";
pub const APP_BUNDLE: &str = "Cate Beta.app";
/// The bundle of an update that waits to replace [`APP_BUNDLE`].
pub const STAGED_APP_BUNDLE: &str = "Cate Beta-next.app";
#[cfg(unix)]
pub use confined_directory::{
    ConfinedAppendPin, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory,
    ConfinedDirectoryPublisher, ConfinedFile, ConfinedFileWriter, ConfinedRemoval, ConfinedRename,
    ConfinedRenameFailure, DirectoryCopyLimits, DirectoryEntry, DirectoryEntryKind,
    DirectoryListing, DirectoryObservation, DirectoryOrder, DirectoryPage, FileContentVersion,
    FileReplacement, FileReplacementState,
};
#[cfg(unix)]
mod open_files;
#[cfg(unix)]
pub use open_files::raise_open_files;
mod random;
pub use random::fill_random;
mod signing;
pub use signing::{SecretKeyDer, SigningError, SigningKey, device_id, verify_signature};
#[cfg(unix)]
mod private_directory;
#[cfg(unix)]
pub use private_directory::prepare_private_directory;
#[cfg(unix)]
mod file_lock;
#[cfg(unix)]
pub use file_lock::{FileLockMode, PrivateFileLock, retry_file_lock};
#[cfg(unix)]
mod state;
#[cfg(unix)]
pub use state::{
    Corruption, External, JsonStore, Load, StoreError, open_unlinked_file,
    remove_stale_state_temporaries,
};
#[cfg(unix)]
mod workspace_registry;
#[cfg(unix)]
mod workspace_stop;
#[cfg(unix)]
pub use workspace_registry::{
    WorkspaceOverlap, WorkspaceStartupRegistry, active_workspaces, inspect_workspace_overlap,
};
#[cfg(unix)]
pub use workspace_stop::{
    WorkspaceStopped, clear_workspace_stop, read_workspace_stop, record_workspace_stop,
};

#[cfg(unix)]
mod process_session;
#[cfg(unix)]
pub use process_session::begin_detached_session;
#[cfg(unix)]
mod local_runtime_command;
#[cfg(unix)]
mod native_pty;
#[cfg(unix)]
pub use local_runtime_command::{
    INSTALLED_BONJOUR_HELPER_ENV, check_local_runtime_configuration, local_runtime_command,
    machine_runtime_command, prepare_machine_socket,
};
#[cfg(unix)]
pub use native_pty::{NativePty, NativePtySize};
#[cfg(target_os = "macos")]
pub use portable_pty::{NativeProcessIdentity, NativeProcessPeer};
#[cfg(unix)]
mod engine_archive;
#[cfg(unix)]
pub use engine_archive::{
    ENGINE_ARCHIVE_FILE, ENGINE_ARCHIVE_NOTICES, ENGINE_SKILL_CATALOG, EngineArchiveCache,
    EngineArchiveManifest, EngineArchiveStage, EngineSkillBundle, INSTALLED_SKILL_ROOT_ENV,
    MAX_ENGINE_ARCHIVE_NOTICE_BYTES, StagedEngineArchive, VerifiedEngineArchive,
    bundled_engine_assets, engine_archive_header, engine_archive_signing_message,
    installed_engine_skills, open_archive_directory, package_engine_skills,
    verify_engine_archive_notices,
};
#[cfg(unix)]
mod engine_feed;
#[cfg(unix)]
pub use engine_feed::{
    EngineFeedManifest, EngineReleaseChannel, VerifiedEngineFeed, engine_feed_signing_message,
};
#[cfg(unix)]
mod engine_install;
#[cfg(unix)]
mod engine_probe;
#[cfg(unix)]
pub use engine_install::{
    EngineInstallError, EnginePruneReport, EngineReleaseIdentity, EngineReleaseManifest,
    EngineRetirement, InstalledEngine, InstalledEngineUse, MAX_ENGINE_BINARY_BYTES,
    MAX_ENGINE_MANIFEST_BYTES, VerifiedEngineRelease, engine_release_signing_message,
    prepare_engine_release, prune_engine_installations,
};
#[cfg(unix)]
pub use engine_probe::version_output as probe_trusted_version;

mod app_feed;
pub use app_feed::{
    APP_DOWNLOAD_PAGE, APP_RELEASE_REPOSITORY, APP_RELEASE_TAG, app_download_url, app_feed_names,
};

mod hashing;
pub use hashing::{hmac_sha256, sha256_hex, sha256_hex_digest, sha256_reader, verify_hmac_sha256};

#[cfg(target_os = "macos")]
mod app_lease;
#[cfg(target_os = "macos")]
pub use app_lease::{ManagedAppLease, managed_app_exchange, managed_app_launch};
#[cfg(target_os = "macos")]
pub mod macos_app_update;

mod text_replica;
pub use text_replica::{TextCheckpoint, TextReplica, TextSeed};
