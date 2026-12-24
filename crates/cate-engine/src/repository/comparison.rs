use super::{
    RepositoryRead, error, history::MAX_COMMIT_BYTES, index_edits, unverifiable,
    user_git::HostedGit, valid_repository_path,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        Comparison, DiffHunk, DiffRequest, DiffSide, FileDiff, MAX_DIFF_HUNKS, MAX_DIFF_SIDE_BYTES,
        MAX_REPOSITORY_IMAGE_BYTES, MAX_REPOSITORY_SIDE_BYTES, RepositorySide, RepositorySides,
        WorktreeRepositorySelection, is_repository_image,
    },
};
use gix::{
    bstr::BStr,
    diff::blob::{Algorithm, Diff, InternedInput, diff_with_slider_heuristics},
    index::entry::{Mode, Stage},
    objs::{Kind, tree::EntryKind},
};
use std::{
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

#[cfg(test)]
pub(super) fn read(root: &Path, request: DiffRequest) -> Result<FileDiff, RpcError> {
    read_with(root, None, request)
}

pub(super) fn read_with(
    root: &Path,
    git: HostedGit,
    request: DiffRequest,
) -> Result<FileDiff, RpcError> {
    let path = file_path(request.path)?;
    let previous_path = request.previous_path.map(file_path).transpose()?;
    let repo = RepositoryRead::open_with(root, git)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    read_sides(
        &repo,
        None,
        request.comparison,
        &path,
        previous_path.as_deref(),
    )
}

pub(super) fn read_opened(
    repo: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    request: DiffRequest,
) -> Result<FileDiff, RpcError> {
    let path = file_path(request.path)?;
    let previous_path = request.previous_path.map(file_path).transpose()?;
    read_sides(
        repo,
        Some(directory),
        request.comparison,
        &path,
        previous_path.as_deref(),
    )
}

fn read_sides(
    repo: &RepositoryRead<'_>,
    directory: Option<&ConfinedDirectory>,
    comparison: Comparison,
    path: &Path,
    previous_path: Option<&Path>,
) -> Result<FileDiff, RpcError> {
    let (old, new) = capture_sides(
        repo,
        directory,
        comparison,
        path,
        previous_path,
        MAX_DIFF_SIDE_BYTES,
    )?;
    Ok(diff_sides(old.into_diff_side(), new.into_diff_side()))
}

/// Both sides of one compared file as bytes: an image, or text that does not
/// fit in a reply.
pub(crate) fn read_file_sides(
    root: &Path,
    storage: &Path,
    git: HostedGit,
    checkout: Option<WorktreeRepositorySelection>,
    request: DiffRequest,
) -> Result<RepositorySides, RpcError> {
    let image = is_repository_image(&request.path)
        || request
            .previous_path
            .as_ref()
            .is_some_and(is_repository_image);
    let path = file_path(request.path)?;
    let previous_path = request.previous_path.map(file_path).transpose()?;
    let read = |repo: &RepositoryRead<'_>, directory: Option<&ConfinedDirectory>| {
        let (old, new) = capture_sides(
            repo,
            directory,
            request.comparison,
            &path,
            previous_path.as_deref(),
            MAX_REPOSITORY_SIDE_BYTES,
        )?;
        // An SVG may be text, which has the limit of text.
        let limit = |side: CapturedSide| match side {
            CapturedSide::Bytes(bytes)
                if image
                    && bytes.len() > MAX_REPOSITORY_IMAGE_BYTES
                    && std::str::from_utf8(&bytes).is_err() =>
            {
                CapturedSide::TooLarge
            }
            side => side,
        };
        Ok(RepositorySides {
            old: limit(old).into_side(),
            new: limit(new).into_side(),
        })
    };
    if let Some(checkout) = checkout {
        return super::worktrees::read_selected(root, storage, &checkout, |repo, directory| {
            repo.git = git;
            read(repo, Some(directory))
        });
    }
    let repo = RepositoryRead::open_with(root, git)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    read(&repo, None)
}

pub(crate) fn verify_sides_scope(
    root: &Path,
    storage: &Path,
    checkout: Option<&WorktreeRepositorySelection>,
) -> Result<(), RpcError> {
    if let Some(checkout) = checkout {
        return super::worktrees::read_selected(root, storage, checkout, |_, _| Ok(()));
    }
    RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?
        .verify()
}

fn capture_sides(
    repo: &RepositoryRead<'_>,
    directory: Option<&ConfinedDirectory>,
    comparison: Comparison,
    path: &Path,
    previous_path: Option<&Path>,
    max_bytes: usize,
) -> Result<(CapturedSide, CapturedSide), RpcError> {
    let old_path = previous_path.unwrap_or(path);
    let tree = |commit: &gix::Commit<'_>, path: &Path| {
        capture_tree_side(&repo.repo, commit, path, max_bytes)
    };
    let index = |path: &Path| {
        let index = repo.repo.index_or_empty().map_err(|_| unverifiable())?;
        capture_index_side(&repo.repo, &index, path, max_bytes)
    };
    let (old, new) = match comparison {
        Comparison::Staged => {
            let mut head = repo.repo.head().map_err(|_| unverifiable())?;
            let old = if head.is_unborn() {
                CapturedSide::Missing
            } else {
                let commit = head.peel_to_commit().map_err(|_| unverifiable())?;
                tree(&commit, old_path)?
            };
            (old, index(path)?)
        }
        Comparison::Working => (
            index(old_path)?,
            match directory {
                Some(directory) => capture_stored(repo, directory, path, max_bytes)?,
                None => capture_stored(
                    repo,
                    &ConfinedDirectory::open(repo.root).map_err(|_| unverifiable())?,
                    path,
                    max_bytes,
                )?,
            }
            .side,
        ),
        Comparison::Commit { id } => {
            let (parent, commit) = first_parent(&repo.repo, &id)?;
            let old = match parent {
                Some(parent) => tree(&parent, old_path)?,
                None => CapturedSide::Missing,
            };
            (old, tree(&commit, path)?)
        }
        Comparison::Commits { old, new } => (
            tree(&commit(&repo.repo, &old)?, old_path)?,
            tree(&commit(&repo.repo, &new)?, path)?,
        ),
    };
    repo.verify()?;
    Ok((old, new))
}

/// A file this large still exports a small change.
const MAX_PATCH_SIDE_BYTES: usize = MAX_REPOSITORY_SIDE_BYTES;

/// One side of an exported patch: its content and executable bit.
pub(super) struct PatchSide {
    pub(super) content: CapturedSide,
    pub(super) executable: bool,
}

/// Both sides of one compared file. An absent comparison is HEAD versus the
/// checkout.
pub(super) fn patch_sides(
    repo: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    comparison: Option<&Comparison>,
    old_path: &Path,
    path: &Path,
) -> Result<(PatchSide, PatchSide), RpcError> {
    let tree = |commit: Option<gix::Commit<'_>>, path: &Path| {
        let Some(commit) = commit else {
            return Ok(PatchSide {
                content: CapturedSide::Missing,
                executable: false,
            });
        };
        let executable = commit
            .tree()
            .map_err(|_| unverifiable())?
            .lookup_entry_by_path(path)
            .map_err(|_| unverifiable())?
            .is_some_and(|entry| entry.mode().kind() == EntryKind::BlobExecutable);
        Ok(PatchSide {
            content: capture_tree_side(&repo.repo, &commit, path, MAX_PATCH_SIDE_BYTES)?,
            executable,
        })
    };
    let head = || {
        let mut head = repo.repo.head().map_err(|_| unverifiable())?;
        if head.is_unborn() {
            return Ok(None);
        }
        head.peel_to_commit().map(Some).map_err(|_| unverifiable())
    };
    let index = |path: &Path| {
        let index = repo.repo.index_or_empty().map_err(|_| unverifiable())?;
        let executable = index
            .entry_by_path(BStr::new(path.as_os_str().as_bytes()))
            .is_some_and(|entry| entry.mode == Mode::FILE_EXECUTABLE);
        Ok(PatchSide {
            content: capture_index_side(&repo.repo, &index, path, MAX_PATCH_SIDE_BYTES)?,
            executable,
        })
    };
    let working = |path: &Path| {
        let observed = capture_stored(repo, directory, path, MAX_PATCH_SIDE_BYTES)?;
        Ok(PatchSide {
            executable: observed
                .file_identity
                .is_some_and(|(_, _, mode, _, _)| mode & 0o100 != 0),
            content: observed.side,
        })
    };
    let sides = match comparison {
        None => (tree(head()?, old_path)?, working(path)?),
        Some(Comparison::Staged) => (tree(head()?, old_path)?, index(path)?),
        Some(Comparison::Working) => (index(old_path)?, working(path)?),
        Some(Comparison::Commit { id }) => {
            let (parent, selected) = first_parent(&repo.repo, id)?;
            (tree(parent, old_path)?, tree(Some(selected), path)?)
        }
        Some(Comparison::Commits { old, new }) => (
            tree(Some(commit(&repo.repo, old)?), old_path)?,
            tree(Some(commit(&repo.repo, new)?), path)?,
        ),
    };
    repo.verify()?;
    Ok(sides)
}

pub(crate) fn diff_sides(old: DiffSide, new: DiffSide) -> FileDiff {
    let hunks = hunks(&old, &new);
    FileDiff { old, new, hunks }
}

pub(super) fn first_parent<'repo>(
    repo: &'repo gix::Repository,
    id: &str,
) -> Result<(Option<gix::Commit<'repo>>, gix::Commit<'repo>), RpcError> {
    let selected = bounded_commit(repo, id)?;
    let parent = {
        let decoded = selected.decode().map_err(|_| unverifiable())?;
        decoded
            .parents
            .first()
            .map(|parent| {
                let id = std::str::from_utf8(parent.as_ref()).map_err(|_| unverifiable())?;
                bounded_commit(repo, id)
            })
            .transpose()?
    };
    Ok((parent, selected))
}

pub(super) fn file_path(path: FilePath) -> Result<PathBuf, RpcError> {
    let invalid = || error(RpcErrorCode::InvalidRequest, "invalid repository file path");
    if !path.within_limit() {
        return Err(invalid());
    }
    let path = crate::workspace::native_path(path).map_err(|_| invalid())?;
    if !valid_repository_path(path.as_os_str().as_bytes()) {
        return Err(invalid());
    }
    Ok(path)
}

pub(super) fn commit<'repo>(
    repo: &'repo gix::Repository,
    value: &str,
) -> Result<gix::Commit<'repo>, RpcError> {
    let id = commit_id(repo, value)?;
    repo.find_commit(id).map_err(|_| unverifiable())
}

pub(super) fn commit_id(repo: &gix::Repository, value: &str) -> Result<gix::ObjectId, RpcError> {
    commit_header(repo, value).map(|(id, _)| id)
}

fn bounded_commit<'repo>(
    repo: &'repo gix::Repository,
    value: &str,
) -> Result<gix::Commit<'repo>, RpcError> {
    let (id, size) = commit_header(repo, value)?;
    if size > MAX_COMMIT_BYTES {
        return Err(error(
            RpcErrorCode::ResourceExhausted,
            "Git commit exceeds comparison bounds",
        ));
    }
    repo.find_commit(id).map_err(|_| unverifiable())
}

fn commit_header(repo: &gix::Repository, value: &str) -> Result<(gix::ObjectId, u64), RpcError> {
    let id = gix::ObjectId::from_hex(value.as_bytes())
        .ok()
        .filter(|id| id.kind() == repo.object_hash())
        .ok_or_else(|| {
            error(
                RpcErrorCode::InvalidRequest,
                "expected a full Git commit ID",
            )
        })?;
    let header = repo
        .try_find_header(id)
        .map_err(|_| unverifiable())?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git commit is unavailable"))?;
    if header.kind() != Kind::Commit {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "expected a Git commit object",
        ));
    }
    Ok((id, header.size()))
}

pub(super) fn tree_side(
    repo: &gix::Repository,
    commit: &gix::Commit<'_>,
    path: &Path,
) -> Result<DiffSide, RpcError> {
    Ok(capture_tree_side(repo, commit, path, MAX_DIFF_SIDE_BYTES)?.into_diff_side())
}

pub(super) fn capture_tree_side(
    repo: &gix::Repository,
    commit: &gix::Commit<'_>,
    path: &Path,
    max_bytes: usize,
) -> Result<CapturedSide, RpcError> {
    let tree = commit.tree().map_err(|_| unverifiable())?;
    capture_in_tree(repo, &tree, path, max_bytes)
}

pub(super) fn capture_in_tree(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &Path,
    max_bytes: usize,
) -> Result<CapturedSide, RpcError> {
    let Some(entry) = tree
        .lookup_entry_by_path(path)
        .map_err(|_| unverifiable())?
    else {
        return Ok(CapturedSide::Missing);
    };
    if !matches!(
        entry.mode().kind(),
        EntryKind::Blob | EntryKind::BlobExecutable
    ) {
        return Ok(CapturedSide::Unsupported);
    }
    capture_blob(repo, entry.id().detach(), max_bytes)
}

pub(super) fn captured_index_side(
    repo: &gix::Repository,
    index: &gix::index::State,
    path: &Path,
) -> Result<DiffSide, RpcError> {
    Ok(capture_index_side(repo, index, path, MAX_DIFF_SIDE_BYTES)?.into_diff_side())
}

fn capture_index_side(
    repo: &gix::Repository,
    index: &gix::index::State,
    path: &Path,
    max_bytes: usize,
) -> Result<CapturedSide, RpcError> {
    let path = BStr::new(path.as_os_str().as_bytes());
    // A conflicted file compares with this side. Git left the other side
    // between the conflict markers of the working file.
    let Some(entry) = [Stage::Unconflicted, Stage::Ours]
        .into_iter()
        .find_map(|stage| index.entry_by_path_and_stage(path, stage))
    else {
        return Ok(CapturedSide::Missing);
    };
    if !matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE) {
        return Ok(CapturedSide::Unsupported);
    }
    if entry
        .flags
        .contains(gix::index::entry::Flags::INTENT_TO_ADD)
    {
        return Ok(CapturedSide::Missing);
    }
    capture_blob(repo, entry.id, max_bytes)
}

pub(super) fn blob_side(repo: &gix::Repository, id: gix::ObjectId) -> Result<DiffSide, RpcError> {
    Ok(capture_blob(repo, id, MAX_DIFF_SIDE_BYTES)?.into_diff_side())
}

fn capture_blob(
    repo: &gix::Repository,
    id: gix::ObjectId,
    max_bytes: usize,
) -> Result<CapturedSide, RpcError> {
    let header = repo.find_header(id).map_err(|_| unverifiable())?;
    if header.kind() != Kind::Blob {
        return Err(unverifiable());
    }
    if header.size() > max_bytes as u64 {
        return Ok(CapturedSide::TooLarge);
    }
    let blob = repo.find_blob(id).map_err(|_| unverifiable())?;
    if blob.data.len() > max_bytes {
        return Ok(CapturedSide::TooLarge);
    }
    Ok(CapturedSide::Bytes(blob.data.to_vec()))
}

#[derive(PartialEq, Eq)]
pub(super) enum CapturedSide {
    Bytes(Vec<u8>),
    Missing,
    TooLarge,
    Unsupported,
}

pub(super) type WorkingSide = CapturedSide;

impl CapturedSide {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            _ => 0,
        }
    }

    pub(super) fn into_diff_side(self) -> DiffSide {
        match self {
            Self::Bytes(bytes) => classify(bytes),
            Self::Missing => DiffSide::Missing,
            Self::TooLarge => DiffSide::TooLarge,
            Self::Unsupported => DiffSide::Unsupported,
        }
    }

    /// For a side captured with a limit of its own.
    pub(super) fn into_text_side(self) -> DiffSide {
        match self {
            Self::Bytes(bytes) => text_or_binary(bytes),
            side => side.into_diff_side(),
        }
    }

    fn into_side(self) -> RepositorySide {
        match self {
            Self::Bytes(bytes) => RepositorySide::Bytes(bytes),
            Self::Missing => RepositorySide::Missing,
            Self::TooLarge | Self::Unsupported => RepositorySide::Unavailable,
        }
    }
}

pub(super) fn capture_working_side(
    directory: &ConfinedDirectory,
    path: &Path,
) -> Result<WorkingSide, RpcError> {
    capture_working_observation(directory, path).map(|observed| observed.side)
}

#[derive(PartialEq, Eq)]
pub(super) struct WorkingObservation {
    pub(super) side: WorkingSide,
    file_identity: Option<(u64, u64, u32, i64, i64)>,
}

pub(super) fn capture_working_observation(
    directory: &ConfinedDirectory,
    path: &Path,
) -> Result<WorkingObservation, RpcError> {
    capture_working(directory, path, MAX_DIFF_SIDE_BYTES)
}

/// The working file as the user's Git would store it.
fn capture_stored(
    repo: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    path: &Path,
    max_bytes: usize,
) -> Result<WorkingObservation, RpcError> {
    let mut observed = capture_working(directory, path, max_bytes)?;
    if let WorkingSide::Bytes(_) = observed.side
        && let Some(mut stored) =
            index_edits::stored(repo, &[path], max_bytes, &AtomicBool::new(false))?
    {
        // Git read the file itself. It has to be the one captured here.
        if capture_working(directory, path, max_bytes)? != observed {
            return Err(error(
                RpcErrorCode::Conflict,
                "The file changed while it was compared. Try again.",
            ));
        }
        observed.side = WorkingSide::Bytes(stored.pop().ok_or_else(unverifiable)?);
    }
    Ok(observed)
}

pub(super) fn capture_working(
    directory: &ConfinedDirectory,
    path: &Path,
    max_bytes: usize,
) -> Result<WorkingObservation, RpcError> {
    let side = match directory.read_unaliased_with_metadata(path, max_bytes) {
        Ok((bytes, metadata)) => {
            return Ok(WorkingObservation {
                side: WorkingSide::Bytes(bytes),
                file_identity: Some((
                    metadata.dev(),
                    metadata.ino(),
                    metadata.mode(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )),
            });
        }
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => WorkingSide::Missing,
        Err(cause) if cause.kind() == io::ErrorKind::InvalidData => WorkingSide::TooLarge,
        Err(cause)
            if matches!(
                cause.kind(),
                io::ErrorKind::NotADirectory | io::ErrorKind::InvalidInput
            ) || cause.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) =>
        {
            WorkingSide::Unsupported
        }
        Err(_) => return Err(unverifiable()),
    };
    Ok(WorkingObservation {
        side,
        file_identity: None,
    })
}

pub(super) fn classify(bytes: Vec<u8>) -> DiffSide {
    if bytes.len() > MAX_DIFF_SIDE_BYTES {
        return DiffSide::TooLarge;
    }
    text_or_binary(bytes)
}

pub(super) fn text_or_binary(bytes: Vec<u8>) -> DiffSide {
    if bytes.contains(&0) {
        return DiffSide::Binary;
    }
    match String::from_utf8(bytes) {
        Ok(text) => DiffSide::Text { text },
        Err(_) => DiffSide::Binary,
    }
}

fn diffable(side: &DiffSide) -> Option<&str> {
    match side {
        DiffSide::Missing => Some(""),
        DiffSide::Text { text } => Some(text),
        _ => None,
    }
}

pub(super) fn line_diff(old: &DiffSide, new: &DiffSide) -> Option<Diff> {
    let input = InternedInput::new(diffable(old)?, diffable(new)?);
    Some(diff_with_slider_heuristics(Algorithm::Histogram, &input))
}

pub(super) fn hunks(old: &DiffSide, new: &DiffSide) -> Option<Vec<DiffHunk>> {
    let diff = line_diff(old, new)?;
    let mut changes = Vec::new();
    for hunk in diff.hunks() {
        if changes.len() == MAX_DIFF_HUNKS {
            return None;
        }
        changes.push(DiffHunk {
            old_start: hunk.before.start,
            old_end: hunk.before.end,
            new_start: hunk.after.start,
            new_end: hunk.after.end,
        });
    }
    Some(changes)
}
