use super::{
    Checkout, RepositoryRead, comparison, decode, error, index, index_path, part, working,
};
use crate::repository::user_git::HostedGit;
use crate::{TextBufferError, TextBuffers};
use cate_foundation::{ConfinedFileWriter, FileContentVersion, FileReplacementState};
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{DiffSide, DiscardPlan, DiscardRequest, FileDiff},
    trust_rpc::TrustCursor,
};
use gix::{
    bstr::BStr,
    index::entry::{Flags, Mode},
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

mod native;

pub(in crate::repository) fn prepare(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    texts: &TextBuffers,
    git: &HostedGit,
    request: DiscardRequest,
    cancelled: &AtomicBool,
) -> Result<DiscardPlan, RpcError> {
    if !request.valid() {
        return Err(unsupported());
    }
    let checkout = Checkout::open(root, storage, request.checkout.as_ref())?;
    if let Some(git) = git {
        return native::prepare(root, &checkout, authority, texts, git, &request, cancelled);
    }
    let observed = observe(&checkout, authority, &request, cancelled)?;
    texts
        .with_unbuffered_file(
            observed.path.strip_prefix(root).unwrap_or(&observed.path),
            observed.target.identity(),
            || (),
        )
        .map_err(buffer_error)?;
    Ok(DiscardPlan {
        request,
        observation: observed.observation,
        diff: observed.diff,
    })
}

pub(in crate::repository) fn apply(
    root: &Path,
    storage: &Path,
    authority: &TrustCursor,
    texts: &TextBuffers,
    git: &HostedGit,
    plan: DiscardPlan,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !plan.request.valid() {
        return Err(unsupported());
    }
    if let Some(git) = git {
        return native::apply(root, storage, authority, texts, git, &plan, cancelled);
    }
    let checkout =
        Checkout::open(root, storage, plan.request.checkout.as_ref()).map_err(|_| stale())?;
    let observed = observe(&checkout, authority, &plan.request, cancelled).map_err(|_| stale())?;
    if observed.observation != plan.observation || observed.diff != plan.diff {
        return Err(stale());
    }
    let relative = Path::new(OsStr::from_bytes(index_path(&plan.request.path)?));
    let writer = ConfinedFileWriter::open(&observed.checkout_root).map_err(|_| stale())?;
    let DiffSide::Text { text: stored } = &observed.diff.old else {
        return Err(stale());
    };
    let restored = stored.as_bytes();
    let content = FileContentVersion::of(restored);
    let replacement = match (&observed.diff.new, observed.target) {
        (
            DiffSide::Text { .. },
            Target::Existing {
                identity,
                content: working,
            },
        ) => {
            let plan = writer
                .prepare(relative, working, content)
                .map_err(|_| stale())?;
            if identity != plan.previous_identity {
                return Err(stale());
            }
            plan
        }
        (DiffSide::Missing, Target::Missing { parent, executable }) => {
            let plan = writer
                .prepare_exact_recreate(relative, content, executable)
                .map_err(|_| stale())?;
            if plan.destination_parent_identity() != Some(parent) {
                return Err(stale());
            }
            plan
        }
        _ => return Err(stale()),
    };
    texts
        .with_unbuffered_file(
            observed.path.strip_prefix(root).unwrap_or(&observed.path),
            observed.target.identity(),
            || {
                observed
                    .index
                    .with_locked_index(&observed.index_file, |locked| {
                        if writer.stage(&replacement, restored).is_err() {
                            return abandon(&writer, &replacement);
                        }
                        // Staging may change the linked checkout directory's
                        // timestamp. Reopen the original registered selection.
                        let current = Checkout::open(root, storage, plan.request.checkout.as_ref())
                            .and_then(|checkout| {
                                observe(&checkout, authority, &plan.request, cancelled)
                            });
                        if !current.is_ok_and(|current| {
                            current.observation == plan.observation && current.diff == plan.diff
                        }) || locked.verify().is_err()
                            || cancelled.load(Ordering::Relaxed)
                        {
                            return abandon(&writer, &replacement);
                        }
                        match writer.publish(&replacement) {
                            Ok(FileReplacementState::Published { .. }) => writer
                                .cleanup(&replacement, true)
                                .map_err(|_| publication_error()),
                            Err(error)
                                if replacement.recreate
                                    && error.kind() == io::ErrorKind::AlreadyExists =>
                            {
                                abandon(&writer, &replacement)
                            }
                            _ if matches!(
                                writer.observe(&replacement),
                                Ok(FileReplacementState::Staged)
                            ) =>
                            {
                                abandon(&writer, &replacement)
                            }
                            _ => Err(publication_error()),
                        }
                    })
                    .map_err(|_| stale())?
            },
        )
        .map_err(buffer_error)?
}

struct Observation {
    observation: [u8; 32],
    diff: FileDiff,
    checkout_root: PathBuf,
    path: PathBuf,
    target: Target,
    index: index::IndexDirectory,
    index_file: index::IndexFile,
}

#[derive(Clone, Copy)]
enum Target {
    Existing {
        identity: (u64, u64),
        content: FileContentVersion,
    },
    Missing {
        parent: (u64, u64),
        executable: bool,
    },
}

impl Target {
    fn identity(self) -> Option<(u64, u64)> {
        match self {
            Self::Existing { identity, .. } => Some(identity),
            Self::Missing { .. } => None,
        }
    }
}

fn observe(
    checkout: &Checkout<'_>,
    authority: &TrustCursor,
    request: &DiscardRequest,
    cancelled: &AtomicBool,
) -> Result<Observation, RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(stale());
    }
    let path = index_path(&request.path)?;
    let relative = Path::new(OsStr::from_bytes(path));
    let read = checkout.repository()?;
    let index = index::IndexDirectory::open(&read.layout.admin, read.layout.admin_identity)
        .map_err(|_| stale())?;
    let index_file = index
        .read_file()
        .map_err(|_| stale())?
        .ok_or_else(unsupported)?;
    let state = decode(Some(&index_file.bytes), read.repo.object_hash())?;
    let entry = state
        .entry_by_path(BStr::new(path))
        .ok_or_else(unsupported)?;
    let previous = comparison::captured_index_side(&read.repo, &state, relative)?;
    if !matches!(previous, DiffSide::Text { .. }) {
        return Err(unsupported());
    }
    let captured = working::capture_discarded(&read, path)?;
    let (target, current, working_observation) = match captured {
        working::WorkingCapture::Present(working) if entry.mode == working.mode => {
            let current = comparison::classify(working.bytes);
            if !matches!(current, DiffSide::Text { .. }) || previous == current {
                return Err(unsupported());
            }
            (
                Target::Existing {
                    identity: working.identity,
                    content: working.raw,
                },
                current,
                working.observation,
            )
        }
        working::WorkingCapture::Missing {
            parent,
            observation,
        } if !entry.flags.contains(Flags::SKIP_WORKTREE) => (
            Target::Missing {
                parent,
                executable: entry.mode == Mode::FILE_EXECUTABLE,
            },
            DiffSide::Missing,
            observation,
        ),
        _ => return Err(unsupported()),
    };
    let mut digest = context(checkout, authority, &read, path, Some(&index_file))?;
    if let Target::Missing {
        parent: (device, inode),
        ..
    } = target
    {
        digest.update(b"missing\0");
        digest.update(device.to_le_bytes());
        digest.update(inode.to_le_bytes());
    }
    digest.update(working_observation);
    read.verify()?;
    checkout.verify()?;
    Ok(Observation {
        observation: digest.finalize().into(),
        diff: comparison::diff_sides(previous, current),
        checkout_root: read.root.to_owned(),
        path: read.root.join(relative),
        target,
        index,
        index_file,
    })
}

/// The trust, checkout, branch, commit and index a confirmation is bound to.
fn context(
    checkout: &Checkout<'_>,
    authority: &TrustCursor,
    read: &RepositoryRead<'_>,
    path: &[u8],
    index_file: Option<&index::IndexFile>,
) -> Result<Sha256, RpcError> {
    let mut digest = Sha256::new();
    digest.update(b"cate-git-discard-v1\0");
    part(&mut digest, authority.epoch.as_str().as_bytes());
    digest.update(authority.revision.to_le_bytes());
    match checkout {
        Checkout::Primary(_) => digest.update([0]),
        Checkout::Linked(guard) => {
            digest.update([1]);
            digest.update(guard.fingerprint());
        }
    }
    let root_identity = super::real_directory(read.root)
        .map_err(|_| stale())?
        .ok_or_else(stale)?;
    for (device, inode) in [
        root_identity,
        read.layout.admin_identity,
        read.layout.common_identity,
    ] {
        digest.update(device.to_le_bytes());
        digest.update(inode.to_le_bytes());
    }
    let head = read.repo.head().map_err(|_| stale())?;
    part(
        &mut digest,
        head.referent_name()
            .map_or(&[][..], |name| name.as_bstr().as_ref()),
    );
    if let Some(commit) = crate::repository::status::head_commit(&read.repo)? {
        part(&mut digest, commit.id.as_slice());
    } else {
        part(&mut digest, &[]);
    }
    part(&mut digest, path);
    let Some(index_file) = index_file else {
        digest.update(b"no index\0");
        return Ok(digest);
    };
    part(&mut digest, &index_file.bytes);
    let (device, inode, size, seconds, nanos) = index_file.stamp();
    for value in [device, inode, size] {
        digest.update(value.to_le_bytes());
    }
    digest.update(seconds.to_le_bytes());
    digest.update(nanos.to_le_bytes());
    Ok(digest)
}

fn abandon(
    writer: &ConfinedFileWriter,
    replacement: &cate_foundation::FileReplacement,
) -> Result<(), RpcError> {
    writer
        .cleanup(replacement, false)
        .map_err(|_| publication_error())?;
    Err(stale())
}

fn buffer_error(error: TextBufferError) -> RpcError {
    match error {
        TextBufferError::Busy => {
            super::error(RpcErrorCode::ResourceExhausted, "File owner is busy")
        }
        TextBufferError::Closed => super::error(RpcErrorCode::Gone, "File owner is unavailable"),
        _ => super::error(
            RpcErrorCode::Conflict,
            "Discard requires a file without an open editor or a pending save",
        ),
    }
}

fn unsupported() -> RpcError {
    error(
        RpcErrorCode::InvalidRequest,
        "Discard requires a modified or deleted regular tracked text file",
    )
}

fn stale() -> RpcError {
    error(RpcErrorCode::Conflict, "Git discard observation changed")
}

fn publication_error() -> RpcError {
    error(
        RpcErrorCode::Internal,
        "Discard publication or cleanup could not be confirmed",
    )
}
