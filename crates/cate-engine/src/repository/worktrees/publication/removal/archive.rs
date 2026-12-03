//! Count-bounded inventory of durable removal reservations. Disk usage and
//! deletion require their own policies. Observation never changes either tree.

use super::*;
use cate_protocol::repository_rpc::VerifyWorktreeArchiveRequest;
use std::os::unix::fs::MetadataExt;

use WorktreeArchiveState as ArchiveState;

pub(crate) fn archives(root: &Path, storage: &Path) -> Result<Vec<WorktreeArchive>, RpcError> {
    let (_, removals) = load_removals(storage)?;
    if removals.entries.is_empty() {
        return Ok(Vec::new());
    }
    let (_, creations) = load_creations(storage)?;
    let context = directory_id(root)
        .and_then(|identity| {
            let repository = repository(root, identity)?;
            let dest = Destinations::open_archive(&repository, identity)?;
            Ok((repository, dest))
        })
        .ok();
    Ok(observe_inventory(
        context
            .as_ref()
            .map(|(repository, dest)| (repository, dest)),
        removals,
        &creations,
    ))
}

/// Verify the content of one observed archive without modifying its checkout,
/// Git registration, retention ref or journal.
pub(crate) fn verify_selected(
    root: &Path,
    storage: &Path,
    request: VerifyWorktreeArchiveRequest,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<WorktreeArchive, RpcError> {
    check_cancelled(cancelled)?;
    let FilePath::Utf8(name) = &request.registration else {
        return Err(invalid_observation());
    };
    if !valid_name(name) || !valid_observation(&request.observation) {
        return Err(invalid_observation());
    }
    let selected = || -> Result<_, RpcError> {
        let creation = ready_creation(storage, name)?;
        let removal = find_removal(storage, &creation)?.ok_or_else(conflict)?;
        if removal.phase != RemovalPhase::Quarantined
            || !removal.pin.as_ref().is_some_and(retention::Pin::retained)
            || observation(&creation, &removal)? != request.observation
        {
            return Err(conflict());
        }
        Ok((creation, removal))
    };
    let (creation, removal) = selected()?;
    {
        let source = repository(root, workspace_identity)?;
        let dest = Destinations::open_archive(&source, workspace_identity)?;
        restoration::prove_contents(&source, &dest, storage, &creation, &removal, cancelled)?;
    }
    check_cancelled(cancelled)?;

    // Reopen Git state after the bounded comparison so a changed packed ref,
    // a replaced archive or a concurrent publication cannot reuse its result.
    let (current, retained) = selected()?;
    if current.scope != creation.scope {
        return Err(conflict());
    }
    let source = repository(root, workspace_identity)?;
    let dest = Destinations::open_archive(&source, workspace_identity)?;
    let verified = receipt(&source, &dest, &current, &retained);
    check_cancelled(cancelled)?;
    if verified.state != ArchiveState::Recoverable
        || verified.observation.as_deref() != Some(request.observation.as_str())
    {
        return Err(conflict());
    }
    Ok(verified)
}

fn invalid_observation() -> RpcError {
    error(
        RpcErrorCode::InvalidRequest,
        "invalid Git worktree archive verification observation",
    )
}

#[cfg(test)]
fn retained_archives(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
) -> Result<Vec<WorktreeArchive>, RpcError> {
    let (_, removals) = load_removals(storage)?;
    let (_, creations) = load_creations(storage)?;
    Ok(observe_inventory(
        Some((repository, dest)),
        removals,
        &creations,
    ))
}

fn observe_inventory(
    context: Option<(&RepositoryRead<'_>, &Destinations)>,
    removals: Removals,
    creations: &Creations,
) -> Vec<WorktreeArchive> {
    removals
        .entries
        .into_iter()
        .filter_map(|removal| {
            let creation = creations.intents.iter().find(|record| {
                record.name == removal.name
                    && record.token == removal.creation_token
                    && record.phase == Phase::Ready
            });
            let state = context
                .zip(creation)
                .and_then(|((repository, dest), creation)| {
                    observe(repository, dest, creation, &removal).ok()
                })
                .unwrap_or(Some(ArchiveState::Unverified))?;
            Some(WorktreeArchive {
                observation: if state == ArchiveState::Recoverable {
                    creation.and_then(|creation| observation(creation, &removal).ok())
                } else {
                    None
                },
                registration: FilePath::Utf8(removal.name),
                state,
            })
        })
        .collect()
}

pub(super) fn receipt(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    creation: &Intent,
    removal: &Removal,
) -> WorktreeArchive {
    let state = observe(repository, dest, creation, removal)
        .ok()
        .flatten()
        .unwrap_or(ArchiveState::Unverified);
    WorktreeArchive {
        observation: if state == ArchiveState::Recoverable {
            observation(creation, removal).ok()
        } else {
            None
        },
        registration: FilePath::Utf8(removal.name.clone()),
        state,
    }
}

pub(super) fn observation(creation: &Intent, removal: &Removal) -> Result<String, RpcError> {
    let index = removal.index_digest.as_ref().ok_or_else(conflict)?;
    let root = crate::workspace::native_path(creation.scope.root.clone()).map_err(fs_error)?;
    let path = root.join(MANAGED_ROOT).join(&creation.name);
    let registration = creation.prepared_registration.ok_or_else(conflict)?;
    let checkout = creation.prepared_checkout.ok_or_else(conflict)?;
    let live = crate::repository::worktree_observation(registration, checkout, &path);
    let generation = removal.generation.to_be_bytes();
    let mut observation = [
        b"cate worktree archive v1\0".as_slice(),
        creation.token.as_bytes(),
        generation.as_slice(),
        live.as_bytes(),
        index.as_bytes(),
    ]
    .concat();
    if let Some(pin) = &removal.pin {
        observation.extend_from_slice(b"retention\0");
        observation.extend_from_slice(pin.token().as_bytes());
        observation.push(u8::from(pin.retained()));
        observation.extend_from_slice(creation.commit.as_bytes());
    }
    Ok(sha256_hex(&observation))
}

fn observe(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    creation: &Intent,
    removal: &Removal,
) -> Result<Option<ArchiveState>, RpcError> {
    dest.check_archive_scope(creation)?;
    let phase = removal.phase;
    if phase == RemovalPhase::Quarantined {
        let index_digest = removal.index_digest.as_deref().ok_or_else(conflict)?;
        verify_archive(repository, dest, creation, index_digest)?;
        if let Some(pin) = &removal.pin {
            retention::verify(repository, creation, pin)?;
        }
        let active = OsStr::new(&creation.name);
        let checkout = dest
            .checkout
            .child_directory_identity(active)
            .map_err(fs_error)?;
        let registration = dest.registration_child_identity(active)?;
        let blocked = checkout.is_some() || registration.is_some();
        return Ok(Some(if blocked {
            ArchiveState::RestoreBlocked
        } else {
            ArchiveState::Recoverable
        }));
    }

    let pair = operation_tree(dest, creation)?;
    let checkout = pair.checkout.location(&pair)?;
    let registration = pair.registration.location(&pair)?;
    match (phase, checkout, registration) {
        (RemovalPhase::Restored, Location::Live, Location::Live) => Ok(None),
        (RemovalPhase::Prepared, Location::Live | Location::Archived, Location::Live)
        | (
            RemovalPhase::Prepared | RemovalPhase::Attested,
            Location::Archived,
            Location::Archived,
        ) => Ok(Some(ArchiveState::Pending)),
        (RemovalPhase::Restoring, Location::Archived, Location::Live | Location::Archived)
        | (RemovalPhase::Restoring, Location::Live, Location::Live) => {
            Ok(Some(ArchiveState::Pending))
        }
        _ => Err(conflict()),
    }
}

pub(super) fn verify_private_parents(dest: &Destinations, root: &Path) -> Result<(), RpcError> {
    for (path, parent) in [
        (root.join(STAGING_CHECKOUT_PARENT), &dest.checkout_staging),
        (
            dest.common.join(STAGING_ADMIN_PARENT),
            &dest.registration_staging,
        ),
    ] {
        let metadata = fs::symlink_metadata(path).map_err(fs_error)?;
        if !metadata.is_dir()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o7777 != 0o700
            || parent.identity().map_err(fs_error)? != (metadata.dev(), metadata.ino())
        {
            return Err(conflict());
        }
    }
    Ok(())
}

pub(super) fn verify_archive(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    creation: &Intent,
    index_digest: &str,
) -> Result<(), RpcError> {
    let root = repository.root;
    verify_private_parents(dest, root)?;
    commit_id(&repository.repo, &creation.commit)?;
    let active = OsStr::new(&creation.name);
    let archived = format!("removed-{}", creation.token);
    let checkout = root.join(STAGING_CHECKOUT_PARENT).join(&archived);
    let original_checkout = root.join(MANAGED_ROOT).join(active);
    let registration = dest.common.join(STAGING_ADMIN_PARENT).join(&archived);
    let original_registration = dest.common.join(GIT_WORKTREES).join(active);
    let checkout_id = creation.prepared_checkout.ok_or_else(conflict)?;
    let registration_id = creation.prepared_registration.ok_or_else(conflict)?;

    let checkout = ConfinedFileWriter::open_matching(&checkout, checkout_id).map_err(fs_error)?;
    let registration =
        ConfinedFileWriter::open_matching(&registration, registration_id).map_err(fs_error)?;
    read_equals(
        &checkout,
        ".git",
        &[
            b"gitdir: ",
            original_registration.as_os_str().as_bytes(),
            b"\n",
        ]
        .concat(),
    )?;
    read_equals(
        &registration,
        "gitdir",
        &[original_checkout.join(".git").as_os_str().as_bytes(), b"\n"].concat(),
    )?;
    read_equals(&registration, "commondir", b"../..")?;
    read_equals(&registration, "HEAD", creation.head().as_bytes())?;
    if let Some(branch) = &creation.pr_branch {
        branch.verify_tip(repository, &creation.commit)?;
    }
    let index = registration
        .read_unaliased(Path::new("index"), MAX_GIT_METADATA_BYTES as usize)
        .map_err(fs_error)?;
    if sha256_hex(&index) != index_digest {
        return Err(conflict());
    }
    read_equals(
        &registration,
        "locked",
        format!("Cate worktree {}", creation.token).as_bytes(),
    )?;
    if dest
        .checkout_staging
        .child_directory_identity(OsStr::new(&archived))
        .map_err(fs_error)?
        != Some(checkout_id)
        || dest
            .registration_staging
            .child_directory_identity(OsStr::new(&archived))
            .map_err(fs_error)?
            != Some(registration_id)
    {
        return Err(conflict());
    }
    verify_private_parents(dest, root)
}

fn read_equals(
    directory: &ConfinedFileWriter,
    entry: &str,
    expected: &[u8],
) -> Result<(), RpcError> {
    let contents = directory
        .read_unaliased(Path::new(entry), MAX_GIT_LINK_BYTES)
        .map_err(fs_error)?;
    if contents != expected && contents.strip_suffix(b"\n") != Some(expected) {
        return Err(conflict());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
