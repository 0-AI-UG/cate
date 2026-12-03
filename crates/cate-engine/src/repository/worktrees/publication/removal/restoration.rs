//! Explicit restoration of a verified managed archive.

use super::*;
use cate_protocol::repository_rpc::RestoreWorktreeRequest;

pub(crate) fn restore(
    root: &Path,
    storage: &Path,
    request: RestoreWorktreeRequest,
    reservation: &WorktreeBindingReservation,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
    check_cancelled(cancelled)?;
    let FilePath::Utf8(name) = &request.registration else {
        return Err(invalid_observation());
    };
    if !valid_name(name)
        || request.observation.len() != 64
        || !request
            .observation
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid_observation());
    }
    let creation = ready_creation(storage, name)?;
    let previous = find_removal(storage, &creation)?.ok_or_else(conflict)?;
    if archive::observation(&creation, &previous)? != request.observation {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree archive changed before restoration",
        ));
    }

    registration_parent::recover_pending(root, storage, workspace_identity)?;
    let creation = ready_creation(storage, name)?;
    let repository = repository(root, workspace_identity)?;
    let dest = Destinations::open_archive(&repository, workspace_identity)?;
    dest.check_archive_scope(&creation)?;
    if previous.phase == RemovalPhase::Restored {
        let mut ready = ready_checkout(root, &dest, &creation)?;
        ready.observation = Some(expected_live_observation(&creation, Some(&previous))?);
        let publication = document_publication(storage, &ready)?;
        return Ok((ready, publication));
    }
    if previous.phase == RemovalPhase::Restoring {
        roll_back(&dest, storage, &creation)?;
    }
    let current = find_removal(storage, &creation)?.ok_or_else(conflict)?;
    if current.phase != RemovalPhase::Quarantined
        || archive::observation(&creation, &current)? != request.observation
    {
        return Err(conflict());
    }
    let target = root.join(MANAGED_ROOT).join(name);
    require_no_document_record(
        reservation.document(),
        &target,
        creation.prepared_checkout.ok_or_else(conflict)?,
        Some(&managed_document_id(&creation)?),
    )?;
    let ready = restore_verified(&repository, &dest, storage, &creation, &current, cancelled)?;
    let publication = document_publication(storage, &ready)?;
    Ok((ready, publication))
}

pub(super) fn restore_verified(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
    removal: &Removal,
    cancelled: &AtomicBool,
) -> Result<LinkedWorktree, RpcError> {
    let clean = prove_contents(repository, dest, storage, creation, removal, cancelled)?;
    if let Some(branch) = &creation.pr_branch {
        branch.require_unoccupied(repository, None)?;
    }
    let root = repository.root;
    let checkout = root.join(MANAGED_ROOT).join(&creation.name);
    let registration = dest.common.join(GIT_WORKTREES).join(&creation.name);
    let expected_index = removal.index_digest.as_deref().ok_or_else(conflict)?;
    let rebound = if dest.registration.is_none() {
        registration_parent::recreate(dest, storage, creation)?;
        Some((
            Destinations::open(repository, creation.scope.root_id, false)?,
            ready_creation(storage, &creation.name)?,
        ))
    } else {
        None
    };
    let (dest, creation) = rebound
        .as_ref()
        .map_or((dest, creation), |(dest, creation)| (dest, creation));
    dest.check_scope(creation)?;
    let tree = operation_tree(dest, creation)?;
    change_phase(
        storage,
        creation,
        removal.generation,
        RemovalPhase::Quarantined,
        RemovalPhase::Restoring,
    )?;

    let result = (|| {
        restore_names(&tree)?;
        verify_pending_registration(repository, dest, creation)?;
        if let Some(branch) = &creation.pr_branch {
            branch.require_unoccupied(repository, Some(&creation.name))?;
        }
        verify_index(&registration, expected_index)?;
        tree.checkout.verify_clean(&clean, tree.active, cancelled)?;
        let status = status::read(&checkout, cancelled)?;
        if status.head.as_deref() != Some(creation.commit.as_str()) || !status.changes.is_empty() {
            return Err(dirty());
        }
        repository.verify()?;
        ready_checkout(root, dest, creation)
    })();
    let mut ready = match result {
        Ok(ready) => ready,
        Err(error) => {
            roll_back(dest, storage, creation)?;
            return Err(error);
        }
    };
    change_phase(
        storage,
        creation,
        removal.generation,
        RemovalPhase::Restoring,
        RemovalPhase::Restored,
    )?;
    let sealed = find_removal(storage, creation)?.ok_or_else(conflict)?;
    ready.observation = Some(expected_live_observation(creation, Some(&sealed))?);
    Ok(ready)
}

pub(super) fn prove_contents(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
    removal: &Removal,
    cancelled: &AtomicBool,
) -> Result<Stage, RpcError> {
    check_cancelled(cancelled)?;
    if archive::receipt(repository, dest, creation, removal).state
        != WorktreeArchiveState::Recoverable
    {
        return Err(conflict());
    }
    let checkout = repository.root.join(MANAGED_ROOT).join(&creation.name);
    let registration = dest.common.join(GIT_WORKTREES).join(&creation.name);
    let clean = stage(repository, storage, &creation.commit, cancelled)?;
    repoint(&clean, &checkout, &registration)?;
    let archived = format!("removed-{}", creation.token);
    verify_clean_at(
        &dest.checkout_staging,
        creation.prepared_checkout.ok_or_else(conflict)?,
        &clean,
        OsStr::new(&archived),
        cancelled,
    )?;
    let expected_index = removal.index_digest.as_deref().ok_or_else(conflict)?;
    verify_index(
        &dest.common.join(STAGING_ADMIN_PARENT).join(&archived),
        expected_index,
    )?;
    check_cancelled(cancelled)?;
    Ok(clean)
}

pub(super) fn roll_back(
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
) -> Result<(), RpcError> {
    dest.check_scope(creation)?;
    let root = crate::workspace::native_path(creation.scope.root.clone()).map_err(fs_error)?;
    archive::verify_private_parents(dest, &root)?;
    let removal = find_removal(storage, creation)?.ok_or_else(conflict)?;
    if removal.phase != RemovalPhase::Restoring {
        return Err(conflict());
    }
    let tree = operation_tree(dest, creation)?;
    let locations = [
        (&tree.checkout, tree.checkout.location(&tree)?),
        (&tree.registration, tree.registration.location(&tree)?),
    ];
    for (item, location) in locations {
        match location {
            Location::Live => item.archive(&tree)?,
            Location::Archived => item.confirm_archive(&tree)?,
        }
    }
    change_phase(
        storage,
        creation,
        removal.generation,
        RemovalPhase::Restoring,
        RemovalPhase::Quarantined,
    )
}

fn change_phase(
    storage: &Path,
    creation: &Intent,
    generation: u64,
    before: RemovalPhase,
    after: RemovalPhase,
) -> Result<(), RpcError> {
    let (mut store, mut ledger) = load_removals(storage)?;
    let row = ledger
        .entries
        .iter_mut()
        .find(|entry| {
            entry.name == creation.name
                && entry.creation_token == creation.token
                && entry.generation == generation
                && entry.phase == before
        })
        .ok_or_else(conflict)?;
    row.phase = after;
    if after == RemovalPhase::Restored {
        row.live_generation = generation;
    }
    store.save(&ledger).map_err(|_| removal_journal_error())
}

fn verify_index(path: &Path, expected: &str) -> Result<(), RpcError> {
    if sha256_hex(&read_index(path)?) != expected {
        return Err(conflict());
    }
    Ok(())
}

fn invalid_observation() -> RpcError {
    error(
        RpcErrorCode::InvalidRequest,
        "invalid Git worktree restoration observation",
    )
}

#[cfg(test)]
mod tests;
