use super::{
    RepositoryRead, comparison, error, real_directory, unverifiable, user_git::HostedGit,
    valid_repository_path, worktrees::SelectedIndexCheckout,
};
use cate_foundation::{ConfinedDirectory, ConfinedFileWriter};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        ChangeArea, ChangeKind, Comparison, DiffRequest, FileDiff, IndexEdit, IndexEditPlan,
        IndexEditRequest, WorktreeRepositorySelection,
    },
    trust_rpc::TrustCursor,
};
use gix::{
    ObjectId,
    bstr::BStr,
    hash,
    index::{State, entry},
    objs,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

mod aside;
pub(super) mod commit;
pub(super) mod discard;
mod index;
mod shadow;
mod trash;
mod working;

type Entry = (ObjectId, entry::Mode);
type Edit<'a> = (&'a [u8], Option<Entry>);

pub(super) fn prepare(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    git: &HostedGit,
    request: IndexEditRequest,
    cancelled: &AtomicBool,
) -> Result<IndexEditPlan, RpcError> {
    let (observation, diff) = {
        let checkout = Checkout::open(root, storage, request.checkout.as_ref())?;
        let prepared = observe(&checkout, authority, git, &request, None, cancelled)?;
        (prepared.observation, prepared.diff)
    };
    Ok(IndexEditPlan {
        request,
        observation,
        diff,
    })
}

pub(super) fn apply(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    git: &HostedGit,
    plan: IndexEditPlan,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let checkout = Checkout::open(root, storage, plan.request.checkout.as_ref())?;
    let look = |stored| observe(&checkout, authority, git, &plan.request, stored, cancelled);
    let mut initial = look(None)?;
    if initial.observation != plan.observation || initial.diff != plan.diff {
        return Err(stale());
    }
    let stored = match (initial.native, git) {
        (true, Some(git)) => {
            let path = index_path(&plan.request.path)?;
            let index = initial.bytes.as_deref();
            let entry = shadow::store(git, &initial.read, index, path, cancelled)?;
            initial = look(Some(entry))?;
            if initial.observation != plan.observation || initial.diff != plan.diff {
                return Err(stale());
            }
            Some(entry)
        }
        _ => None,
    };
    if matches_edits(&initial.state, &initial.edits) {
        return Ok(());
    }
    let hash = initial.read.repo.object_hash();
    let replacement = shadow::replace(
        storage,
        hash,
        initial.bytes.as_deref(),
        &initial.edits,
        cancelled,
    )?;
    let state = decode_unmerged(Some(&replacement), hash)?;
    if !matches_edits(&state, &initial.edits)
        || !unrelated_equal(&initial.state, &state, &initial.edits)
    {
        return Err(unverifiable());
    }
    initial
        .directory
        .publish(initial.bytes.as_deref(), &replacement, || {
            let fresh = look(stored).map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
            if fresh.observation != plan.observation || fresh.edits != initial.edits {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            if let Some((id, blob)) = fresh.blob {
                put_blob(&fresh.read, id, &blob)?;
            }
            fresh
                .read
                .verify()
                .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
            checkout
                .verify()
                .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
            if cancelled.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        })
        .map_err(index_error)
}

/// What the user's Git would store for working files, for comparisons that
/// show it. None without a login shell: they then show the file itself.
pub(super) fn stored(
    read: &RepositoryRead<'_>,
    paths: &[&Path],
    limit: usize,
    cancelled: &AtomicBool,
) -> Result<Option<Vec<Vec<u8>>>, RpcError> {
    let Some(git) = read.git.as_deref().filter(|_| !paths.is_empty()) else {
        return Ok(None);
    };
    let index = index::IndexDirectory::open(&read.layout.admin, read.layout.admin_identity)
        .and_then(|directory| directory.read())
        .map_err(index_error)?;
    let paths: Vec<_> = paths
        .iter()
        .map(|path| path.as_os_str().as_bytes())
        .collect();
    let files = shadow::converted(git, read, index.as_deref(), &paths, limit, cancelled)?;
    Ok(Some(files.into_iter().map(|(bytes, _)| bytes).collect()))
}

enum Checkout<'a> {
    Primary(&'a Path),
    Linked(Box<SelectedIndexCheckout<'a>>),
}

impl<'a> Checkout<'a> {
    fn open(
        root: &'a Path,
        storage: &'a Path,
        selection: Option<&'a WorktreeRepositorySelection>,
    ) -> Result<Self, RpcError> {
        match selection {
            Some(selection) => SelectedIndexCheckout::open(root, storage, selection)
                .map(|guard| Self::Linked(Box::new(guard))),
            None => Ok(Self::Primary(root)),
        }
    }

    fn repository(&self) -> Result<RepositoryRead<'_>, RpcError> {
        match self {
            Self::Primary(root) => RepositoryRead::open(root)?.ok_or_else(unverifiable),
            Self::Linked(guard) => guard.repository(),
        }
    }

    fn verify(&self) -> Result<(), RpcError> {
        match self {
            Self::Primary(_) => Ok(()),
            Self::Linked(guard) => guard.verify(),
        }
    }
}

struct Observation<'a> {
    read: RepositoryRead<'a>,
    directory: index::IndexDirectory,
    bytes: Option<Vec<u8>>,
    state: State,
    edits: Vec<Edit<'a>>,
    blob: Option<(ObjectId, Vec<u8>)>,
    /// Only Git can store the working file. Until it did, its edit names none.
    native: bool,
    observation: [u8; 32],
    diff: FileDiff,
}

fn observe<'a>(
    checkout: &'a Checkout<'_>,
    authority: &TrustCursor,
    git: &HostedGit,
    request: &'a IndexEditRequest,
    stored: Option<Entry>,
    cancelled: &AtomicBool,
) -> Result<Observation<'a>, RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(stale());
    }
    let path = index_path(&request.path)?;
    let previous = request.previous_path.as_ref().map(index_path).transpose()?;
    if previous == Some(path) {
        return Err(invalid_path());
    }
    let mut read = checkout.repository()?;
    read.git = git.clone();
    let directory = index::IndexDirectory::open(&read.layout.admin, read.layout.admin_identity)
        .map_err(index_error)?;
    let bytes = directory.read().map_err(index_error)?;
    let hash = read.repo.object_hash();
    let state = decode_unmerged(bytes.as_deref(), hash)?;
    let head = read.repo.head().map_err(|_| unverifiable())?;
    let commit = if head.is_unborn() {
        None
    } else {
        Some(read.repo.head_commit().map_err(|_| unverifiable())?.id)
    };
    let mut digest = Sha256::new();
    digest.update(b"cate-index-edit-v2\0");
    part(&mut digest, authority.epoch.as_str().as_bytes());
    digest.update(authority.revision.to_le_bytes());
    match checkout {
        Checkout::Primary(_) => digest.update([0]),
        Checkout::Linked(guard) => {
            digest.update([1]);
            digest.update(guard.fingerprint());
        }
    }
    let root_identity = real_directory(read.root)
        .map_err(index_error)?
        .ok_or_else(unverifiable)?;
    for (device, inode) in [
        root_identity,
        read.layout.admin_identity,
        read.layout.common_identity,
    ] {
        digest.update(device.to_le_bytes());
        digest.update(inode.to_le_bytes());
    }
    digest.update([match request.edit {
        IndexEdit::Stage => 0,
        IndexEdit::Unstage => 1,
    }]);
    part(&mut digest, path);
    part(&mut digest, previous.unwrap_or_default());
    part(
        &mut digest,
        head.referent_name()
            .map_or(&[][..], |name| name.as_bstr().as_ref()),
    );
    if let Some(commit) = commit {
        part(&mut digest, commit.as_slice());
    } else {
        part(&mut digest, &[]);
    }
    digest.update([u8::from(bytes.is_some())]);
    part(&mut digest, bytes.as_deref().unwrap_or_default());

    let (area, comparison) = match request.edit {
        IndexEdit::Stage => (ChangeArea::Working, Comparison::Working),
        // Like `git reset`, this takes the version of HEAD and leaves the
        // working file. The view shows a conflict as a working change.
        IndexEdit::Unstage if conflicted(&state, path) => {
            (ChangeArea::Working, Comparison::Working)
        }
        IndexEdit::Unstage => (ChangeArea::Staged, Comparison::Staged),
    };
    if let Some(source) = previous {
        let observed = super::status::read_opened(&read, cancelled)?;
        if !observed.changes.iter().any(|change| {
            change.area == area
                && change.kind == ChangeKind::Renamed
                && wire_bytes(&change.path) == Some(path)
                && change.previous_path.as_ref().and_then(wire_bytes) == Some(source)
        }) {
            return Err(error(
                RpcErrorCode::Conflict,
                "Git rename is no longer observed",
            ));
        }
    }
    let mut blob = None;
    let mut native = false;
    let mut edits = Vec::with_capacity(1 + usize::from(previous.is_some()));
    match request.edit {
        IndexEdit::Unstage => {
            for path in std::iter::once(path).chain(previous) {
                edits.push((path, head_entry(&read, commit, path)?));
            }
        }
        IndexEdit::Stage => {
            let conversion = git.as_deref().map(|git| working::Conversion {
                git,
                index: bytes.as_deref(),
                cancelled,
            });
            if let Some(source) = previous {
                if working::capture(&read, source, None)?.is_some() {
                    return Err(stale());
                }
                edits.push((source, None));
            }
            let shown = |path| -> Result<(), RpcError> {
                if previous.is_none()
                    && selected(&state, path).is_none()
                    && !super::status::read_opened(&read, cancelled)?
                        .changes
                        .iter()
                        .any(|change| {
                            change.area == ChangeArea::Working
                                && wire_bytes(&change.path) == Some(path)
                        })
                {
                    return Err(error(
                        RpcErrorCode::Conflict,
                        "path is not an observed working change",
                    ));
                }
                Ok(())
            };
            let by_git = match &conversion {
                Some(_) => working::capture_native(&read, path)?,
                None => None,
            };
            if let Some(observation) = by_git {
                shown(path)?;
                native = true;
                digest.update([2]);
                digest.update(observation);
                let unknown = (ObjectId::null(hash), entry::Mode::FILE);
                edits.push((path, Some(stored.unwrap_or(unknown))));
            } else if let Some(working) = working::capture(&read, path, conversion.as_ref())? {
                if let Some(source) = previous
                    && selected(&state, source) != Some((working.raw_id, working.mode))
                {
                    return Err(stale());
                }
                shown(path)?;
                digest.update([1]);
                digest.update(working.observation);
                let id = objs::compute_hash(hash, objs::Kind::Blob, &working.bytes)
                    .map_err(|_| unverifiable())?;
                blob = Some((id, working.bytes));
                edits.push((path, Some((id, working.mode))));
            } else {
                if previous.is_some() {
                    return Err(stale());
                }
                digest.update([0]);
                edits.push((path, None));
            }
        }
    }
    let working_directory = ConfinedDirectory::open(read.root).map_err(index_error)?;
    let diff = comparison::read_opened(
        &read,
        &working_directory,
        DiffRequest {
            comparison,
            path: request.path.clone(),
            previous_path: request.previous_path.clone(),
        },
    )?;
    part(
        &mut digest,
        &serde_json::to_vec(&diff).map_err(|_| unverifiable())?,
    );
    checkout.verify()?;
    Ok(Observation {
        read,
        directory,
        bytes,
        state,
        edits,
        blob,
        native,
        observation: digest.finalize().into(),
        diff,
    })
}

/// An index without merge conflicts, as a commit needs it.
fn decode(bytes: Option<&[u8]>, kind: hash::Kind) -> Result<State, RpcError> {
    let state = decode_unmerged(bytes, kind)?;
    if state
        .entries()
        .iter()
        .any(|entry| entry.stage() != entry::Stage::Unconflicted)
    {
        return Err(error(
            RpcErrorCode::Conflict,
            "This checkout has merge conflicts. Resolve them and stage their files first.",
        ));
    }
    Ok(state)
}

/// An index whose files may have merge conflicts.
fn decode_unmerged(bytes: Option<&[u8]>, kind: hash::Kind) -> Result<State, RpcError> {
    let empty = State::new(kind);
    let Some(bytes) = bytes else { return Ok(empty) };
    let body_end = bytes
        .len()
        .checked_sub(kind.len_in_bytes())
        .ok_or_else(unverifiable)?;
    let (body, checksum) = bytes.split_at(body_end);
    if checksum.iter().any(|byte| *byte != 0) {
        let mut hasher = hash::io::Write::new(io::sink(), kind);
        hasher.write_all(body).map_err(index_error)?;
        if hasher
            .hash
            .try_finalize()
            .map_err(|_| unverifiable())?
            .as_slice()
            != checksum
        {
            return Err(unverifiable());
        }
    }
    let (state, _) = State::from_bytes(
        bytes,
        empty.timestamp(),
        kind,
        gix::index::decode::Options {
            thread_limit: Some(1),
            alloc_limit_bytes: Some(16 * 1024 * 1024),
            ..Default::default()
        },
    )
    .map_err(|_| unverifiable())?;
    state.verify_entries().map_err(|_| unverifiable())?;
    if state.is_sparse() || state.link().is_some() {
        return Err(error(RpcErrorCode::Conflict, "sparse or split Git index"));
    }
    Ok(state)
}

fn wire_bytes(path: &FilePath) -> Option<&[u8]> {
    match path {
        FilePath::Utf8(path) => Some(path.as_bytes()),
        FilePath::UnixBytes(path) => Some(path),
        FilePath::WindowsUtf16(_) => None,
    }
}

fn index_path(path: &FilePath) -> Result<&[u8], RpcError> {
    let bytes = wire_bytes(path).ok_or_else(invalid_path)?;
    let options = gix::validate::path::component::Options {
        protect_windows: false,
        protect_hfs: true,
        protect_ntfs: true,
    };
    if !path.within_limit()
        || !valid_repository_path(bytes)
        || bytes
            .split(|byte| *byte == b'/')
            .any(|part| gix::validate::path::component(BStr::new(part), None, options).is_err())
    {
        return Err(invalid_path());
    }
    Ok(bytes)
}

fn head_entry(
    read: &RepositoryRead<'_>,
    commit: Option<ObjectId>,
    path: &[u8],
) -> Result<Option<Entry>, RpcError> {
    let Some(commit) = commit else {
        return Ok(None);
    };
    let tree = read
        .repo
        .find_commit(commit)
        .and_then(|commit| commit.tree())
        .map_err(|_| unverifiable())?;
    tree.lookup_entry_by_path(Path::new(OsStr::from_bytes(path)))
        .map_err(|_| unverifiable())?
        .map(|entry| {
            let mode = entry::Mode::from_bits(u32::from(entry.mode().value()))
                .filter(|mode| !mode.is_sparse())
                .ok_or_else(invalid_path)?;
            Ok((entry.object_id(), mode))
        })
        .transpose()
}

/// The one staged version of `path`. A conflicted file has none.
fn selected(state: &State, path: &[u8]) -> Option<Entry> {
    state
        .entry_by_path(BStr::new(path))
        .filter(|entry| entry.stage() == entry::Stage::Unconflicted)
        .map(|entry| (entry.id, entry.mode))
}

fn conflicted(state: &State, path: &[u8]) -> bool {
    selected(state, path).is_none() && state.entry_range(BStr::new(path)).is_some()
}

fn matches_edits(state: &State, edits: &[Edit<'_>]) -> bool {
    edits.iter().all(|(path, replacement)| {
        selected(state, path) == *replacement && !conflicted(state, path)
    })
}

fn unrelated_equal(before: &State, after: &State, edits: &[Edit<'_>]) -> bool {
    fn entries<'a>(
        state: &'a State,
        edits: &'a [Edit<'_>],
    ) -> impl Iterator<Item = (&'a BStr, ObjectId, entry::Mode, entry::Stat, entry::Flags)> {
        state.entries().iter().filter_map(move |entry| {
            let name = entry.path(state);
            (!edits.iter().any(|(path, _)| name == BStr::new(path))).then_some((
                name,
                entry.id,
                entry.mode,
                entry.stat,
                entry.flags,
            ))
        })
    }
    entries(before, edits).eq(entries(after, edits))
}

fn put_blob(read: &RepositoryRead<'_>, id: ObjectId, bytes: &[u8]) -> io::Result<()> {
    put_object(read, id, objs::Kind::Blob, bytes)
}

fn put_object(
    read: &RepositoryRead<'_>,
    id: ObjectId,
    kind: objs::Kind,
    bytes: &[u8],
) -> io::Result<()> {
    if let Some(object) = read.repo.try_find_object(id).map_err(io::Error::other)? {
        return if object.kind == kind && object.data == bytes {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        };
    }
    let name = id.to_string();
    let path = Path::new("objects").join(&name[..2]).join(&name[2..]);
    let mut compressed =
        gix::zlib::stream::deflate::Write::new(Vec::new(), gix::zlib::Compression::BEST_SPEED);
    write!(&mut compressed, "{kind} {}\0", bytes.len())?;
    compressed.write_all(bytes)?;
    compressed.flush()?;
    let compressed = compressed.into_inner();
    let writer = ConfinedFileWriter::open(&read.layout.common)?;
    read.verify()
        .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
    let plan = writer.prepare_new_file(&path, &compressed, true)?;
    writer.publish_prepared_new_file(&plan, &compressed)
}

fn part(digest: &mut Sha256, value: &[u8]) {
    digest.update((value.len() as u64).to_le_bytes());
    digest.update(value);
}

fn invalid_path() -> RpcError {
    error(RpcErrorCode::InvalidRequest, "invalid Git index path")
}

fn stale() -> RpcError {
    error(RpcErrorCode::Conflict, "Git index edit observation changed")
}

fn index_error(cause: io::Error) -> RpcError {
    if cause
        .get_ref()
        .is_some_and(|error| error.is::<index::IndexSyncFailure>())
    {
        return error(
            RpcErrorCode::Internal,
            "The Git index was replaced and directory synchronization could not be confirmed.",
        );
    }
    if matches!(
        cause.kind(),
        io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    ) {
        stale()
    } else {
        unverifiable()
    }
}
