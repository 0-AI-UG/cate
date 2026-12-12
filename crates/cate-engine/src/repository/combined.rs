use super::{
    RepositoryRead, comparison, error, index_edits, status, unverifiable, user_git::HostedGit,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        ChangeArea, ChangeKind, CombinedDiffRequest, CombinedFileDiff, CombinedRepositoryStatus,
        CombinedStatusRow, DiffLineCounts, DiffSide, FileStatus, MAX_DIFF_SIDE_BYTES,
        WorktreeRepositorySelection, comparison_line_chars,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_INVENTORY_DIFF_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn read_primary_status(
    root: &Path,
    git: HostedGit,
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<CombinedRepositoryStatus, RpcError> {
    let Some(read) = RepositoryRead::open_with(root, git)? else {
        return Ok(CombinedRepositoryStatus {
            repository_present: false,
            head: None,
            rows: Vec::new(),
        });
    };
    let directory = ConfinedDirectory::open(root).map_err(|_| unverifiable())?;
    read_status(&read, &directory, ignore_whitespace, cancelled)
}

pub(super) fn read_status(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    ignore_whitespace: bool,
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
    let mut rows: Vec<_> = grouped.into_values().collect();
    let mut captured = Vec::new();
    let mut budget = MAX_INVENTORY_DIFF_BYTES;
    for (position, row) in rows.iter().enumerate() {
        check_cancellation(cancelled)?;
        if row
            .staged
            .iter()
            .chain(&row.working)
            .any(|area| area.kind == ChangeKind::Conflicted)
        {
            continue;
        }
        // Charge HEAD and both observations of the working destination.
        // A working rename also checks that its source remains absent.
        let read_count = if row
            .working
            .as_ref()
            .is_some_and(|row| row.previous_path.is_some())
        {
            5
        } else {
            3
        };
        let Some(remaining) = budget.checked_sub(read_count * MAX_DIFF_SIDE_BYTES) else {
            continue;
        };
        budget = remaining;
        let (_, selection) = Selection::new(CombinedDiffRequest {
            checkout: None,
            staged: row.staged.clone(),
            working: row.working.clone(),
        })?;
        if let (Ok(head), Ok(working), Ok(())) = (
            selection.capture_head(read, &snapshot),
            comparison::capture_working_observation(directory, &selection.working_path),
            selection.verify_working_source(directory),
        ) {
            captured.push((position, selection, head, working));
        }
    }

    // Confirm the membership using the same HEAD and index, including edits
    // that appeared or disappeared while the count inputs were being read.
    if !captured.is_empty()
        && snapshot.combined_changes(read, directory, ignore_whitespace, cancelled)? != changes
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
    let stored = match index_edits::stored(read, &files, MAX_DIFF_SIDE_BYTES, cancelled) {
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
            && comparison::capture_working_observation(directory, &selection.working_path)
                .is_ok_and(|current| current == working)
        {
            let row = &mut rows[position];
            let working = match stored {
                Some(bytes) => comparison::classify(bytes),
                None => working.side.into_diff_side(),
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

        let head = self.capture_head(read, &snapshot)?;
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
    ) -> Result<DiffSide, RpcError> {
        match &snapshot.head {
            Some(commit) => comparison::tree_side(&read.repo, commit, &self.head_path),
            None => Ok(DiffSide::Missing),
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
    let hunks = comparison::hunks(head, working)?;
    Some(DiffLineCounts {
        additions: hunks.iter().map(|hunk| hunk.new_end - hunk.new_start).sum(),
        deletions: hunks.iter().map(|hunk| hunk.old_end - hunk.old_start).sum(),
    })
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
