//! Publish one commit for a verified checkout and its exact staged index.

use super::{
    Checkout, RepositoryRead, decode, index, index_error, part, put_object, real_directory,
    unverifiable, valid_repository_path,
};
use crate::repository::{
    MAX_GIT_METADATA_BYTES, MAX_GIT_METADATA_DEPTH, MAX_GIT_METADATA_ENTRIES,
    comparison::commit_id, error, git_identity::GitIdentity, metadata_limit, status::TreeBudget,
    user_git::HostedGit, verify_metadata_file,
};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::MAX_FILE_PATH_UNITS,
    repository_rpc::{
        CommitPreparation, CommitPreparationRequest, CommitReceipt, CreateCommitRequest,
        MAX_STATUS_CHANGES, WorktreeRepositorySelection,
    },
    trust_rpc::TrustCursor,
};
use gix::{
    ObjectId,
    bstr::BStr,
    index::{State, entry},
    lock::acquire::Fail,
    objs::{self, tree::EntryKind},
    refs::{
        Target,
        store::WriteReflog,
        transaction::{PreviousValue, RefEdit},
    },
    status::tree_index::TrackRenames,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    ops::ControlFlow,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// For the hooks before a commit and the signature together.
mod hooks;
mod native;
mod reflog;
mod signing;
pub(crate) use signing::cleanup as cleanup_signing_stages;

pub(in crate::repository) fn prepare(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    request: CommitPreparationRequest,
    cancelled: &AtomicBool,
) -> Result<CommitPreparation, RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git commit checkout",
        ));
    }
    let checkout = Checkout::open(root, storage, request.checkout.as_ref())?;
    Ok(observe(&checkout, authority, request.checkout.clone(), cancelled)?.preparation)
}

pub(in crate::repository) fn apply(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    identity: &GitIdentity,
    git: &HostedGit,
    request: CreateCommitRequest,
    cancelled: &AtomicBool,
) -> Result<(CommitReceipt, PostCommit), RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git commit request",
        ));
    }
    let selection = request.preparation.checkout.as_ref();
    let checkout = Checkout::open(root, storage, selection)?;
    let observed = observe(&checkout, authority, selection.cloned(), cancelled)?;
    if observed.preparation != request.preparation {
        return Err(stale());
    }
    let index = observed.index.as_ref().ok_or_else(stale)?;
    let publish = |prepared: &mut hooks::Prepared, locked: &index::LockedIndex<'_>| {
        let read = &observed.read;
        let reference = match &observed.head.target {
            Target::Symbolic(name) => name.clone(),
            Target::Object(_) => observed.head.name.clone(),
        };
        let symbolic = matches!(&observed.head.target, Target::Symbolic(_));
        let _head_lock = if symbolic {
            Some(
                gix::lock::Marker::acquire_to_hold_resource(
                    read.layout.admin.join("HEAD"),
                    Fail::Immediately,
                    None,
                    0,
                )
                .map_err(|_| stale())?,
            )
        } else {
            None
        };
        let auto_reflog = read.repo.refs.write_reflog != WriteReflog::Disable;
        let existing_ref_log = reflog_identity(read, &observed.head)?;
        let verify = || {
            check_cancelled(cancelled)?;
            locked.verify().map_err(index_error)?;
            verify_checkout(&checkout, read)?;
            let live_ref_log = reflog_identity(read, &observed.head)?;
            if !auto_reflog && live_ref_log != existing_ref_log {
                return Err(stale());
            }
            if read_head(read)? != observed.head {
                return Err(stale());
            }
            Ok(())
        };
        verify()?;
        let displayed = write_tree(read, &observed.state, cancelled)?;
        let merging = !observed.head.merging.is_empty();
        if displayed == observed.head.tree && !merging {
            return Err(error(
                RpcErrorCode::Conflict,
                "there are no staged changes to commit",
            ));
        }
        let native = git.as_deref().map(|git| native::NativeCommit {
            git,
            read,
            patience: git.patience(),
            cancelled,
        });
        let (signature, signing) = match &native {
            Some(native) => match observed.head.picking {
                Some(id) => (picked_author(read, id)?, None),
                None => (native.author()?, None),
            },
            None => identity.signature(&read.repo)?,
        };
        let draft = match &native {
            Some(native) => native.clean(&request.message)?,
            None => request.message.clone(),
        };
        let mut message = hooks::prepare(
            read,
            storage,
            native.as_ref(),
            &hooks::Draft {
                index: &index.bytes,
                message: &draft,
                author: &signature,
            },
            prepared,
            cancelled,
        )?;
        if let Some(native) = &native {
            message = native.clean(&message)?;
        }
        verify()?;
        let head_reflog = if symbolic {
            reflog::HeadReflog::prepare(read).map_err(index_error)?
        } else {
            None
        };
        let tree = match &prepared.committed {
            Some(staged) => {
                let state = decode(Some(staged), read.repo.object_hash())?;
                write_tree(read, &state, cancelled)?
            }
            None => displayed,
        };
        verify()?;

        let title = message.lines().map(str::trim).find(|line| !line.is_empty());
        let subject = format!(
            "{}: {}",
            if observed.head.parent.is_none() {
                "commit (initial)"
            } else if merging {
                "commit (merge)"
            } else if observed.head.picking.is_some() {
                "commit (cherry-pick)"
            } else {
                "commit"
            },
            title.unwrap_or_default()
        );
        if !message.ends_with('\n') {
            message.push('\n');
        }
        let parents: Vec<_> = (observed.head.parent.iter())
            .chain(&observed.head.merging)
            .copied()
            .collect();
        let (commit, committer) = if let Some(native) = &native {
            let (id, commit) = native.create(tree, &parents, &signature, &message)?;
            verify()?;
            (id, commit.committer)
        } else {
            let mut commit = objs::Commit {
                tree,
                parents: parents.into(),
                author: signature.clone(),
                committer: signature.clone(),
                encoding: None,
                message: message.into(),
                extra_headers: Vec::new(),
            };
            if let Some(signing) = signing {
                signing::sign(
                    &mut commit,
                    read.repo.object_hash(),
                    signing,
                    storage,
                    cancelled,
                )?;
                verify()?;
            }
            (write_object(read, &commit)?, signature.clone())
        };
        let expected = observed
            .head
            .parent
            .map_or(PreviousValue::MustNotExist, |id| {
                PreviousValue::MustExistAndMatch(Target::Object(id))
            });
        let mut time = gix::date::parse::TimeBuf::default();
        let committer = committer.to_ref(&mut time);
        let head_line = head_reflog
            .as_ref()
            .map(|_| reflog::line(observed.head.parent, commit, committer, &subject))
            .transpose()
            .map_err(index_error)?;
        let edit = RefEdit::update(reference.clone(), commit, expected, subject);
        // Git appends to an existing reflog even when creation is disabled.
        // This store has a single edit, whose log presence is sealed above.
        let existing_log_store = (!auto_reflog && existing_ref_log.is_some()).then(|| {
            let mut refs = read.repo.refs.clone();
            refs.write_reflog = WriteReflog::Normal;
            refs
        });
        let refs = existing_log_store.as_ref().unwrap_or(&read.repo.refs);
        let transaction = refs
            .transaction()
            .prepare([edit], Fail::Immediately, Fail::Immediately)
            .map_err(|_| stale())?;
        verify()?;
        if let Some(log) = &head_reflog {
            log.verify(read).map_err(index_error)?;
        }

        // Before the commit, so that a failure in between leaves the state
        // a stopped commit leaves.
        if let Some(staged) = prepared.staged.take() {
            locked.replace(&staged).map_err(index_error)?;
        }

        // The explicit ref remains the publication point. Check an errored
        // transaction before reporting failure or recording the companion log.
        if transaction.commit(committer).is_err()
            && !(read.verify().is_ok()
                && read
                    .repo
                    .try_find_reference(&reference)
                    .is_ok_and(|current| {
                        current
                            .is_some_and(|reference| reference.target().try_id() == Some(&commit))
                    }))
        {
            return Err(error(
                RpcErrorCode::Internal,
                "could not publish the Git commit",
            ));
        }
        finish_operation(read);
        let head_reflog_warning = head_reflog
            .zip(head_line)
            .is_some_and(|(reflog, line)| reflog.append(read, &line).is_err());
        Ok((
            CommitReceipt {
                commit: commit.to_string(),
                head_reflog_warning,
                post_commit_hook_warning: false,
            },
            PostCommit {
                checkout: selection.cloned(),
                authority: authority.clone(),
                commit,
                signature,
            },
        ))
    };
    observed
        .directory
        .with_locked_index(index, |locked| {
            let mut prepared = hooks::Prepared::default();
            let result = publish(&mut prepared, locked);
            // Git keeps what a hook staged when the commit then stops.
            if result.is_err()
                && let Some(staged) = prepared.staged.take()
            {
                let _ = locked.replace(&staged);
            }
            result
        })
        .map_err(index_error)?
}

pub(in crate::repository) struct PostCommit {
    checkout: Option<WorktreeRepositorySelection>,
    authority: TrustCursor,
    commit: ObjectId,
    signature: gix::actor::Signature,
}

impl PostCommit {
    pub(in crate::repository) fn run(
        self,
        root: &Path,
        storage: &Path,
        authority: &TrustCursor,
        git: &HostedGit,
        cancelled: &AtomicBool,
    ) -> Result<(), RpcError> {
        if authority != &self.authority {
            return Err(stale());
        }
        let checkout = Checkout::open(root, storage, self.checkout.as_ref())?;
        let read = checkout.repository()?;
        verify_checkout(&checkout, &read)?;
        if read_head(&read)?.parent != Some(self.commit) {
            return Err(stale());
        }
        hooks::post_commit(&read, git.as_deref(), &self.signature, cancelled)
    }
}

#[derive(PartialEq, Eq)]
struct ObservedHead {
    name: gix::refs::FullName,
    target: Target,
    parent: Option<ObjectId>,
    /// The other parents of a merge in progress.
    merging: Vec<ObjectId>,
    /// The commit a cherry-pick in progress copies. Its author stays.
    picking: Option<ObjectId>,
    tree: ObjectId,
}

struct Observation<'repo> {
    read: RepositoryRead<'repo>,
    directory: index::IndexDirectory,
    index: Option<index::IndexFile>,
    state: State,
    head: ObservedHead,
    preparation: CommitPreparation,
}

fn observe<'a>(
    checkout: &'a Checkout<'_>,
    authority: &TrustCursor,
    selection: Option<WorktreeRepositorySelection>,
    cancelled: &AtomicBool,
) -> Result<Observation<'a>, RpcError> {
    check_cancelled(cancelled)?;
    let read = checkout.repository()?;
    verify_checkout(checkout, &read)?;
    let head = read_head(&read)?;
    let directory = index::IndexDirectory::open(&read.layout.admin, read.layout.admin_identity)
        .map_err(index_error)?;
    let index = directory.read_file().map_err(index_error)?;
    let state = decode(
        index.as_ref().map(|file| file.bytes.as_slice()),
        read.repo.object_hash(),
    )?;
    let staged_files = if index.is_some() {
        staged_files(&read.repo, &state, head.tree, cancelled)?
    } else {
        0
    };
    let mut digest = Sha256::new();
    digest.update(b"cate-staged-commit-v1\0");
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
    match &head.target {
        Target::Symbolic(name) => {
            digest.update([1]);
            part(&mut digest, name.as_bstr().as_ref());
        }
        Target::Object(_) => digest.update([0]),
    }
    if let Some(id) = head.parent {
        part(&mut digest, id.as_slice());
    } else {
        part(&mut digest, &[]);
    }
    for id in head.merging.iter().chain(&head.picking) {
        part(&mut digest, id.as_slice());
    }
    if let Some(file) = &index {
        let (device, inode, len, seconds, nanos) = file.stamp();
        digest.update([1]);
        digest.update(device.to_le_bytes());
        digest.update(inode.to_le_bytes());
        digest.update(len.to_le_bytes());
        digest.update(seconds.to_le_bytes());
        digest.update(nanos.to_le_bytes());
        part(&mut digest, &file.bytes);
    } else {
        digest.update([0]);
    }
    verify_checkout(checkout, &read)?;
    let after = directory.read_file().map_err(index_error)?;
    if after.as_ref().map(|file| (&file.bytes, file.stamp()))
        != index.as_ref().map(|file| (&file.bytes, file.stamp()))
        || read_head(&read)? != head
    {
        return Err(stale());
    }
    check_cancelled(cancelled)?;
    let preparation = CommitPreparation {
        checkout: selection,
        head: head.parent.map(|id| id.to_string()),
        staged_files,
        merging: !head.merging.is_empty(),
        observation: digest.finalize().into(),
    };
    Ok(Observation {
        read,
        directory,
        index,
        state,
        head,
        preparation,
    })
}

fn verify_checkout(checkout: &Checkout<'_>, read: &RepositoryRead<'_>) -> Result<(), RpcError> {
    checkout.verify()?;
    read.verify()?;
    // Its stashed changes must come back, which Git does itself.
    if read.layout.admin.join("MERGE_AUTOSTASH").exists() {
        return Err(error(
            RpcErrorCode::Conflict,
            "This merge set other changes aside. Finish or abort it in a terminal.",
        ));
    }
    if read
        .repo
        .config_snapshot()
        .string("extensions.refStorage")
        .is_some_and(|value| !value.eq_ignore_ascii_case(b"files"))
    {
        return Err(error(
            RpcErrorCode::Conflict,
            "unsupported Git reference storage",
        ));
    }
    Ok(())
}

fn reflog_identity(
    read: &RepositoryRead<'_>,
    head: &ObservedHead,
) -> Result<Option<(u64, u64)>, RpcError> {
    let (admin, name) = match &head.target {
        Target::Symbolic(name) => (&read.layout.common, name),
        Target::Object(_) => (&read.layout.admin, &head.name),
    };
    let path = admin
        .join("logs")
        .join(OsStr::from_bytes(name.as_bstr().as_ref()));
    for parent in path.ancestors().skip(1).take_while(|path| *path != admin) {
        real_directory(parent).map_err(index_error)?;
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.nlink() == 1 => {
            Ok(Some((metadata.dev(), metadata.ino())))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(unverifiable()),
    }
}

fn read_head(read: &RepositoryRead<'_>) -> Result<ObservedHead, RpcError> {
    let repo = &read.repo;
    let head = repo
        .find_reference("HEAD")
        .map_err(|_| unverifiable())?
        .detach();
    let parent = match &head.target {
        Target::Symbolic(name) => {
            if !name.as_bstr().starts_with(b"refs/heads/") {
                return Err(unverifiable());
            }
            match repo.try_find_reference(name).map_err(|_| unverifiable())? {
                Some(reference) => Some(
                    reference
                        .target()
                        .try_id()
                        .ok_or_else(unverifiable)?
                        .to_owned(),
                ),
                None => None,
            }
        }
        Target::Object(id) => Some(*id),
    };
    let tree = if let Some(parent) = parent {
        repo.find_commit(parent)
            .and_then(|commit| commit.tree_id())
            .map_err(|_| unverifiable())?
            .detach()
    } else {
        repo.empty_tree().id
    };
    Ok(ObservedHead {
        name: head.name,
        target: head.target,
        parent,
        merging: named_commits(read, "MERGE_HEAD")?,
        picking: named_commits(read, "CHERRY_PICK_HEAD")?.pop(),
        tree,
    })
}

/// A cherry-picked commit keeps its author and their date.
fn picked_author(
    read: &RepositoryRead<'_>,
    id: ObjectId,
) -> Result<gix::actor::Signature, RpcError> {
    read.repo
        .find_commit(id)
        .ok()
        .and_then(|commit| commit.author().ok()?.to_owned().ok())
        .ok_or_else(unverifiable)
}

/// The commits that Git's file `name` lists for an operation in progress.
fn named_commits(read: &RepositoryRead<'_>, name: &str) -> Result<Vec<ObjectId>, RpcError> {
    let path = read.layout.admin.join(name);
    verify_metadata_file(&path)?;
    let heads = match fs::read_to_string(path) {
        Ok(heads) => heads,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unverifiable()),
    };
    heads.lines().map(|id| commit_id(&read.repo, id)).collect()
}

/// The commit exists. Git removes the same files after `git commit`, which
/// ends a merge, cherry-pick or revert. A rebase goes on in a terminal.
fn finish_operation(read: &RepositoryRead<'_>) {
    let admin = &read.layout.admin;
    let copied = ["CHERRY_PICK_HEAD", "REVERT_HEAD"]
        .map(|name| fs::remove_file(admin.join(name)).is_ok())
        .contains(&true);
    for name in [
        "MERGE_HEAD",
        "MERGE_RR",
        "MERGE_MSG",
        "MERGE_MODE",
        "SQUASH_MSG",
        "AUTO_MERGE",
    ] {
        let _ = fs::remove_file(admin.join(name));
    }
    // The last commit of a sequence also ends the sequence.
    let sequence = admin.join("sequencer");
    if copied
        && verify_metadata_file(&sequence.join("todo")).is_ok()
        && fs::read(sequence.join("todo")).is_ok_and(|todo| {
            todo.iter()
                .position(|byte| *byte == b'\n')
                .is_none_or(|end| end + 1 == todo.len())
        })
        && real_directory(&sequence).is_ok_and(|found| found.is_some())
    {
        let _ = fs::remove_dir_all(sequence);
    }
}

/// Whether two index files stage the same content. Git rewrites an index for
/// new file times alone.
fn same_content(read: &RepositoryRead<'_>, index: &[u8], other: &[u8]) -> bool {
    fn entries(state: &State) -> impl Iterator<Item = (&BStr, ObjectId, entry::Mode, u32, bool)> {
        state.entries().iter().map(|entry| {
            let added = entry.flags.contains(entry::Flags::INTENT_TO_ADD);
            (
                entry.path(state),
                entry.id,
                entry.mode,
                entry.stage_raw(),
                added,
            )
        })
    }
    let hash = read.repo.object_hash();
    index == other
        || matches!(
            (decode(Some(index), hash), decode(Some(other), hash)),
            (Ok(index), Ok(other)) if entries(&index).eq(entries(&other))
        )
}

fn staged_files(
    repo: &gix::Repository,
    state: &State,
    tree: ObjectId,
    cancelled: &AtomicBool,
) -> Result<u32, RpcError> {
    if state.entries().len() > MAX_GIT_METADATA_ENTRIES {
        return Err(metadata_limit());
    }
    TreeBudget::inspect(repo, tree, cancelled)?;
    let mut count = 0;
    repo.tree_index_status(&tree, state, None, TrackRenames::Disabled, |_, _, _| {
        count += 1;
        Ok(
            if count > MAX_STATUS_CHANGES || cancelled.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            },
        )
    })
    .map_err(|_| unverifiable())?;
    if count > MAX_STATUS_CHANGES {
        return Err(metadata_limit());
    }
    check_cancelled(cancelled)?;
    Ok(count as u32)
}

fn write_tree(
    read: &RepositoryRead<'_>,
    state: &State,
    cancelled: &AtomicBool,
) -> Result<ObjectId, RpcError> {
    let repo = &read.repo;
    let empty = repo.empty_tree();
    let mut editor = empty.edit().map_err(|_| unverifiable())?.detach();
    let validate = gix::validate::path::component::Options {
        protect_windows: false,
        protect_hfs: true,
        protect_ntfs: true,
    };
    let mut paths = BTreeSet::<&[u8]>::new();
    let mut directories = BTreeSet::<&[u8]>::new();
    let mut remaining = MAX_GIT_METADATA_BYTES;
    for entry in state.entries() {
        check_cancelled(cancelled)?;
        if entry.flags.contains(entry::Flags::INTENT_TO_ADD) {
            continue;
        }
        let path = entry.path(state);
        let bytes: &[u8] = path.as_ref();
        let kind = match entry.mode {
            entry::Mode::FILE => EntryKind::Blob,
            entry::Mode::FILE_EXECUTABLE => EntryKind::BlobExecutable,
            entry::Mode::SYMLINK => EntryKind::Link,
            entry::Mode::COMMIT => EntryKind::Commit,
            _ => return Err(unverifiable()),
        };
        if bytes.len() > MAX_FILE_PATH_UNITS
            || !valid_repository_path(bytes)
            || bytes.iter().filter(|&&byte| byte == b'/').count() > MAX_GIT_METADATA_DEPTH
            || bytes
                .rsplit(|&byte| byte == b'/')
                .enumerate()
                .any(|(index, component)| {
                    let mode = (kind == EntryKind::Link && index == 0)
                        .then_some(gix::validate::path::component::Mode::Symlink);
                    gix::validate::path::component(BStr::new(component), mode, validate).is_err()
                })
            || bytes
                .iter()
                .enumerate()
                .any(|(index, &byte)| byte == b'/' && paths.contains(&bytes[..index]))
            || !paths.insert(bytes)
            || entry.id.is_null()
        {
            return Err(unverifiable());
        }
        for (index, _) in bytes.iter().enumerate().filter(|(_, byte)| **byte == b'/') {
            if directories.insert(&bytes[..index]) {
                if directories.len() + state.entries().len() > MAX_GIT_METADATA_ENTRIES {
                    return Err(metadata_limit());
                }
                remaining = remaining
                    .checked_sub(index as u64)
                    .ok_or_else(metadata_limit)?;
            }
        }
        if kind != EntryKind::Commit
            && repo
                .find_header(entry.id)
                .map_err(|_| unverifiable())?
                .kind()
                != objs::Kind::Blob
        {
            return Err(unverifiable());
        }
        editor
            .upsert(
                bytes.split(|&byte| byte == b'/').map(BStr::new),
                kind,
                entry.id,
            )
            .map_err(|_| unverifiable())?;
    }
    editor.write(|tree| {
        check_cancelled(cancelled)?;
        write_object(read, tree)
    })
}

fn write_object(
    read: &RepositoryRead<'_>,
    object: &impl objs::WriteTo,
) -> Result<ObjectId, RpcError> {
    let mut bytes = Vec::new();
    object.write_to(&mut bytes).map_err(index_error)?;
    let kind = object.kind();
    let id =
        objs::compute_hash(read.repo.object_hash(), kind, &bytes).map_err(|_| unverifiable())?;
    put_object(read, id, kind, &bytes).map_err(index_error)?;
    Ok(id)
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(RpcErrorCode::Cancelled, "Git commit cancelled"))
    } else {
        Ok(())
    }
}

fn stale() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "the observed Git commit inputs changed or are locked",
    )
}
