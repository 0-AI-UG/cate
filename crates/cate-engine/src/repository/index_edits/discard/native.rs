//! Discard on a host with a login shell. Tracked files come back as the
//! user's Git checks them out, whatever kind they are. Untracked files go to
//! the user's trash.

use super::{buffer_error, context, stale};
use crate::{
    TextBuffers,
    repository::{
        RepositoryRead, comparison, error,
        index_edits::{
            Checkout,
            aside::{Aside, NotTaken, WorkingEntry, place},
            conflicted, decode_unmerged, index, index_path, shadow,
            trash::Trash,
        },
        user_git::UserGit,
    },
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{Comparison, DiffRequest, DiffSide, DiscardPlan, DiscardRequest, FileDiff},
    trust_rpc::TrustCursor,
};
use gix::{
    bstr::BStr,
    index::entry::{Flags, Mode},
};
use std::{
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Observed<'a> {
    read: RepositoryRead<'a>,
    observation: [u8; 32],
    diff: FileDiff,
    path: PathBuf,
    working: Option<WorkingEntry>,
    index: index::IndexDirectory,
    index_file: Option<index::IndexFile>,
    tracked: bool,
}

pub(super) fn prepare(
    root: &Path,
    checkout: &Checkout<'_>,
    authority: &TrustCursor,
    texts: &TextBuffers,
    git: &Arc<UserGit>,
    request: &DiscardRequest,
    cancelled: &AtomicBool,
) -> Result<DiscardPlan, RpcError> {
    let observed = observe(checkout, authority, git, request, cancelled)?;
    let file = observed.read.root.join(&observed.path);
    texts
        .with_unbuffered_file(
            file.strip_prefix(root).unwrap_or(&file),
            observed.working.map(|working| working.identity),
            || (),
        )
        .map_err(buffer_error)?;
    Ok(DiscardPlan {
        request: request.clone(),
        observation: observed.observation,
        diff: observed.diff,
    })
}

pub(super) fn apply(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    texts: &TextBuffers,
    git: &Arc<UserGit>,
    plan: &DiscardPlan,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let selection = plan.request.checkout.as_ref();
    let checkout = Checkout::open(root, storage, selection).map_err(|_| stale())?;
    let observed =
        observe(&checkout, authority, git, &plan.request, cancelled).map_err(|_| stale())?;
    if observed.observation != plan.observation || observed.diff != plan.diff {
        return Err(stale());
    }
    let (read, path) = (&observed.read, observed.path.as_path());
    let mut aside = Aside::new(read)?;
    let files = aside.path().join("files");
    if let Some(index_file) = observed.index_file.as_ref().filter(|_| observed.tracked) {
        shadow::check_out(git, read, &index_file.bytes, path, &files, cancelled)?;
    }
    let mut finish = || {
        // A linked checkout's folder can have changed by the private folder.
        Checkout::open(root, storage, selection).map_err(|_| stale())?;
        read.verify().map_err(|_| stale())?;
        if cancelled.load(Ordering::Relaxed) {
            return Err(stale());
        }
        if let Some(working) = &observed.working {
            match aside.take(read.root, path, working, cancelled) {
                Ok(()) => {}
                Err(NotTaken::Changed) => return Err(stale()),
                Err(NotTaken::Failed) if aside.holds_file() => {
                    return Err(failed(&aside_note(&files)));
                }
                Err(NotTaken::Failed) => return Err(failed("The file was left unchanged.")),
            }
        }
        let moved = if observed.tracked {
            place(&files, read.root, path)
        } else {
            Trash::of(&git.environment)
                .ok_or_else(|| io::ErrorKind::NotFound.into())
                .and_then(|trash| aside.trash(&read.root.join(path), &trash))
        };
        match moved {
            Ok(()) => {
                aside.release();
                Ok(())
            }
            Err(cause) => {
                if aside.put_back(read.root, path).is_err() {
                    return Err(failed(&aside_note(&files)));
                }
                Err(match cause.kind() {
                    io::ErrorKind::AlreadyExists if observed.tracked => stale(),
                    _ if observed.tracked => failed("The file was left unchanged."),
                    _ => failed("The trash did not take the file, which was left unchanged."),
                })
            }
        }
    };
    let file = read.root.join(path);
    texts
        .with_unbuffered_file(
            file.strip_prefix(root).unwrap_or(&file),
            observed.working.map(|working| working.identity),
            || match &observed.index_file {
                Some(index_file) => observed
                    .index
                    .with_locked_index(index_file, |_| finish())
                    .map_err(|_| stale())?,
                None => finish(),
            },
        )
        .map_err(buffer_error)?
}

fn observe<'a>(
    checkout: &'a Checkout<'_>,
    authority: &TrustCursor,
    git: &Arc<UserGit>,
    request: &DiscardRequest,
    cancelled: &AtomicBool,
) -> Result<Observed<'a>, RpcError> {
    let path = index_path(&request.path)?;
    let relative = Path::new(OsStr::from_bytes(path));
    let mut read = checkout.repository()?;
    read.git = Some(Arc::clone(git));
    let index = index::IndexDirectory::open(&read.layout.admin, read.layout.admin_identity)
        .map_err(|_| stale())?;
    let index_file = index.read_file().map_err(|_| stale())?;
    let state = decode_unmerged(
        index_file.as_ref().map(|file| file.bytes.as_slice()),
        read.repo.object_hash(),
    )?;
    if conflicted(&state, path) {
        return Err(error(
            RpcErrorCode::Conflict,
            "This file has a merge conflict. Discard would have to pick a side; resolve and stage it instead.",
        ));
    }
    let entry = state.entry_by_path(BStr::new(path));
    if entry.is_some_and(|entry| {
        entry.mode == Mode::COMMIT
            || entry
                .flags
                .intersects(Flags::INTENT_TO_ADD | Flags::SKIP_WORKTREE)
    }) {
        return Err(unsupported());
    }
    let working =
        WorkingEntry::read(read.root, relative, cancelled).map_err(|cause| match cause.kind() {
            io::ErrorKind::Interrupted => stale(),
            _ => unsupported(),
        })?;
    let directory = ConfinedDirectory::open(read.root).map_err(|_| stale())?;
    let diff = comparison::read_opened(
        &read,
        &directory,
        DiffRequest {
            comparison: Comparison::Working,
            path: request.path.clone(),
            previous_path: None,
        },
    )?;
    let changed = match (entry, &working) {
        (None, working) => working.is_some(),
        (Some(_), None) => true,
        (Some(entry), Some(working)) => {
            let mode = if working.is_symlink() {
                Mode::SYMLINK
            } else if working.mode & 0o100 != 0 {
                Mode::FILE_EXECUTABLE
            } else {
                Mode::FILE
            };
            mode != entry.mode || !matches!(diff.old, DiffSide::Text { .. }) || diff.old != diff.new
        }
    };
    if !changed {
        return Err(unsupported());
    }
    let mut digest = context(checkout, authority, &read, path, index_file.as_ref())?;
    match &working {
        Some(working) => working.observe(&mut digest),
        None => sha2::Digest::update(&mut digest, b"missing\0"),
    }
    read.verify()?;
    checkout.verify()?;
    let tracked = entry.is_some();
    Ok(Observed {
        read,
        observation: sha2::Digest::finalize(digest).into(),
        diff,
        path: relative.to_owned(),
        working,
        index,
        index_file,
        tracked,
    })
}

fn aside_note(files: &Path) -> String {
    let folder = files.parent().unwrap_or(files);
    format!(
        "Its path is taken. Your version is in {}.",
        folder.display()
    )
}

fn failed(note: &str) -> RpcError {
    error(
        RpcErrorCode::Conflict,
        &format!("Could not discard this file. {note}"),
    )
}

fn unsupported() -> RpcError {
    error(
        RpcErrorCode::InvalidRequest,
        "Discard requires a changed file or symlink",
    )
}
