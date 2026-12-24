use super::{
    RepositoryRead, comparison, error, index_edits, status, unverifiable, user_git::HostedGit,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        ChangeArea, ChangeKind, ChangedFile, CombinedDiffRequest, CombinedFileDiff,
        CombinedRepositoryStatus, CombinedStatusRow, DiffLineCounts, DiffSide, FileStatus,
        MAX_DIFF_SIDE_BYTES, StatusCursor, WorktreeRepositorySelection, comparison_line_chars,
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// Both sides of a larger file are not read for its line counts.
const MAX_COUNT_SIDE_BYTES: usize = 2 * 1024 * 1024;
/// How long a comparison of two commits may count.
const TREE_COUNT_TIME: Duration = Duration::from_secs(3);
/// A page of the list ends with the row that passes one of these.
const PAGE_ROWS: usize = if cfg!(test) { 8 } else { 2048 };
const PAGE_COUNT_BYTES: usize = 16 * 1024 * 1024;
const PAGE_REPLY_BYTES: usize = 512 * 1024;

pub(super) fn read_primary_status(
    root: &Path,
    git: HostedGit,
    ignore_whitespace: bool,
    after: Option<&StatusCursor>,
    cancelled: &AtomicBool,
) -> Result<CombinedRepositoryStatus, RpcError> {
    let Some(read) = RepositoryRead::open_with(root, git)? else {
        return Ok(CombinedRepositoryStatus::default());
    };
    let directory = ConfinedDirectory::open(root).map_err(|_| unverifiable())?;
    read_status(&read, &directory, ignore_whitespace, after, cancelled)
}

/// One page of HEAD versus the checkout.
pub(super) fn read_status(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    ignore_whitespace: bool,
    after: Option<&StatusCursor>,
    cancelled: &AtomicBool,
) -> Result<CombinedRepositoryStatus, RpcError> {
    let before_index = IndexStamp::capture(&read.repo.index_path())?;
    let snapshot = status::RepositorySnapshot::capture(read)?;
    let changes = snapshot.combined_changes(read, directory, ignore_whitespace, cancelled)?;
    let mut grouped = BTreeMap::<FilePath, CombinedStatusRow>::new();
    for change in &changes.files {
        let path = index_path(change);
        let row = grouped
            .entry(path.clone())
            .or_insert_with(|| CombinedStatusRow {
                index_path: path.clone(),
                staged: None,
                working: None,
                net: None,
            });
        let slot = match change.area {
            ChangeArea::Staged => &mut row.staged,
            ChangeArea::Working => &mut row.working,
        };
        if slot.replace(change.clone()).is_some() {
            return Err(changed());
        }
    }
    let list = list_digest(&snapshot, &changes)?;
    if after.is_some_and(|after| after.list != list) {
        return Err(changed());
    }
    let mut remaining = grouped
        .into_values()
        .skip_while(|row| after.is_some_and(|after| row.index_path <= after.path))
        .peekable();
    let mut rows = Vec::new();
    let mut captured = Vec::new();
    let mut count_bytes = 0;
    let mut reply_bytes = 0;
    while rows.len() < PAGE_ROWS
        && count_bytes < PAGE_COUNT_BYTES
        && reply_bytes < PAGE_REPLY_BYTES
        && let Some(row) = remaining.next()
    {
        check_cancellation(cancelled)?;
        let (_, selection) = Selection::new(CombinedDiffRequest {
            checkout: None,
            staged: row.staged.clone(),
            working: row.working.clone(),
        })?;
        if let (Ok(head), Ok(working), Ok(())) = (
            selection.capture_head(read, &snapshot, MAX_COUNT_SIDE_BYTES),
            comparison::capture_working(directory, &selection.working_path, MAX_COUNT_SIDE_BYTES),
            selection.verify_working_source(directory),
        ) {
            count_bytes += head.len() + working.side.len();
            captured.push((rows.len(), selection, head.into_text_side(), working));
        }
        reply_bytes += serde_json::to_vec(&row).map_err(|_| unverifiable())?.len();
        rows.push(row);
    }
    let next = remaining
        .peek()
        .and_then(|_| rows.last())
        .map(|last| StatusCursor {
            path: last.index_path.clone(),
            list,
        });

    // Confirm the membership using the same HEAD and index, including edits
    // that appeared or disappeared while the count inputs were being read.
    if !captured.is_empty()
        && !snapshot
            .combined_changes(read, directory, ignore_whitespace, cancelled)?
            .same_files(&changes)
    {
        return Err(changed());
    }
    // Counts compare what Git would store. A file its filters refuse keeps
    // its row and goes without counts.
    let files: Vec<_> = captured
        .iter()
        .filter(|(.., working)| matches!(working.side, comparison::WorkingSide::Bytes(_)))
        .map(|(_, selection, ..)| selection.working_path.as_path())
        .collect();
    let stored = match index_edits::stored(read, &files, MAX_COUNT_SIDE_BYTES, cancelled) {
        Ok(stored) => stored,
        Err(cause) if cause.code == RpcErrorCode::Conflict => {
            captured.clear();
            None
        }
        Err(cause) => return Err(cause),
    };
    let mut stored = stored.map(Vec::into_iter);
    let mut hidden = BTreeSet::new();
    for (position, selection, head, working) in captured {
        let stored = match &working.side {
            comparison::WorkingSide::Bytes(_) => stored.as_mut().and_then(Iterator::next),
            _ => None,
        };
        check_cancellation(cancelled)?;
        if selection.verify_working_source(directory).is_ok()
            && comparison::capture_working(directory, &selection.working_path, MAX_COUNT_SIDE_BYTES)
                .is_ok_and(|current| current == working)
        {
            let row = &mut rows[position];
            let working = match stored {
                Some(bytes) => comparison::text_or_binary(bytes),
                None => working.side.into_text_side(),
            };
            row.net = if ignore_whitespace {
                whitespace_counts(&head, &working)
            } else {
                net_counts(&head, &working)
            };
            if ignore_whitespace
                && matches!(
                    (&head, &working),
                    (DiffSide::Text { .. }, DiffSide::Text { .. })
                )
                && row.net
                    == Some(DiffLineCounts {
                        additions: 0,
                        deletions: 0,
                    })
                && row.staged.iter().chain(&row.working).all(|area| {
                    area.kind == ChangeKind::Modified
                        && changes
                            .text_changes
                            .contains(&(area.path.clone(), area.area))
                })
            {
                hidden.insert(position);
            }
        }
    }
    verify_snapshot(read, &snapshot, &before_index)?;
    check_cancellation(cancelled)?;
    Ok(CombinedRepositoryStatus {
        repository_present: true,
        head: snapshot.head.as_ref().map(|head| head.id.to_string()),
        position: after.is_none().then_some(changes.position),
        truncated: changes.truncated,
        next,
        rows: rows
            .into_iter()
            .enumerate()
            .filter_map(|(position, row)| (!hidden.contains(&position)).then_some(row))
            .collect(),
    })
}

pub(super) struct Selection {
    staged: Option<FileStatus>,
    working: Option<FileStatus>,
    head_path: PathBuf,
    index_path: PathBuf,
    working_path: PathBuf,
}

impl Selection {
    pub(super) fn new(
        request: CombinedDiffRequest,
    ) -> Result<(Option<WorktreeRepositorySelection>, Self), RpcError> {
        let invalid = || {
            error(
                RpcErrorCode::InvalidRequest,
                "invalid combined Git file selection",
            )
        };
        if !request.valid() {
            return Err(invalid());
        }
        if let (Some(staged), Some(working)) = (&request.staged, &request.working)
            && path_bytes(&staged.path) != path_bytes(index_path(working))
        {
            return Err(invalid());
        }
        let row = request
            .staged
            .as_ref()
            .or(request.working.as_ref())
            .ok_or_else(invalid)?;
        let index_path = index_path(row);
        let head_path = request
            .staged
            .as_ref()
            .and_then(|row| row.previous_path.as_ref());
        let working_path = request.working.as_ref().map(|row| &row.path);
        Ok((
            request.checkout,
            Self {
                head_path: comparison::file_path(head_path.unwrap_or(index_path).clone())?,
                index_path: comparison::file_path(index_path.clone())?,
                working_path: comparison::file_path(working_path.unwrap_or(index_path).clone())?,
                staged: request.staged,
                working: request.working,
            },
        ))
    }

    pub(super) fn read_primary(
        self,
        root: &Path,
        git: HostedGit,
        cancelled: &AtomicBool,
    ) -> Result<CombinedFileDiff, RpcError> {
        let read = RepositoryRead::open_with(root, git)?
            .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
        let directory = ConfinedDirectory::open(root).map_err(|_| unverifiable())?;
        self.read(&read, &directory, cancelled)
    }

    pub(super) fn read(
        self,
        read: &RepositoryRead<'_>,
        directory: &ConfinedDirectory,
        cancelled: &AtomicBool,
    ) -> Result<CombinedFileDiff, RpcError> {
        let persisted_index = read.repo.index_path();
        let before_index = IndexStamp::capture(&persisted_index)?;
        let snapshot = status::RepositorySnapshot::capture(read)?;
        let working = comparison::capture_working_observation(directory, &self.working_path)?;
        self.verify_working_source(directory)?;
        let files = snapshot.changes(read, directory, cancelled)?;
        self.verify_areas(&files)?;

        let head = self
            .capture_head(read, &snapshot, MAX_DIFF_SIDE_BYTES)?
            .into_diff_side();
        let index = comparison::captured_index_side(&read.repo, &snapshot.index, &self.index_path)?;

        let stored = match &working.side {
            comparison::WorkingSide::Bytes(_) => {
                index_edits::stored(read, &[&self.working_path], MAX_DIFF_SIDE_BYTES, cancelled)?
                    .and_then(|mut files| files.pop())
            }
            _ => None,
        };

        // HEAD and index describe both area patches. Check mutable inputs again
        // before exposing them, including the source of a working rename.
        self.verify_working_source(directory)?;
        if comparison::capture_working_observation(directory, &self.working_path)? != working {
            return Err(changed());
        }
        verify_snapshot(read, &snapshot, &before_index)?;
        check_cancellation(cancelled)?;

        let working = match stored {
            Some(bytes) => comparison::classify(bytes),
            None => working.side.into_diff_side(),
        };
        let net = net_counts(&head, &working);
        Ok(CombinedFileDiff {
            staged: self
                .staged
                .is_some()
                .then(|| comparison::diff_sides(head, index.clone())),
            working: self
                .working
                .is_some()
                .then(|| comparison::diff_sides(index, working)),
            net,
        })
    }

    fn capture_head(
        &self,
        read: &RepositoryRead<'_>,
        snapshot: &status::RepositorySnapshot<'_>,
        limit: usize,
    ) -> Result<comparison::CapturedSide, RpcError> {
        match &snapshot.head {
            Some(commit) => {
                comparison::capture_tree_side(&read.repo, commit, &self.head_path, limit)
            }
            None => Ok(comparison::CapturedSide::Missing),
        }
    }

    fn verify_working_source(&self, directory: &ConfinedDirectory) -> Result<(), RpcError> {
        if self.index_path != self.working_path
            && comparison::capture_working_side(directory, &self.index_path)?
                != comparison::WorkingSide::Missing
        {
            return Err(changed());
        }
        Ok(())
    }

    fn verify_areas(&self, files: &[FileStatus]) -> Result<(), RpcError> {
        let key = self
            .staged
            .as_ref()
            .or(self.working.as_ref())
            .map(index_path);
        for (area, expected) in [
            (ChangeArea::Staged, self.staged.as_ref()),
            (ChangeArea::Working, self.working.as_ref()),
        ] {
            let mut observed = files.iter().filter(|row| {
                row.area == area && path_bytes(index_path(row)) == key.and_then(path_bytes)
            });
            let matches = match (observed.next(), expected) {
                (None, None) => true,
                (Some(row), Some(expected)) => {
                    row.kind == expected.kind
                        && path_bytes(&row.path) == path_bytes(&expected.path)
                        && row.previous_path.as_ref().and_then(path_bytes)
                            == expected.previous_path.as_ref().and_then(path_bytes)
                }
                _ => false,
            };
            if !matches || observed.next().is_some() {
                return Err(changed());
            }
        }
        Ok(())
    }
}

fn net_counts(head: &DiffSide, working: &DiffSide) -> Option<DiffLineCounts> {
    comparison::line_diff(head, working).map(|diff| DiffLineCounts {
        additions: diff.count_additions(),
        deletions: diff.count_removals(),
    })
}

/// The changed lines of files between two trees. A person waits for the list,
/// so a huge one ends without counts.
pub(super) fn tree_counts(
    repo: &gix::Repository,
    trees: [gix::ObjectId; 2],
    files: &[ChangedFile],
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<Vec<Option<DiffLineCounts>>, RpcError> {
    let deadline = Instant::now() + TREE_COUNT_TIME;
    let trees = trees.map(|id| repo.find_tree(id).map_err(|_| unverifiable()));
    let [old, new] = trees;
    let (old, new) = (old?, new?);
    let side = |tree: &gix::Tree<'_>, path: &FilePath| {
        let path = crate::workspace::native_path(path.clone()).ok()?;
        comparison::capture_in_tree(repo, tree, &path, MAX_COUNT_SIDE_BYTES)
            .ok()
            .map(comparison::CapturedSide::into_text_side)
    };
    files
        .iter()
        .map(|file| {
            check_cancellation(cancelled)?;
            if Instant::now() >= deadline {
                return Ok(None);
            }
            let previous = file.previous_path.as_ref().unwrap_or(&file.path);
            let sides = side(&old, previous).zip(side(&new, &file.path));
            Ok(sides.and_then(|(old, new)| match ignore_whitespace {
                true => whitespace_counts(&old, &new),
                false => net_counts(&old, &new),
            }))
        })
        .collect()
}

/// Names the list a page belongs to.
fn list_digest(
    snapshot: &status::RepositorySnapshot<'_>,
    changes: &status::CombinedChanges,
) -> Result<String, RpcError> {
    let head = snapshot.head.as_ref().map(|head| head.id.to_string());
    let list = serde_json::to_vec(&(head, &changes.files)).map_err(|_| unverifiable())?;
    Ok(Sha256::digest(list)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn whitespace_counts(head: &DiffSide, working: &DiffSide) -> Option<DiffLineCounts> {
    fn normalized(side: &DiffSide) -> Option<DiffSide> {
        match side {
            DiffSide::Missing => Some(DiffSide::Missing),
            DiffSide::Text { text } => {
                let mut keys = String::with_capacity(text.len());
                for line in text.split_inclusive('\n') {
                    keys.extend(comparison_line_chars(line));
                    keys.push('\n');
                }
                Some(DiffSide::Text { text: keys })
            }
            _ => None,
        }
    }
    net_counts(&normalized(head)?, &normalized(working)?)
}

fn check_cancellation(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(status::cancelled_error());
    }
    Ok(())
}

fn verify_snapshot(
    read: &RepositoryRead<'_>,
    snapshot: &status::RepositorySnapshot<'_>,
    before_index: &Option<IndexStamp>,
) -> Result<(), RpcError> {
    read.verify()?;
    if before_index.is_some() {
        // Opening a fresh index also checks linked sharedindex data.
        let current = read.repo.open_index().map_err(|_| changed())?;
        if current.entries() != snapshot.index.entries()
            || current
                .entries()
                .iter()
                .zip(snapshot.index.entries())
                .any(|(now, before)| now.path(&current) != before.path(&snapshot.index))
        {
            return Err(changed());
        }
    }
    let current_head = status::head_commit(&read.repo)?;
    if current_head.as_ref().map(|head| head.id) != snapshot.head.as_ref().map(|head| head.id)
        || &IndexStamp::capture(&read.repo.index_path())? != before_index
    {
        return Err(changed());
    }
    Ok(())
}

fn changed() -> RpcError {
    error(RpcErrorCode::Conflict, "combined Git file changed")
}

fn index_path(row: &FileStatus) -> &FilePath {
    match row.area {
        ChangeArea::Working => row.previous_path.as_ref().unwrap_or(&row.path),
        ChangeArea::Staged => &row.path,
    }
}

fn path_bytes(path: &FilePath) -> Option<&[u8]> {
    match path {
        FilePath::Utf8(path) => Some(path.as_bytes()),
        FilePath::UnixBytes(path) => Some(path),
        FilePath::WindowsUtf16(_) => None,
    }
}

#[derive(PartialEq, Eq)]
struct IndexStamp(u64, u64, u64, i64, i64, i64, i64);

impl IndexStamp {
    fn capture(path: &Path) -> Result<Option<Self>, RpcError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() && metadata.nlink() == 1 => Ok(Some(Self(
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(unverifiable()),
        }
    }
}
