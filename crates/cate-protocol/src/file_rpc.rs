use crate::{
    BulkHandle,
    repository_rpc::{DiffRequest, WorktreeRepositorySelection, valid_repository_checkout},
};
pub use cate_model::{FilePath, MAX_FILE_PATH_UNITS};
use serde::{Deserialize, Serialize};

pub mod search;
pub mod text;
pub mod watch;

pub const MAX_FILE_READ_BYTES: u32 = 8 * 1024 * 1024;
pub const MAX_FILE_PDF_CAPTURE_BYTES: u32 = 32 * 1024 * 1024;
pub const MAX_DIRECTORY_ENTRIES: usize = 128;
pub const MAX_DIRECTORY_NAME_UNITS: usize = 32 * 1024;
/// A listing holds at most this many pages. The runtime keeps the entries of
/// every page it listed for observed entry actions, which cite the last page.
/// Maximum pages of entry observations kept for one displayed group.
pub const MAX_DIRECTORY_PAGES: u64 = 80;
/// Each Files view holds its own directory listing, workspace search and
/// text, listing and path watches. A connection can also keep one directory
/// cursor for refreshing cached rows.
pub const MAX_FILE_VIEWS: usize = 32;

crate::rpc::methods! {
    include [];
    Read, READ, "files.read", FileReadRequest => BulkHandle, Workspace, 10000;
    ReadWorktree, READ_WORKTREE, "files.readWorktree", WorktreeFileReadRequest => BulkHandle, Workspace, 10000;
    ReadHandoff, READ_HANDOFF, "files.readHandoff", HandoffFileReadRequest => BulkHandle, Workspace, 10000;
    ReadAgentFile, READ_AGENT_FILE, "files.readAgentFile", AgentFileRequest => BulkHandle, Workspace, 30000;
    ReadRepositorySides, READ_REPOSITORY_SIDES, "files.readRepositorySides", RepositorySidesReadRequest => BulkHandle, Workspace, 30000;
    ServeUrl, SERVE_URL, "files.serveUrl", FilePath => String, Workspace, 10000;
    RealPaths, REAL_PATHS, "files.realPaths", Vec<FilePath> => Vec<FilePath>, Workspace, 5000;
    CapturePdf, CAPTURE_PDF, "files.pdf.capture", FilePdfCaptureRequest => BulkHandle, Workspace, 10000;
    Release, RELEASE, "files.release", BulkHandle => bool, Workspace, 1000;
    List, LIST, "files.list", FileListRequest => FileListPage, Workspace, 10000;
    CreateDirectory, CREATE_DIRECTORY, "files.createDirectory", CreateEntryRequest => FilePath, Workspace, 5000;
    CreateFile, CREATE_FILE, "files.createFile", CreateEntryRequest => FilePath, Workspace, 5000;
    RenameEntry, RENAME_ENTRY, "files.renameEntry", RenameEntryRequest => FilePath, Workspace, 5000;
    MoveEntry, MOVE_ENTRY, "files.moveEntry", MoveEntryRequest => FilePath, Workspace, 5000;
    CopyEntry, COPY_ENTRY, "files.copyEntry", CopyEntryRequest => FilePath, Workspace, 60000;
    RemoveEntry, REMOVE_ENTRY, "files.removeEntry", RemoveEntryRequest => FilePath, Workspace, 10000;
    PrepareImport, IMPORT_PREPARE, "files.import.prepare", ImportFileRequest => BulkHandle, Workspace, 5000;
    CommitImport, IMPORT_COMMIT, "files.import.commit", BulkHandle => FilePath, Workspace, 10000;
    CloseListing, CLOSE_LISTING, "files.closeListing", FileListingId => bool, Workspace, 1000;
    WatchListing, WATCH_LISTING, "files.watchListing", FileListingId => FileListingNotice, Workspace, 6000;
    WatchPaths, WATCH_PATHS, "files.watchPaths", watch::Request => watch::Snapshot, Workspace, 6000;
    Search, SEARCH, "files.search", search::Search => search::SearchResult, Workspace, 10000;
    SearchStart, SEARCH_START, "files.search.start", search::Start => u64, Workspace, 5000;
    SearchPoll, SEARCH_POLL, "files.search.poll", search::Poll => search::Batch, Workspace, 5000;
    SearchCancel, SEARCH_CANCEL, "files.search.cancel", search::Cancel => bool, Workspace, 1000;
    ListText, LIST_TEXT, "files.text.list", text::List => text::CatalogPage, Workspace, 10000;
    OpenText, OPEN_TEXT, "files.text.open", text::Open => text::Head, Workspace, 10000;
    OpenWorktreeText, OPEN_WORKTREE_TEXT, "files.text.openWorktree", text::OpenWorktree => text::OpenedWorktree, Workspace, 10000;
    OpenHandoffText, OPEN_HANDOFF_TEXT, "files.text.openHandoff", FileHandoff => text::Head, Workspace, 10000;
    TextHead, TEXT_HEAD, "files.text.head", text::Buffer => text::Head, Workspace, 10000;
    WatchText, WATCH_TEXT, "files.text.watch", text::Watch => text::WatchReply, Workspace, 6000;
    CaptureText, CAPTURE_TEXT, "files.text.capture", text::Buffer => text::Capture, Workspace, 10000;
    EditText, EDIT_TEXT, "files.text.edit", text::Edit => text::Head, Workspace, 10000;
    ReplaceText, REPLACE_TEXT, "files.text.replace", text::Replace => text::Head, Workspace, 10000;
    InvertText, INVERT_TEXT, "files.text.invert", text::Invert => text::Head, Workspace, 10000;
    RefreshText, REFRESH_TEXT, "files.text.refresh", text::Buffer => text::Head, Workspace, 10000;
    ResolveText, RESOLVE_TEXT, "files.text.resolve", text::Resolve => text::Head, Workspace, 10000;
    PrepareTextSave, PREPARE_TEXT_SAVE, "files.text.prepareSave", text::PrepareSave => text::SaveInfo, Workspace, 10000;
    SaveText, SAVE_TEXT, "files.text.save", text::Save => text::Saved, Workspace, 10000;
    ReconcileTextSave, RECONCILE_TEXT_SAVE, "files.text.reconcileSave", text::Save => text::Saved, Workspace, 10000;
    CloseText, CLOSE_TEXT, "files.text.close", text::Close => bool, Workspace, 10000;

}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateEntryRequest {
    pub parent: FilePath,
    pub name: FilePath,
}

impl CreateEntryRequest {
    pub fn destination(&self) -> Option<FilePath> {
        self.parent.join_name(&self.name)
    }
}

/// Reserve an immutable, create-only file import on this workspace connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportFileRequest {
    pub operation: u64,
    pub destination: CreateEntryRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<FileSourcePage>,
    pub length: u64,
    pub sha256: [u8; 32],
}

impl ImportFileRequest {
    pub fn destination(&self) -> Option<FilePath> {
        if self.operation == 0
            || self.length > u64::from(MAX_FILE_READ_BYTES)
            || self
                .observed
                .is_some_and(|page| page.listing == 0 || page.page == 0)
        {
            return None;
        }
        self.destination.destination()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameEntryRequest {
    pub parent: FilePath,
    pub name: FilePath,
    pub new_name: FilePath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<FileSourcePage>,
}

impl RenameEntryRequest {
    pub fn paths(&self) -> Option<(FilePath, FilePath)> {
        let source = self.parent.join_name(&self.name)?;
        let destination = self.parent.join_name(&self.new_name)?;
        (source != destination).then_some((source, destination))
    }
}

/// Permanently remove one listed file or directory, with its contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveEntryRequest {
    pub entry: CreateEntryRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<FileSourcePage>,
}

impl RemoveEntryRequest {
    pub fn path(&self) -> Option<FilePath> {
        self.entry.destination()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveEntryRequest {
    pub source: CreateEntryRequest,
    pub destination: CreateEntryRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<FileSourcePage>,
}

/// Copy a file, or a folder with its contents, into `folder` of the same
/// workspace. The reply is the copy's path, under the first free name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopyEntryRequest {
    pub source: FilePath,
    pub folder: FilePath,
}

/// A directory page used to choose a file operation's source or destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSourcePage {
    pub listing: u64,
    pub page: u64,
}

impl MoveEntryRequest {
    pub fn paths(&self) -> Option<(FilePath, FilePath)> {
        let source = self.source.destination()?;
        let destination = self.destination.destination()?;
        (source != destination).then_some((source, destination))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileListRequest {
    pub listing: u64,
    /// `.` lists the configured root. All other paths remain relative.
    pub path: FilePath,
    /// None starts a new listing. A continuation names the preceding page.
    pub after: Option<u64>,
}
impl FileListRequest {
    pub fn valid(&self) -> bool {
        self.listing != 0 && self.path.within_limit() && self.after != Some(0)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileListingId {
    /// Close permanently retires this ID and older work in this connection.
    /// Its boolean response says whether it matched the current cached listing;
    /// false still prevents queued work from opening this retired ID later.
    pub listing: u64,
}
/// A signal to obtain a fresh listing and reconcile. It carries no path data
/// and remains changed until the subscriber replaces or closes its listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileListingNotice {
    pub changed: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileEntryKind {
    File,
    Directory,
    Symlink,
    Other,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub name: FilePath,
    pub kind: FileEntryKind,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileListPage {
    pub listing: u64,
    pub page: u64,
    pub entries: Vec<FileEntry>,
    pub complete: bool,
}
impl FileListPage {
    pub fn valid(&self) -> bool {
        let mut names = std::collections::BTreeSet::new();
        self.listing != 0
            && self.page != 0
            && self.entries.len() <= MAX_DIRECTORY_ENTRIES
            && (self.complete || !self.entries.is_empty())
            && self.entries.iter().all(|entry| {
                entry.name.is_name()
                    && names.insert(&entry.name)
                    && self.entries.first().is_none_or(|first| {
                        std::mem::discriminant(&first.name) == std::mem::discriminant(&entry.name)
                    })
            })
            && self
                .entries
                .iter()
                .map(|entry| entry.name.units())
                .sum::<usize>()
                <= MAX_DIRECTORY_NAME_UNITS
    }
}

/// The refusal of an import or a new entry whose name is already taken.
pub const ENTRY_OCCUPIED: &str = "entry destination occupied";

/// A file an agent's conversation shows, for its preview: an image whole (up
/// to `MAX_AGENT_IMAGE_BYTES`), the start of a text. Any other id is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentFileRequest {
    /// As `FileReadRequest::read`.
    pub read: u64,
    pub terminal: crate::external_api::TerminalResource,
    /// From a message's files or a step's file.
    pub id: String,
    /// The subagent whose chat shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    /// How long an image's longer side needs to be; a larger one may come
    /// smaller, maybe as another image type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pixels: Option<u32>,
}
impl AgentFileRequest {
    pub fn valid(&self) -> bool {
        self.read != 0
            && self.terminal.valid()
            && cate_model::valid_file_id(&self.id)
            && self.max_pixels != Some(0)
            && self
                .subagent
                .as_deref()
                .is_none_or(cate_model::valid_file_id)
    }
}
pub const MAX_AGENT_IMAGE_BYTES: u32 = 20 * 1024 * 1024;
/// A preview shows the start of a text.
pub const MAX_AGENT_TEXT_BYTES: u32 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileReadRequest {
    /// Positive, increasing within the admitted control connection. An exact
    /// retry reuses the last immutable capture until release or expiry.
    pub read: u64,
    pub path: FilePath,
    pub max_bytes: u32,
    /// When supplied, `path` must be the exact joined path of a regular file
    /// listed by the cited directory listing, whose last page it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<FileSourcePage>,
}
impl FileReadRequest {
    pub fn valid(&self) -> bool {
        self.read != 0
            && self.path.within_limit()
            && self.max_bytes <= MAX_FILE_READ_BYTES
            && self
                .observed
                .is_none_or(|source| source.listing != 0 && source.page != 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeFileReadRequest {
    /// Shares the connection's file capture sequence.
    pub read: u64,
    pub checkout: WorktreeRepositorySelection,
    /// Path relative to the selected checkout.
    pub path: FilePath,
    pub max_bytes: u32,
}

impl WorktreeFileReadRequest {
    pub fn valid(&self) -> bool {
        self.read != 0
            && valid_repository_checkout(Some(&self.checkout))
            && self.path.is_relative_file()
            && self.max_bytes <= MAX_FILE_READ_BYTES
    }
}

/// Native entry identities observed by the source before workspace navigation.
/// The destination verifies them in its own capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileHandoff {
    pub path: FilePath,
    /// Device and inode of the destination workspace root.
    pub directory: [u64; 2],
    /// Device and inode of the exact regular file.
    pub file: [u64; 2],
}

impl FileHandoff {
    pub fn valid(&self) -> bool {
        self.path.within_limit()
            && self.path.is_relative_file()
            && self.directory[1] != 0
            && self.file[1] != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoffFileReadRequest {
    pub read: u64,
    pub proof: FileHandoff,
    pub max_bytes: u32,
}

impl HandoffFileReadRequest {
    pub fn valid(&self) -> bool {
        self.read != 0 && self.proof.valid() && self.max_bytes <= MAX_FILE_READ_BYTES
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositorySidesReadRequest {
    pub read: u64,
    pub checkout: Option<WorktreeRepositorySelection>,
    pub diff: DiffRequest,
}

impl RepositorySidesReadRequest {
    pub fn valid(&self) -> bool {
        let valid_path = |path: &FilePath| path.within_limit() && path.is_relative_file();
        self.read != 0
            && valid_repository_checkout(self.checkout.as_ref())
            && valid_path(&self.diff.path)
            && self.diff.previous_path.as_ref().is_none_or(valid_path)
    }
}

/// Capture an exact listed PDF for the bounded private preview. The ID shares
/// the ordinary read sequence. The page is mandatory for this operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePdfCaptureRequest {
    pub id: u64,
    pub path: FilePath,
    pub observed: FileSourcePage,
}

impl FilePdfCaptureRequest {
    pub fn valid(&self) -> bool {
        self.id != 0
            && self.observed.listing != 0
            && self.observed.page != 0
            && self.path.within_limit()
            && self.path.is_pdf()
    }
}
