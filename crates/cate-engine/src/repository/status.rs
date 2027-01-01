use super::{
    MAX_GIT_METADATA_BYTES, MAX_GIT_METADATA_DEPTH, MAX_GIT_METADATA_ENTRIES, RepositoryRead,
    combined, comparison, error, native, unverifiable,
    user_git::{HostedGit, WorkingChange, WorkingRow},
    valid_repository_path,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        BranchPosition, ChangeArea, ChangeKind, ChangedFile, ChangedFileList, Comparison, DiffSide,
        FileStatus, MAX_DIFF_SIDE_BYTES, MAX_STATUS_CHANGES, RepositoryStatus,
        comparison_line_chars,
    },
};
use gix::{
    bstr::{BStr, BString},
    diff::index::ChangeRef,
    index::entry::Mode,
    status::{
        index_worktree::Options,
        plumbing::{
            index_as_worktree::{
                Change, EntryStatus,
                traits::{CompareBlobs, FastEq, ReadData, SubmoduleStatus},
            },
            index_as_worktree_with_renames::{Entry, VisitEntry},
        },
        tree_index::TrackRenames,
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    ops::ControlFlow,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_WORKING_RENAME_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_CHANGES: usize = if cfg!(test) { 512 } else { MAX_STATUS_CHANGES };
const MAX_REPLY_LIST_BYTES: usize = 768 * 1024;
/// A watch compares the content of this many files and the metadata of the rest.
const MAX_STAMPED_FILES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inventory {
    Raw,
    ContentStamp,
    IgnoreWhitespace,
    CombinedWhitespace,
}

#[derive(Default)]
pub(super) struct Interruption(Arc<AtomicBool>);

impl Interruption {
    pub(super) fn flag(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }
}

impl Drop for Interruption {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(super) fn read(root: &Path, cancelled: &AtomicBool) -> Result<RepositoryStatus, RpcError> {
    read_with(root, None, cancelled)
}

pub(super) fn read_with(
    root: &Path,
    git: HostedGit,
    cancelled: &AtomicBool,
) -> Result<RepositoryStatus, RpcError> {
    Ok(read_areas(root, git, cancelled, None, Inventory::Raw)?.status)
}

pub(super) fn read_opened(
    read: &RepositoryRead<'_>,
    cancelled: &AtomicBool,
) -> Result<RepositoryStatus, RpcError> {
    Ok(read_opened_areas(read, cancelled, None, Inventory::Raw, None)?.status)
}

pub(super) struct Observation {
    pub status: RepositoryStatus,
    pub content: [u8; 32],
}

/// A listing read to describe its files; `position` may change beside them.
pub(super) struct CombinedChanges {
    pub files: Vec<FileStatus>,
    pub text_changes: BTreeSet<(FilePath, ChangeArea)>,
    /// There were more than `files` holds.
    pub truncated: bool,
    pub position: BranchPosition,
}

pub(super) fn observe(
    root: &Path,
    git: HostedGit,
    cancelled: &AtomicBool,
) -> Result<Observation, RpcError> {
    read_areas(root, git, cancelled, None, Inventory::ContentStamp)
}

pub(super) fn observe_opened(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    cancelled: &AtomicBool,
) -> Result<Observation, RpcError> {
    read_opened_areas(
        read,
        cancelled,
        None,
        Inventory::ContentStamp,
        Some(directory),
    )
}

#[cfg(test)]
pub(super) fn changed_files(
    root: &Path,
    comparison: Comparison,
    cancelled: &AtomicBool,
) -> Result<Vec<ChangedFile>, RpcError> {
    changed_files_with(root, None, comparison, cancelled).map(|list| list.files)
}

pub(super) fn changed_files_with(
    root: &Path,
    git: HostedGit,
    comparison: Comparison,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    comparison_files(root, git, comparison, Inventory::Raw, cancelled)
}

pub(super) fn filtered_changed_files(
    root: &Path,
    git: HostedGit,
    comparison: Comparison,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    comparison_files(
        root,
        git,
        comparison,
        Inventory::IgnoreWhitespace,
        cancelled,
    )
}

/// The files of `comparison` in an opened primary or linked checkout.
pub(super) fn opened_changed_files(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    comparison: Comparison,
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    let inventory = if ignore_whitespace {
        Inventory::IgnoreWhitespace
    } else {
        Inventory::Raw
    };
    let area = match comparison {
        Comparison::Staged => ChangeArea::Staged,
        Comparison::Working => ChangeArea::Working,
        Comparison::Commit { .. } | Comparison::Commits { .. } => {
            return commit_files(read, comparison, inventory, cancelled);
        }
    };
    let snapshot = read_opened_areas(read, cancelled, Some(area), inventory, Some(directory))?;
    Ok(as_changed_files(
        snapshot.status.changes,
        snapshot.status.truncated,
    ))
}

pub(super) fn worktree_changed_files(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    area: ChangeArea,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    let snapshot = read_opened_areas(
        read,
        cancelled,
        Some(area),
        Inventory::IgnoreWhitespace,
        Some(directory),
    )?;
    Ok(as_changed_files(
        snapshot.status.changes,
        snapshot.status.truncated,
    ))
}

pub(super) fn worktree_commit_changes(
    read: &RepositoryRead<'_>,
    id: String,
    old: Option<String>,
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    let inventory = if ignore_whitespace {
        Inventory::IgnoreWhitespace
    } else {
        Inventory::Raw
    };
    let comparison = match old {
        Some(old) => Comparison::Commits { old, new: id },
        None => Comparison::Commit { id },
    };
    commit_files(read, comparison, inventory, cancelled)
}

fn comparison_files(
    root: &Path,
    git: HostedGit,
    comparison: Comparison,
    inventory: Inventory,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(cancelled_error());
    }
    let area = |area| {
        read_areas(root, git, cancelled, Some(area), inventory)
            .map(|observed| (observed.status.changes, observed.status.truncated))
    };
    let (files, truncated) = match comparison {
        Comparison::Staged => area(ChangeArea::Staged)?,
        Comparison::Working => area(ChangeArea::Working)?,
        Comparison::Commit { .. } | Comparison::Commits { .. } => {
            let read = RepositoryRead::open(root)?
                .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
            return commit_files(&read, comparison, inventory, cancelled);
        }
    };
    Ok(as_changed_files(files, truncated))
}

fn as_changed_files(mut files: Vec<FileStatus>, truncated: bool) -> ChangedFileList {
    let truncated = fit_reply(&mut files) || truncated;
    ChangedFileList {
        files: files
            .into_iter()
            .map(|file| ChangedFile {
                path: file.path,
                previous_path: file.previous_path,
                kind: file.kind,
            })
            .collect(),
        truncated,
        counts: Vec::new(),
    }
}

/// The files two commits differ in, with their counts.
fn commit_files(
    read: &RepositoryRead<'_>,
    comparison: Comparison,
    inventory: Inventory,
    cancelled: &AtomicBool,
) -> Result<ChangedFileList, RpcError> {
    let (trees, files, truncated) = compare_commits(read, comparison, inventory, cancelled)?;
    let mut list = as_changed_files(files, truncated);
    let ignore_whitespace = inventory == Inventory::IgnoreWhitespace;
    list.counts =
        combined::tree_counts(&read.repo, trees, &list.files, ignore_whitespace, cancelled)?;
    Ok(list)
}

/// The line counts of one file in a reply.
const COUNT_BYTES: usize = 64;

/// Cuts a list to what one reply holds, and tells whether it did.
fn fit_reply(files: &mut Vec<FileStatus>) -> bool {
    let mut bytes = 0;
    let fits = files
        .iter()
        .take_while(|file| {
            bytes += serde_json::to_vec(file)
                .map_or(MAX_REPLY_LIST_BYTES, |row| row.len() + COUNT_BYTES);
            bytes <= MAX_REPLY_LIST_BYTES
        })
        .count();
    let cut = fits < files.len();
    files.truncate(fits);
    cut
}

fn compare_commits(
    read: &RepositoryRead<'_>,
    comparison: Comparison,
    inventory: Inventory,
    cancelled: &AtomicBool,
) -> Result<([gix::ObjectId; 2], Vec<FileStatus>, bool), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(cancelled_error());
    }
    let repo = &read.repo;
    let tree_id = |commit: gix::Commit<'_>| {
        commit
            .tree_id()
            .map(|tree| tree.detach())
            .map_err(|_| unverifiable())
    };
    let (old, new) = match comparison {
        Comparison::Commit { id } => {
            let (parent, new) = comparison::first_parent(repo, &id)?;
            let old = parent
                .map(tree_id)
                .transpose()?
                .unwrap_or_else(|| repo.empty_tree().id);
            (old, tree_id(new)?)
        }
        Comparison::Commits { old, new } => (
            tree_id(comparison::commit(repo, &old)?)?,
            tree_id(comparison::commit(repo, &new)?)?,
        ),
        _ => unreachable!("only immutable comparisons reach commit inventory"),
    };
    let mut snapshot = Snapshot::new(cancelled);
    TreeBudget::inspect(repo, new, cancelled)?;
    if old != new {
        let index = repo.index_from_tree(&new).map_err(|_| unverifiable())?;
        snapshot.compare_tree_to_index(repo, old, &index)?;
    }
    if inventory == Inventory::IgnoreWhitespace {
        snapshot.exclude_whitespace(repo, None)?;
    }
    let truncated = snapshot.truncated;
    let files = snapshot.finish()?;
    read.verify()?;
    Ok(([old, new], files, truncated))
}

fn read_areas(
    root: &Path,
    git: HostedGit,
    cancelled: &AtomicBool,
    area: Option<ChangeArea>,
    inventory: Inventory,
) -> Result<Observation, RpcError> {
    let Some(read) = RepositoryRead::open_with(root, git)? else {
        return Ok(Observation {
            status: RepositoryStatus {
                repository_present: false,
                head: None,
                changes: Vec::new(),
                truncated: false,
            },
            content: [0; 32],
        });
    };
    read_opened_areas(&read, cancelled, area, inventory, None)
}

fn read_opened_areas(
    read: &RepositoryRead<'_>,
    cancelled: &AtomicBool,
    area: Option<ChangeArea>,
    inventory: Inventory,
    confined: Option<&ConfinedDirectory>,
) -> Result<Observation, RpcError> {
    let snapshot = RepositorySnapshot::capture(read)?;
    let mut observation =
        read_snapshot(read, cancelled, area, inventory, confined, &snapshot)?.observation;
    observation.status.truncated |= fit_reply(&mut observation.status.changes);
    Ok(observation)
}

struct SnapshotReading {
    observation: Observation,
    text_changes: BTreeSet<(FilePath, ChangeArea)>,
    position: BranchPosition,
}

pub(super) struct RepositorySnapshot<'repo> {
    pub(super) head: Option<gix::Commit<'repo>>,
    pub(super) index: gix::worktree::Index,
    tree: gix::ObjectId,
}

pub(super) fn head_commit(repo: &gix::Repository) -> Result<Option<gix::Commit<'_>>, RpcError> {
    let mut head = repo.head().map_err(|_| unverifiable())?;
    if head.is_unborn() {
        Ok(None)
    } else {
        head.peel_to_commit().map(Some).map_err(|_| unverifiable())
    }
}

impl CombinedChanges {
    pub(super) fn same_files(&self, other: &Self) -> bool {
        self.files == other.files && self.text_changes == other.text_changes
    }
}

impl<'repo> RepositorySnapshot<'repo> {
    pub(super) fn capture(read: &'repo RepositoryRead<'_>) -> Result<Self, RpcError> {
        let repo = &read.repo;
        let head = head_commit(repo)?;
        let tree = head
            .as_ref()
            .map(|commit| commit.tree_id().map(|tree| tree.detach()))
            .transpose()
            .map_err(|_| unverifiable())?
            .unwrap_or_else(|| repo.empty_tree().id);
        let index = repo.index_or_empty().map_err(|_| unverifiable())?;
        Ok(Self { head, index, tree })
    }

    pub(super) fn changes(
        &self,
        read: &RepositoryRead<'_>,
        directory: &ConfinedDirectory,
        cancelled: &AtomicBool,
    ) -> Result<Vec<FileStatus>, RpcError> {
        Ok(self
            .combined_changes(read, directory, false, cancelled)?
            .files)
    }

    pub(super) fn combined_changes(
        &self,
        read: &RepositoryRead<'_>,
        directory: &ConfinedDirectory,
        ignore_whitespace: bool,
        cancelled: &AtomicBool,
    ) -> Result<CombinedChanges, RpcError> {
        let inventory = if ignore_whitespace {
            Inventory::CombinedWhitespace
        } else {
            Inventory::Raw
        };
        let read = read_snapshot(read, cancelled, None, inventory, Some(directory), self)?;
        Ok(CombinedChanges {
            files: read.observation.status.changes,
            truncated: read.observation.status.truncated,
            text_changes: read.text_changes,
            position: read.position,
        })
    }
}

fn read_snapshot(
    read: &RepositoryRead<'_>,
    cancelled: &AtomicBool,
    area: Option<ChangeArea>,
    inventory: Inventory,
    confined: Option<&ConfinedDirectory>,
    repository: &RepositorySnapshot<'_>,
) -> Result<SnapshotReading, RpcError> {
    let repo = &read.repo;
    let index = &repository.index;
    if index.entries().len() > MAX_GIT_METADATA_ENTRIES {
        return Err(limit_error());
    }
    if index
        .entries()
        .iter()
        .any(|entry| !valid_repository_path(entry.path(index).as_ref()))
    {
        return Err(unverifiable());
    }
    let mut position = BranchPosition {
        branch: repo
            .head_name()
            .map_err(|_| unverifiable())?
            .and_then(|name| super::native(OsStr::from_bytes(name.as_bstr()))),
        ..Default::default()
    };
    let mut snapshot = Snapshot::new(cancelled);
    if area != Some(ChangeArea::Working) {
        snapshot.compare_tree_to_index(repo, repository.tree, index)?;
    }

    if area != Some(ChangeArea::Staged)
        && !snapshot.stopped()
        && let Some(git) = &read.git
    {
        let status = git.working_status(read, cancelled)?;
        (position.ahead, position.behind) = status.ahead_behind();
        snapshot.working_changes(&status.rows()?, index)?;
        snapshot.identify_working_destinations(read, confined);
    } else if area != Some(ChangeArea::Staged) && !snapshot.stopped() {
        let walk = repo
            .dirwalk_options()
            .map_err(|_| unverifiable())?
            .emit_untracked(gix::dir::walk::EmissionMode::Matching);
        let compare_exceeded = AtomicBool::new(false);
        let result = repo.index_worktree_status(
            index,
            Vec::<BString>::new(),
            &mut snapshot,
            BoundedCompare(&compare_exceeded),
            IgnoreSubmodules,
            &mut gix::progress::Discard,
            cancelled,
            Options {
                dirwalk_options: Some(walk),
                thread_limit: Some(1),
                ..Default::default()
            },
        );
        if compare_exceeded.load(Ordering::Relaxed) {
            return Err(limit_error());
        }
        if !snapshot.stopped() {
            result.map_err(|_| unverifiable())?;
            snapshot.identify_working_destinations(read, confined);
        }
    }
    if inventory == Inventory::IgnoreWhitespace {
        let owned;
        let directory = if area != Some(ChangeArea::Staged) && confined.is_none() {
            owned = ConfinedDirectory::open(read.root).map_err(|_| unverifiable())?;
            Some(&owned)
        } else {
            confined
        };
        let filemode = repo
            .config_snapshot()
            .try_boolean("core.fileMode")
            .map_err(|_| unverifiable())?
            .unwrap_or(true);
        snapshot.exclude_whitespace(repo, directory.map(|directory| (directory, filemode)))?;
    }
    let text_changes = if inventory == Inventory::CombinedWhitespace {
        snapshot
            .changes
            .iter()
            .filter(|change| change.text.is_some())
            .map(|change| (change.file.path.clone(), change.file.area))
            .collect()
    } else {
        BTreeSet::new()
    };
    let truncated = snapshot.truncated;
    let changes = snapshot.finish()?;
    let content = if inventory == Inventory::ContentStamp {
        let directory = match confined {
            Some(directory) => directory.clone(),
            None => ConfinedDirectory::open(read.root).map_err(|_| unverifiable())?,
        };
        content_stamp(&directory, index, &changes, &position, cancelled)?
    } else {
        [0; 32]
    };
    read.verify()?;
    Ok(SnapshotReading {
        observation: Observation {
            status: RepositoryStatus {
                repository_present: true,
                head: repository.head.as_ref().map(|head| head.id.to_string()),
                changes,
                truncated,
            },
            content,
        },
        text_changes,
        position,
    })
}

fn content_stamp(
    directory: &ConfinedDirectory,
    index: &gix::index::State,
    changes: &[FileStatus],
    position: &BranchPosition,
    cancelled: &AtomicBool,
) -> Result<[u8; 32], RpcError> {
    use comparison::WorkingSide;
    let mut hash = Sha256::new();
    hash.update(position.ahead.to_le_bytes());
    hash.update(position.behind.to_le_bytes());
    hash.update((index.entries().len() as u64).to_le_bytes());
    for entry in index.entries() {
        if cancelled.load(Ordering::Relaxed) {
            return Err(cancelled_error());
        }
        hash_bytes(&mut hash, entry.path(index).as_ref());
        hash_bytes(&mut hash, entry.id.as_bytes());
        hash.update(entry.mode.bits().to_le_bytes());
        hash.update(entry.stage_raw().to_le_bytes());
        hash.update([u8::from(
            entry
                .flags
                .contains(gix::index::entry::Flags::INTENT_TO_ADD),
        )]);
    }
    let working_paths = changes
        .iter()
        .filter(|row| row.area == ChangeArea::Working)
        .flat_map(|row| row.previous_path.iter().chain(std::iter::once(&row.path)));
    for (position, path) in working_paths.enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            return Err(cancelled_error());
        }
        let path = crate::workspace::native_path(path.clone()).map_err(|_| unverifiable())?;
        hash_bytes(&mut hash, path.as_os_str().as_bytes());
        let side = if position < MAX_STAMPED_FILES {
            stamped_side(directory, &path)?
        } else {
            StampedSide::Other(WorkingSide::TooLarge)
        };
        let side = match side {
            StampedSide::Digest(digest) => {
                hash.update([0]);
                hash.update(digest);
                continue;
            }
            StampedSide::Other(side) => side,
        };
        match side {
            // Always a digest above.
            WorkingSide::Bytes(bytes) => {
                hash.update([0]);
                hash_bytes(&mut hash, &bytes);
            }
            WorkingSide::Missing => hash.update([1]),
            // Its metadata stands for the content.
            WorkingSide::TooLarge => {
                hash.update([2]);
                if let Ok(version) = directory.unaliased_read_version(&path, u64::MAX) {
                    hash.update(version);
                }
            }
            WorkingSide::Unsupported => hash.update([3]),
        }
    }
    Ok(hash.finalize().into())
}

enum StampedSide {
    Digest([u8; 32]),
    Other(comparison::WorkingSide),
}

/// Digests of changed files, by the metadata that tells one content of a file
/// from another: device, inode, size and times.
static DIGESTS: Mutex<BTreeMap<[u8; 32], [u8; 32]>> = Mutex::new(BTreeMap::new());
const MAX_DIGESTS: usize = 4096;
/// A file written this recently could be written again without its times
/// moving on, so it is read anew.
const SETTLED_SECONDS: i64 = 2;

/// The content of a working file, read only when it may have changed.
fn stamped_side(directory: &ConfinedDirectory, path: &Path) -> Result<StampedSide, RpcError> {
    let version = directory.unaliased_read_version(path, u64::MAX).ok();
    let known = |version: &[u8; 32]| {
        let digests = DIGESTS.lock().unwrap_or_else(|p| p.into_inner());
        digests.get(version).copied()
    };
    if let Some(digest) = version.as_ref().and_then(known) {
        return Ok(StampedSide::Digest(digest));
    }
    let observed = comparison::capture_working_observation(directory, path)?;
    let settled = observed.changed_at().is_some_and(|changed| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .is_ok_and(|now| now.as_secs() as i64 - changed >= SETTLED_SECONDS)
    });
    let comparison::WorkingSide::Bytes(bytes) = observed.side else {
        return Ok(StampedSide::Other(observed.side));
    };
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if settled
        && let Some(version) = version
        && directory.unaliased_read_version(path, u64::MAX).ok() == Some(version)
    {
        let mut digests = DIGESTS.lock().unwrap_or_else(|p| p.into_inner());
        if digests.len() >= MAX_DIGESTS {
            digests.clear();
        }
        digests.insert(version, digest);
    }
    Ok(StampedSide::Digest(digest))
}

fn hash_bytes(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub(super) struct TreeBudget<'a> {
    entries: usize,
    bytes: u64,
    path_bytes: u64,
    cancelled: &'a AtomicBool,
}

impl<'a> TreeBudget<'a> {
    pub(super) fn inspect(
        repo: &gix::Repository,
        tree: gix::ObjectId,
        cancelled: &'a AtomicBool,
    ) -> Result<(), RpcError> {
        Self {
            entries: MAX_GIT_METADATA_ENTRIES,
            bytes: MAX_GIT_METADATA_BYTES,
            path_bytes: MAX_GIT_METADATA_BYTES,
            cancelled,
        }
        .visit(repo, tree, 0, 0)
    }

    fn visit(
        &mut self,
        repo: &gix::Repository,
        tree: gix::ObjectId,
        depth: usize,
        prefix: usize,
    ) -> Result<(), RpcError> {
        if depth > MAX_GIT_METADATA_DEPTH {
            return Err(limit_error());
        }
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(cancelled_error());
        }
        let header = repo.find_header(tree).map_err(|_| unverifiable())?;
        self.bytes = self
            .bytes
            .checked_sub(header.size())
            .ok_or_else(limit_error)?;
        let tree = repo.find_tree(tree).map_err(|_| unverifiable())?;
        for entry in tree.iter() {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(cancelled_error());
            }
            self.entries = self.entries.checked_sub(1).ok_or_else(limit_error)?;
            let entry = entry.map_err(|_| unverifiable())?;
            let name: &[u8] = entry.filename().as_ref();
            let path_len = prefix + name.len();
            if path_len > cate_protocol::file_rpc::MAX_FILE_PATH_UNITS {
                return Err(limit_error());
            }
            self.path_bytes = self
                .path_bytes
                .checked_sub(path_len as u64)
                .ok_or_else(limit_error)?;
            if name.contains(&b'/') || !valid_repository_path(name) {
                return Err(unverifiable());
            }
            if entry.mode().is_tree() {
                self.visit(repo, entry.id().detach(), depth + 1, path_len + 1)?;
            }
        }
        Ok(())
    }
}

type Identity = (gix::ObjectId, u32);

enum Pairing {
    Exact(Identity),
    WorkingFile,
    None,
}

enum TextChange {
    Blobs(gix::ObjectId, gix::ObjectId),
    Working(gix::ObjectId, Mode),
}

struct Candidate {
    file: FileStatus,
    pairing: Pairing,
    text: Option<TextChange>,
}

struct Snapshot<'a> {
    changes: Vec<Candidate>,
    failure: Option<RpcError>,
    truncated: bool,
    cancelled: &'a AtomicBool,
}
impl<'a> Snapshot<'a> {
    fn new(cancelled: &'a AtomicBool) -> Self {
        Self {
            changes: Vec::new(),
            failure: None,
            truncated: false,
            cancelled,
        }
    }

    fn compare_tree_to_index(
        &mut self,
        repo: &gix::Repository,
        tree: gix::ObjectId,
        index: &gix::index::State,
    ) -> Result<(), RpcError> {
        TreeBudget::inspect(repo, tree, self.cancelled)?;
        repo.tree_index_status(
            &tree,
            index,
            None,
            TrackRenames::Disabled,
            |change, _, _| {
                self.tree_change(change);
                Ok(if self.stopped() {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                })
            },
        )
        .map_err(|_| unverifiable())?;
        Ok(())
    }

    fn finish(self) -> Result<Vec<FileStatus>, RpcError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(cancelled_error());
        }
        Ok(finish(self.changes))
    }

    fn stopped(&self) -> bool {
        self.failure.is_some() || self.cancelled.load(Ordering::Relaxed)
    }

    fn exclude_whitespace(
        &mut self,
        repo: &gix::Repository,
        working: Option<(&ConfinedDirectory, bool)>,
    ) -> Result<(), RpcError> {
        if self.stopped() {
            return Ok(());
        }
        let mut files = Vec::with_capacity(self.changes.len());
        for candidate in std::mem::take(&mut self.changes) {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(cancelled_error());
            }
            if !is_whitespace_only(&candidate, repo, working) {
                files.push(candidate);
            }
        }
        self.changes = files;
        Ok(())
    }

    fn identify_working_destinations(
        &mut self,
        read: &RepositoryRead<'_>,
        confined: Option<&ConfinedDirectory>,
    ) {
        if !self.changes.iter().any(|row| {
            row.file.area == ChangeArea::Working
                && row.file.kind == ChangeKind::Deleted
                && matches!(row.pairing, Pairing::Exact(_))
        }) {
            return;
        }
        let directory = match confined {
            Some(directory) => directory.clone(),
            None => match ConfinedDirectory::open(read.root) {
                Ok(directory) => directory,
                Err(_) => return,
            },
        };
        let repo = &read.repo;
        let Ok(file_mode) = repo.config_snapshot().try_boolean("core.fileMode") else {
            return;
        };
        let file_mode = file_mode.unwrap_or(true);
        let mut remaining = MAX_WORKING_RENAME_BYTES;
        let mut identities = Vec::new();
        for (index, row) in self.changes.iter().enumerate() {
            if !matches!(row.pairing, Pairing::WorkingFile) {
                continue;
            }
            if self.stopped() || remaining == 0 {
                return;
            }
            let Ok(path) = crate::workspace::native_path(row.file.path.clone()) else {
                return;
            };
            // An incomplete pass could leave an otherwise exact match ambiguous.
            let Ok((bytes, metadata)) =
                directory.read_unaliased_with_metadata(&path, remaining - 1)
            else {
                return;
            };
            remaining -= bytes.len();
            let executable = metadata.mode() & 0o100 != 0;
            if metadata.nlink() != 1 || (executable && !file_mode) {
                continue;
            }
            let mode = if executable {
                Mode::FILE_EXECUTABLE
            } else {
                Mode::FILE
            };
            let Ok(id) = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &bytes)
            else {
                return;
            };
            identities.push((index, (id, mode.bits())));
        }
        for (index, identity) in identities {
            self.changes[index].pairing = Pairing::Exact(identity);
        }
    }

    fn record(
        &mut self,
        path: &BStr,
        area: ChangeArea,
        kind: ChangeKind,
        pairing: Pairing,
        text: Option<TextChange>,
    ) {
        if self.stopped() {
            return;
        }
        if self.changes.len() == MAX_CHANGES {
            self.truncated = true;
            return;
        }
        if !valid_repository_path(path.as_ref()) {
            self.failure = Some(unverifiable());
            self.cancelled.store(true, Ordering::Relaxed);
            return;
        }
        let Some(path) = native(OsStr::from_bytes(path.as_ref())) else {
            self.failure = Some(limit_error());
            self.cancelled.store(true, Ordering::Relaxed);
            return;
        };
        self.changes.push(Candidate {
            file: FileStatus {
                path,
                previous_path: None,
                area,
                kind,
            },
            pairing,
            text,
        });
    }

    /// Records the working changes the user's Git reports.
    fn working_changes(
        &mut self,
        rows: &[WorkingRow<'_>],
        index: &gix::index::State,
    ) -> Result<(), RpcError> {
        use ChangeKind::*;
        let regular = |mode| matches!(mode, Mode::FILE | Mode::FILE_EXECUTABLE);
        for row in rows {
            let path = BStr::new(row.path);
            let (kind, pairing, text) = match row.change {
                WorkingChange::Conflicted => (Conflicted, Pairing::None, None),
                // Git marks a repository inside this one with a slash.
                WorkingChange::Untracked => match row.path.strip_suffix(b"/") {
                    Some(nested) => {
                        self.record(
                            BStr::new(nested),
                            ChangeArea::Working,
                            Untracked,
                            Pairing::None,
                            None,
                        );
                        continue;
                    }
                    None => (Untracked, Pairing::WorkingFile, None),
                },
                WorkingChange::Added => (Added, Pairing::None, None),
                WorkingChange::TypeChanged => (TypeChanged, Pairing::None, None),
                WorkingChange::Deleted | WorkingChange::Modified { .. } => {
                    let entry = index.entry_by_path(path).ok_or_else(|| {
                        error(
                            RpcErrorCode::Conflict,
                            "Git index changed while its status was read",
                        )
                    })?;
                    match row.change {
                        WorkingChange::Modified { same_mode } => (
                            Modified,
                            Pairing::None,
                            (same_mode && regular(entry.mode))
                                .then_some(TextChange::Working(entry.id, entry.mode)),
                        ),
                        _ if regular(entry.mode) => {
                            (Deleted, Pairing::Exact((entry.id, entry.mode.bits())), None)
                        }
                        _ => (Deleted, Pairing::None, None),
                    }
                }
            };
            self.record(path, ChangeArea::Working, kind, pairing, text);
        }
        Ok(())
    }

    fn tree_change(&mut self, change: ChangeRef<'_, '_>) {
        use ChangeKind::*;
        let (path, kind, identity, text) = match change {
            ChangeRef::Addition {
                location,
                entry_mode,
                id,
                ..
            } => (
                location,
                Added,
                Pairing::Exact((id.as_ref().to_owned(), entry_mode.bits())),
                None,
            ),
            ChangeRef::Deletion {
                location,
                entry_mode,
                id,
                ..
            } => (
                location,
                Deleted,
                Pairing::Exact((id.as_ref().to_owned(), entry_mode.bits())),
                None,
            ),
            ChangeRef::Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
                ..
            } => {
                let regular = |mode| matches!(mode, Mode::FILE | Mode::FILE_EXECUTABLE);
                let kind = if regular(previous_entry_mode) && regular(entry_mode) {
                    Modified
                } else if previous_entry_mode != entry_mode {
                    TypeChanged
                } else {
                    Modified
                };
                let text = (regular(entry_mode) && previous_entry_mode == entry_mode).then(|| {
                    TextChange::Blobs(previous_id.as_ref().to_owned(), id.as_ref().to_owned())
                });
                (location, kind, Pairing::None, text)
            }
            ChangeRef::Rewrite { .. } => unreachable!("rename tracking is disabled"),
        };
        self.record(&path, ChangeArea::Staged, kind, identity, text);
    }
}

fn is_whitespace_only(
    candidate: &Candidate,
    repo: &gix::Repository,
    working: Option<(&ConfinedDirectory, bool)>,
) -> bool {
    let (old_id, new) = match &candidate.text {
        Some(TextChange::Blobs(old, new)) => (*old, comparison::blob_side(repo, *new).ok()),
        Some(TextChange::Working(old, mode)) => {
            let Some((directory, filemode)) = working else {
                return false;
            };
            let Ok(path) = crate::workspace::native_path(candidate.file.path.clone()) else {
                return false;
            };
            let Ok((bytes, metadata)) =
                directory.read_unaliased_with_metadata(&path, MAX_DIFF_SIDE_BYTES)
            else {
                return false;
            };
            if filemode && (metadata.mode() & 0o100 != 0) != (*mode == Mode::FILE_EXECUTABLE) {
                return false;
            }
            (*old, Some(comparison::classify(bytes)))
        }
        None => return false,
    };
    let (Ok(DiffSide::Text { text: old }), Some(DiffSide::Text { text: new })) =
        (comparison::blob_side(repo, old_id), new)
    else {
        return false;
    };
    let mut before = old.split_inclusive('\n');
    let mut after = new.split_inclusive('\n');
    loop {
        match (before.next(), after.next()) {
            (None, None) => return true,
            (Some(left), Some(right))
                if comparison_line_chars(left).eq(comparison_line_chars(right)) => {}
            _ => return false,
        }
    }
}

impl<'index> VisitEntry<'index> for Snapshot<'_> {
    type ContentChange = ();
    type SubmoduleStatus = ();

    fn visit_entry(&mut self, entry: Entry<'index, (), ()>) {
        use ChangeKind::*;
        match entry {
            Entry::Modification {
                entry,
                rela_path,
                status,
                ..
            } => {
                let text = (matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE)
                    && matches!(
                        &status,
                        EntryStatus::Change(Change::Modification {
                            executable_bit_changed: false,
                            content_change: Some(_),
                            ..
                        })
                    ))
                .then_some(TextChange::Working(entry.id, entry.mode));
                let kind = match status {
                    EntryStatus::Conflict { .. } => Conflicted,
                    EntryStatus::IntentToAdd => Added,
                    EntryStatus::Change(Change::Removed) => Deleted,
                    EntryStatus::Change(Change::Type { .. }) => TypeChanged,
                    EntryStatus::Change(_) => Modified,
                    EntryStatus::NeedsUpdate(_) => return,
                };
                let pairing = if kind == Deleted
                    && matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE)
                {
                    Pairing::Exact((entry.id, entry.mode.bits()))
                } else {
                    Pairing::None
                };
                self.record(rela_path, ChangeArea::Working, kind, pairing, text);
            }
            Entry::DirectoryContents { entry, .. }
                if entry.status == gix::dir::entry::Status::Untracked =>
            {
                self.record(
                    entry.rela_path.as_ref(),
                    ChangeArea::Working,
                    Untracked,
                    if entry.disk_kind == Some(gix::dir::entry::Kind::File) {
                        Pairing::WorkingFile
                    } else {
                        Pairing::None
                    },
                    None,
                );
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
struct BoundedCompare<'a>(&'a AtomicBool);

impl CompareBlobs for BoundedCompare<'_> {
    type Output = ();

    fn compare_blobs<'a, 'b>(
        &mut self,
        entry: &gix::index::Entry,
        size: u64,
        data: impl ReadData<'a>,
        buffer: &mut Vec<u8>,
    ) -> gix::Result<Option<()>> {
        if size > super::MAX_GIT_METADATA_BYTES {
            self.0.store(true, Ordering::Relaxed);
            return Err(gix::Error::from_error(gix::error::message(
                "Git status content exceeds its size limit",
            )));
        }
        FastEq.compare_blobs(entry, size, data, buffer)
    }
}

#[derive(Clone)]
struct IgnoreSubmodules;

impl SubmoduleStatus for IgnoreSubmodules {
    type Output = ();

    fn status(&mut self, _entry: &gix::index::Entry, _path: &BStr) -> gix::Result<Option<()>> {
        Ok(None)
    }
}

// Pair only unique, exact object and mode matches. Ambiguous moves stay as
// additions and deletions.
fn finish(mut changes: Vec<Candidate>) -> Vec<FileStatus> {
    let mut added = BTreeMap::<(ChangeArea, Identity), Vec<usize>>::new();
    let mut deleted = BTreeMap::<(ChangeArea, Identity), Vec<usize>>::new();
    for (index, change) in changes.iter().enumerate() {
        if let Pairing::Exact(identity) = change.pairing {
            let key = (change.file.area, identity);
            match change.file.kind {
                ChangeKind::Added | ChangeKind::Untracked => {
                    added.entry(key).or_default().push(index)
                }
                ChangeKind::Deleted => deleted.entry(key).or_default().push(index),
                _ => {}
            }
        }
    }
    let mut moved = Vec::new();
    for (identity, destinations) in added {
        if let ([destination], Some([source])) = (
            destinations.as_slice(),
            deleted.get(&identity).map(Vec::as_slice),
        ) {
            let previous_path = changes[*source].file.path.clone();
            changes[*destination].file.previous_path = Some(previous_path);
            changes[*destination].file.kind = ChangeKind::Renamed;
            moved.push(*source);
        }
    }
    moved.sort_unstable();
    let mut files: Vec<_> = changes
        .into_iter()
        .enumerate()
        .filter_map(|(index, change)| moved.binary_search(&index).is_err().then_some(change.file))
        .collect();
    files.sort_unstable_by(|left, right| (&left.path, left.area).cmp(&(&right.path, right.area)));
    files
}

fn limit_error() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git status exceeds its resource limit",
    )
}

pub(super) fn cancelled_error() -> RpcError {
    error(RpcErrorCode::Gone, "Git status was cancelled")
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, git};
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn filtered_inventory_keeps_structural_binary_and_unavailable_changes() {
        let (_fixture, root) = fixture();
        let cancelled = AtomicBool::new(false);
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "core.filemode", "true"]);
        for (path, content) in [
            ("spaces", b"a  b\r\n".as_slice()),
            ("text", b"old\n"),
            ("binary", b"old\0"),
            ("executable", b"mode\n"),
            ("old-name", b"unique rename source\n"),
        ] {
            fs::write(root.join(path), content).unwrap();
        }
        fs::write(root.join("large"), vec![b'x'; MAX_DIFF_SIDE_BYTES + 1]).unwrap();
        git(&root, &["add", "--", "."]);
        git(&root, &["commit", "-m", "initial"]);
        let old = git(&root, &["rev-parse", "HEAD"]);

        fs::write(root.join("spaces"), b"ab\t").unwrap();
        fs::write(root.join("text"), b"new\n").unwrap();
        fs::write(root.join("binary"), b"new\0").unwrap();
        fs::write(root.join("executable"), b" mode \n").unwrap();
        fs::set_permissions(root.join("executable"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(root.join("old-name"), root.join("new-name")).unwrap();
        fs::write(root.join("large"), vec![b'y'; MAX_DIFF_SIDE_BYTES + 1]).unwrap();

        let verify = |comparison: Comparison, expected: Vec<(&str, ChangeKind)>| {
            let raw = changed_files(&root, comparison.clone(), &cancelled).unwrap();
            let filtered = filtered_changed_files(&root, None, comparison, &cancelled)
                .unwrap()
                .files;
            let seen: Vec<_> = filtered
                .iter()
                .map(|row| (row.path.clone(), row.kind))
                .collect();
            let expected: Vec<_> = expected
                .into_iter()
                .map(|(path, kind)| (FilePath::Utf8(path.into()), kind))
                .collect();
            assert_eq!(seen, expected);
            assert_eq!(raw.len(), filtered.len() + 1);
            assert!(
                raw.iter()
                    .any(|row| row.path == FilePath::Utf8("spaces".into()))
            );
            assert!(filtered.iter().all(|row| raw.contains(row)));
        };
        let expected = vec![
            ("binary", ChangeKind::Modified),
            ("executable", ChangeKind::Modified),
            ("large", ChangeKind::Modified),
            ("new-name", ChangeKind::Renamed),
            ("text", ChangeKind::Modified),
        ];
        verify(Comparison::Working, expected.clone());
        git(&root, &["add", "--", "."]);
        verify(Comparison::Staged, expected.clone());
        git(&root, &["commit", "-m", "second"]);
        let new = git(&root, &["rev-parse", "HEAD"]);
        verify(Comparison::Commit { id: new.clone() }, expected.clone());
        verify(Comparison::Commits { old, new }, expected);
    }

    #[test]
    fn status_pairs_only_unique_exact_renames_within_each_area() {
        let (_fixture, root) = fixture();
        let cancelled = AtomicBool::new(false);
        let content = b"identical source blobs\n";
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "core.filemode", "true"]);
        fs::write(root.join("old-staged"), content).unwrap();
        fs::write(root.join("old-working"), content).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "initial"]);
        git(&root, &["mv", "old-staged", "new-staged"]);
        fs::rename(root.join("old-working"), root.join("new-working")).unwrap();

        let status = read(&root, &cancelled).unwrap();
        let rename = |path: &str, previous: &str, area| FileStatus {
            path: FilePath::Utf8(path.into()),
            previous_path: Some(FilePath::Utf8(previous.into())),
            area,
            kind: ChangeKind::Renamed,
        };
        let staged = rename("new-staged", "old-staged", ChangeArea::Staged);
        let working = rename("new-working", "old-working", ChangeArea::Working);
        assert_eq!(status.changes, vec![staged.clone(), working.clone()]);

        let duplicate = root.join("duplicate");
        fs::write(&duplicate, content).unwrap();
        let status = read(&root, &cancelled).unwrap();
        assert!(status.changes.contains(&staged));
        assert!(!status.changes.contains(&working));
        let files = changed_files(&root, Comparison::Working, &cancelled).unwrap();
        assert_eq!(
            files.iter().map(|file| file.kind).collect::<Vec<_>>(),
            vec![
                ChangeKind::Untracked,
                ChangeKind::Untracked,
                ChangeKind::Deleted
            ]
        );

        fs::set_permissions(&duplicate, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(read(&root, &cancelled).unwrap().changes.contains(&working));

        fs::File::create(root.join("too-large"))
            .unwrap()
            .set_len(MAX_WORKING_RENAME_BYTES as u64)
            .unwrap();
        let status = read(&root, &cancelled).unwrap();
        assert!(status.changes.contains(&staged));
        assert!(!status.changes.contains(&working));
    }

    #[test]
    fn the_users_git_reports_ordinary_changes_like_the_built_in_status() {
        use crate::repository::user_git::UserGit;
        use std::{fs, os::unix::fs::PermissionsExt, path::Path, sync::Arc};

        let (_fixture, root) = fixture();
        git(&root, &["init", "-q", "-b", "main"]);
        fs::create_dir(root.join("a folder")).unwrap();
        for name in [
            "edited",
            "gone",
            "a folder/moved",
            "mode",
            "linked",
            "staged",
            "spaced",
        ] {
            fs::write(root.join(name), format!("{name}\n")).unwrap();
        }
        git(&root, &["add", "--all"]);
        git(&root, &["commit", "-q", "--no-gpg-sign", "-m", "Baseline"]);
        fs::write(root.join("edited"), "new\n").unwrap();
        fs::write(root.join("spaced"), "  spaced\n").unwrap();
        fs::remove_file(root.join("gone")).unwrap();
        fs::rename(root.join("a folder/moved"), root.join("a folder/to")).unwrap();
        fs::set_permissions(root.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(root.join("linked")).unwrap();
        std::os::unix::fs::symlink("edited", root.join("linked")).unwrap();
        fs::write(root.join("staged"), "index\n").unwrap();
        git(&root, &["add", "--", "staged"]);
        fs::write(root.join("staged"), "working\n").unwrap();
        fs::write(root.join("later"), "later\n").unwrap();
        git(&root, &["add", "--intent-to-add", "--", "later"]);
        fs::write(root.join("a folder/new"), "new file\n").unwrap();
        fs::write(root.join(".gitignore"), "ignored\n").unwrap();
        fs::write(root.join("ignored"), "ignored\n").unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        git(&root.join("nested"), &["init", "-q"]);
        fs::write(root.join("nested/file"), "nested\n").unwrap();

        let user = Arc::new(UserGit {
            executable: Path::new("/usr/bin/git").into(),
            environment: [
                ("PATH", "/usr/bin:/bin"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ]
            .map(|(name, value)| (name.into(), value.into()))
            .into(),
            storage: root.parent().unwrap().into(),
            limits: Default::default(),
        });
        let cancelled = AtomicBool::new(false);
        let index = fs::read(root.join(".git/index")).unwrap();
        for area in [None, Some(ChangeArea::Staged), Some(ChangeArea::Working)] {
            for inventory in [
                || Inventory::Raw,
                || Inventory::ContentStamp,
                || Inventory::IgnoreWhitespace,
            ] {
                let built_in = read_areas(&root, None, &cancelled, area, inventory()).unwrap();
                let native =
                    read_areas(&root, Some(user.clone()), &cancelled, area, inventory()).unwrap();
                assert!(!built_in.status.changes.is_empty());
                assert_eq!(native.status, built_in.status);
                assert_eq!(native.content, built_in.content);
            }
        }
        // Reading takes no optional lock and refreshes nothing.
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    }
}
