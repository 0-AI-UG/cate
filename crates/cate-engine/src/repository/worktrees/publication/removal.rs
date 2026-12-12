//! Explicit managed checkout removal into reversible, owned quarantine.

use super::*;
use crate::WorktreeBindingReservation;
use crate::repository::{MAX_GIT_METADATA_BYTES, status};
use cate_foundation::sha256_hex;
use cate_model::Document;
use cate_protocol::repository_rpc::{RemoveWorktreeRequest, WorktreeArchive, WorktreeArchiveState};
use std::os::unix::fs::MetadataExt;

const REMOVAL_JOURNAL: &str = "worktree-removal.json";

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Removals {
    entries: Vec<Removal>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    name: String,
    creation_token: String,
    #[serde(default = "initial_generation")]
    generation: u64,
    #[serde(default)]
    live_generation: u64,
    phase: RemovalPhase,
    index_digest: Option<String>,
    #[serde(default)]
    pin: Option<retention::Pin>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum RemovalPhase {
    Prepared,
    Attested,
    Quarantined,
    Restoring,
    Restored,
}

fn initial_generation() -> u64 {
    1
}

impl Removals {
    fn valid(&self) -> bool {
        let mut names = BTreeSet::new();
        let mut pins = BTreeSet::new();
        self.entries.len() <= MAX_LINKED_WORKTREES
            && self.entries.iter().all(|entry| {
                valid_name(&entry.name)
                    && names.insert(&entry.name)
                    && entry
                        .pin
                        .as_ref()
                        .is_none_or(|pin| pin.valid() && pins.insert(pin.token()))
                    && entry.generation != 0
                    && entry.live_generation <= entry.generation
                    && entry.creation_token.len() == 32
                    && entry
                        .creation_token
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                    && match (&entry.index_digest, entry.phase) {
                        (
                            Some(digest),
                            RemovalPhase::Attested
                            | RemovalPhase::Quarantined
                            | RemovalPhase::Restoring
                            | RemovalPhase::Restored,
                        ) => {
                            (entry.phase != RemovalPhase::Restored
                                || entry.live_generation == entry.generation)
                                && digest.len() == 64
                                && digest
                                    .bytes()
                                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                        }
                        (None, RemovalPhase::Prepared | RemovalPhase::Restored) => true,
                        _ => false,
                    }
            })
    }
}

fn load_removals(storage: &Path) -> Result<(JsonStore<Removals>, Removals), RpcError> {
    let mut store = JsonStore::new(
        &storage.join(REMOVAL_JOURNAL),
        MAX_JOURNAL_BYTES,
        Removals::valid,
    )
    .map_err(|_| removal_journal_error())?;
    let state = store
        .load_strict()
        .map_err(|_| removal_journal_error())?
        .unwrap_or_default();
    Ok((store, state))
}

fn ready_creation(storage: &Path, name: &str) -> Result<Intent, RpcError> {
    let (_, ledger) = load_creations(storage)?;
    ledger
        .intents
        .into_iter()
        .find(|intent| intent.name == name && intent.phase == Phase::Ready)
        .ok_or_else(|| error(RpcErrorCode::Gone, "no completed managed worktree receipt"))
}

struct Authorization {
    clean: Stage,
    index: Vec<u8>,
}

fn prepare_removal(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
    document: &Document,
    cancelled: &AtomicBool,
) -> Result<Authorization, RpcError> {
    check_cancelled(cancelled)?;
    dest.check_scope(creation)?;
    retention::require_file_refs(repository)?;
    archive::verify_private_parents(dest, repository.root)?;
    ready_checkout(repository.root, dest, creation)?;
    let target = repository.root.join(MANAGED_ROOT).join(&creation.name);
    require_unbound(document, &target)?;
    verify_pending_registration(repository, dest, creation)?;
    let observed = status::read(&target, cancelled)?;
    if observed.head.as_deref() != Some(creation.commit.as_str()) || !observed.changes.is_empty() {
        return Err(dirty());
    }
    let index = read_index(&dest.common.join(GIT_WORKTREES).join(&creation.name))?;
    let clean = stage(repository, storage, &creation.commit, cancelled)?;
    repoint(
        &clean,
        &target,
        &dest.common.join(GIT_WORKTREES).join(&creation.name),
    )?;
    let tree = operation_tree(dest, creation)?;
    tree.checkout.verify_clean(&clean, tree.active, cancelled)?;
    if tree.checkout.location(&tree)? != Location::Live
        || tree.registration.location(&tree)? != Location::Live
        || read_index(&dest.common.join(GIT_WORKTREES).join(&creation.name))? != index
    {
        return Err(dirty());
    }

    let (mut store, mut ledger) = load_removals(storage)?;
    if let Some(recorded) = ledger
        .entries
        .iter_mut()
        .find(|entry| entry.name == creation.name)
    {
        if recorded.creation_token != creation.token || recorded.phase != RemovalPhase::Restored {
            return Err(conflict());
        }
        recorded.generation = recorded.generation.checked_add(1).ok_or_else(|| {
            error(
                RpcErrorCode::ResourceExhausted,
                "Git worktree archive generations exhausted",
            )
        })?;
        recorded.phase = RemovalPhase::Prepared;
        recorded.index_digest = None;
        if recorded.pin.is_none() {
            recorded.pin = Some(retention::Pin::plan()?);
        }
    } else {
        if ledger.entries.len() >= MAX_LINKED_WORKTREES {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "Git worktree removal limit reached",
            ));
        }
        ledger.entries.push(Removal {
            name: creation.name.clone(),
            creation_token: creation.token.clone(),
            generation: initial_generation(),
            live_generation: 0,
            phase: RemovalPhase::Prepared,
            index_digest: None,
            pin: Some(retention::Pin::plan()?),
        });
    }
    store.save(&ledger).map_err(|_| removal_journal_error())?;
    retention::seal(repository, dest, storage, creation)?;
    Ok(Authorization { clean, index })
}

fn require_unbound(document: &Document, target: &Path) -> Result<(), RpcError> {
    for panel in document.panels.values() {
        let Some(id) = &panel.worktree else {
            continue;
        };
        let worktree = document.worktrees.get(id).ok_or_else(in_use)?;
        let resolved = Path::new(&worktree.path)
            .canonicalize()
            .map_err(|_| in_use())?;
        if resolved == target {
            return Err(in_use());
        }
    }
    Ok(())
}

fn require_no_document_record(
    document: &Document,
    target: &Path,
    identity: DirectoryId,
    managed: Option<&cate_model::WorktreeId>,
) -> Result<(), RpcError> {
    for (id, worktree) in &document.worktrees {
        let path = Path::new(&worktree.path);
        if managed == Some(id) && path == target {
            continue;
        }
        if !path.is_absolute() {
            return Err(in_use());
        }
        if path == target {
            return Err(model_owned());
        }
        match fs::metadata(path) {
            Ok(metadata) if (metadata.dev(), metadata.ino()) == identity => {
                return Err(model_owned());
            }
            Ok(_) => {}
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(in_use()),
        }
    }
    Ok(())
}

fn read_index(registration: &Path) -> Result<Vec<u8>, RpcError> {
    ConfinedDirectory::open(registration)
        .map_err(fs_error)?
        .read_unaliased(Path::new("index"), MAX_GIT_METADATA_BYTES as usize)
        .map_err(fs_error)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Location {
    Live,
    Archived,
}

struct Item<'a> {
    live: &'a ConfinedDirectoryPublisher,
    archive: &'a ConfinedDirectoryPublisher,
    identity: DirectoryId,
}

impl Item<'_> {
    fn location(&self, tree: &OperationTree<'_>) -> Result<Location, RpcError> {
        match (
            self.live
                .child_directory_identity(tree.active)
                .map_err(fs_error)?,
            self.archive
                .child_directory_identity(&tree.archived)
                .map_err(fs_error)?,
        ) {
            (Some(id), None) if id == self.identity => Ok(Location::Live),
            (None, Some(id)) if id == self.identity => Ok(Location::Archived),
            _ => Err(conflict()),
        }
    }

    fn archive(&self, tree: &OperationTree<'_>) -> Result<(), RpcError> {
        self.archive
            .publish(&tree.archived, self.live, tree.active, self.identity)
            .map_err(fs_error)
    }

    fn confirm_archive(&self, tree: &OperationTree<'_>) -> Result<(), RpcError> {
        self.archive
            .confirm_publication(&tree.archived, self.live, tree.active, self.identity)
            .map_err(fs_error)
    }

    fn verify_clean(
        &self,
        stage: &Stage,
        name: &OsStr,
        cancelled: &AtomicBool,
    ) -> Result<(), RpcError> {
        verify_clean_at(self.live, self.identity, stage, name, cancelled)
    }
}

fn verify_clean_at(
    target: &ConfinedDirectoryPublisher,
    identity: DirectoryId,
    stage: &Stage,
    name: &OsStr,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let writer =
        ConfinedFileWriter::open_matching(&stage.directory, stage.identity).map_err(fs_error)?;
    let scratch = writer
        .open_directory_publisher(Path::new("."))
        .map_err(fs_error)?;
    target
        .verify_directory_contents(
            (name, identity),
            &scratch,
            (OsStr::new(STAGED_NAME), directory_id(&stage.checkout())?),
            COPY_LIMITS,
            cancelled,
        )
        .map_err(|_| dirty())
}

struct OperationTree<'a> {
    active: &'a OsStr,
    archived: std::ffi::OsString,
    checkout: Item<'a>,
    registration: Item<'a>,
}

fn operation_tree<'a>(
    dest: &'a Destinations,
    creation: &'a Intent,
) -> Result<OperationTree<'a>, RpcError> {
    Ok(OperationTree {
        active: OsStr::new(&creation.name),
        archived: format!("removed-{}", creation.token).into(),
        checkout: Item {
            live: &dest.checkout,
            archive: &dest.checkout_staging,
            identity: creation.prepared_checkout.ok_or_else(conflict)?,
        },
        registration: Item {
            live: dest.registration()?,
            archive: &dest.registration_staging,
            identity: creation.prepared_registration.ok_or_else(conflict)?,
        },
    })
}

fn finish_removal(
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
    authorization: &Authorization,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    attest_removal(dest, storage, creation, authorization, cancelled)?;
    recover_removal(dest, storage, creation)
}

fn attest_removal(
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
    authorization: &Authorization,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    dest.check_scope(creation)?;
    let root = crate::workspace::native_path(creation.scope.root.clone()).map_err(fs_error)?;
    archive::verify_private_parents(dest, &root)?;
    let (mut store, mut ledger) = load_removals(storage)?;
    let entry = ledger
        .entries
        .iter_mut()
        .find(|entry| entry.name == creation.name)
        .filter(|entry| {
            entry.creation_token == creation.token && entry.phase == RemovalPhase::Prepared
        })
        .ok_or_else(conflict)?;
    let tree = operation_tree(dest, creation)?;
    let repository = repository(&root, creation.scope.root_id)?;
    let pin = entry.pin.as_ref().ok_or_else(conflict)?;
    let result = (|| {
        check_cancelled(cancelled)?;
        retention::verify(&repository, creation, pin)?;
        tree.checkout.archive(&tree)?;
        let on_archive = Item {
            live: tree.checkout.archive,
            ..tree.checkout
        };
        on_archive.verify_clean(&authorization.clean, &tree.archived, cancelled)?;
        verify_pending_registration(&repository, dest, creation)?;
        if read_index(&dest.common.join(GIT_WORKTREES).join(&creation.name))? != authorization.index
        {
            return Err(dirty());
        }
        check_cancelled(cancelled)?;
        tree.registration.archive(&tree)?;
        if read_index(&dest.common.join(STAGING_ADMIN_PARENT).join(&tree.archived))?
            != authorization.index
        {
            return Err(dirty());
        }
        on_archive.verify_clean(&authorization.clean, &tree.archived, cancelled)?;
        let refreshed = RepositoryRead::open(&root)?.ok_or_else(unverifiable)?;
        if refreshed.layout != repository.layout {
            return Err(unverifiable());
        }
        retention::verify(&refreshed, creation, pin)?;
        Ok(())
    })();
    if let Err(failure) = result {
        // A guard failed in a live attempt. Restore the exact archived dirs
        // where the old names remain available, preserving any new edits.
        restore_names(&tree)?;
        recover_removal(dest, storage, creation)?;
        return Err(failure);
    }
    // A recovered pair of renames alone cannot establish that the final
    // dirtiness and index checks finished. Record that evidence separately.
    entry.phase = RemovalPhase::Attested;
    entry.index_digest = Some(sha256_hex(&authorization.index));
    store.save(&ledger).map_err(|_| removal_journal_error())
}

fn restore_names(tree: &OperationTree<'_>) -> Result<(), RpcError> {
    let items = [
        (&tree.registration, tree.registration.location(tree)?),
        (&tree.checkout, tree.checkout.location(tree)?),
    ];
    for (item, location) in items {
        match location {
            Location::Live => item
                .live
                .confirm_publication(tree.active, item.archive, &tree.archived, item.identity)
                .map_err(fs_error)?,
            Location::Archived => item
                .live
                .publish(tree.active, item.archive, &tree.archived, item.identity)
                .map_err(fs_error)?,
        }
    }
    Ok(())
}

fn recover_removal(dest: &Destinations, storage: &Path, creation: &Intent) -> Result<(), RpcError> {
    dest.check_scope(creation)?;
    let (mut store, mut ledger) = load_removals(storage)?;
    let entry = ledger
        .entries
        .iter_mut()
        .find(|entry| entry.name == creation.name)
        .filter(|entry| entry.creation_token == creation.token)
        .ok_or_else(conflict)?;
    let tree = operation_tree(dest, creation)?;
    let phase = match (
        tree.checkout.location(&tree)?,
        tree.registration.location(&tree)?,
    ) {
        (Location::Archived, Location::Archived)
            if matches!(
                entry.phase,
                RemovalPhase::Attested | RemovalPhase::Quarantined
            ) =>
        {
            let root =
                crate::workspace::native_path(creation.scope.root.clone()).map_err(fs_error)?;
            archive::verify_private_parents(dest, &root)?;
            if let Some(pin) = &entry.pin {
                let repository = repository(&root, creation.scope.root_id)?;
                retention::verify(&repository, creation, pin)?;
            }
            let index = read_index(&dest.common.join(STAGING_ADMIN_PARENT).join(&tree.archived))?;
            if Some(sha256_hex(&index)) != entry.index_digest {
                return Err(conflict());
            }
            tree.checkout.confirm_archive(&tree)?;
            tree.registration.confirm_archive(&tree)?;
            RemovalPhase::Quarantined
        }
        (Location::Live, Location::Live)
            if matches!(entry.phase, RemovalPhase::Prepared | RemovalPhase::Restored) =>
        {
            restore_names(&tree)?;
            RemovalPhase::Restored
        }
        (Location::Archived, Location::Live | Location::Archived)
            if entry.phase == RemovalPhase::Prepared =>
        {
            restore_names(&tree)?;
            RemovalPhase::Restored
        }
        _ => return Err(conflict()),
    };
    if phase != entry.phase {
        entry.phase = phase;
        store.save(&ledger).map_err(|_| removal_journal_error())?;
    }
    Ok(())
}

fn removal_journal_error() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree removal journal is unavailable",
    )
}

fn in_use() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree is bound to a panel or its binding is uncertain",
    )
}

fn model_owned() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree still has a workspace document record",
    )
}

fn dirty() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree contains changes or its clean contents could not be verified",
    )
}

pub(crate) fn remove(
    root: &Path,
    storage: &Path,
    request: RemoveWorktreeRequest,
    reservation: &WorktreeBindingReservation,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<(WorktreeArchive, Option<PublishedWorktree>), RpcError> {
    check_cancelled(cancelled)?;
    let FilePath::Utf8(name) = &request.registration else {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid managed Git worktree name",
        ));
    };
    if !valid_name(name)
        || request.observation.len() != 64
        || !request
            .observation
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree removal observation",
        ));
    }
    let creation = ready_creation(storage, name)?;
    let target = root.join(MANAGED_ROOT).join(name);
    let publication = target
        .to_str()
        .map(|path| document_record(&creation, path, true))
        .transpose()?;
    let checkout_id = creation.prepared_checkout.ok_or_else(conflict)?;
    let previous = find_removal(storage, &creation)?;
    let expected = expected_live_observation(&creation, previous.as_ref())?;
    if request.observation != expected {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree changed before removal",
        ));
    }
    if previous
        .as_ref()
        .is_some_and(|entry| entry.phase == RemovalPhase::Restoring)
    {
        return Err(conflict());
    }

    let repository = repository(root, workspace_identity)?;
    let dest = Destinations::open_archive(&repository, workspace_identity)?;
    if let Some(sealed) = &previous
        && sealed.phase == RemovalPhase::Quarantined
    {
        dest.check_archive_scope(&creation)?;
        return Ok((
            archive::receipt(&repository, &dest, &creation, sealed),
            publication,
        ));
    }
    dest.check_scope(&creation)?;
    if matches!(
        previous.as_ref().map(|entry| entry.phase),
        Some(RemovalPhase::Prepared | RemovalPhase::Attested)
    ) {
        recover_removal(&dest, storage, &creation)?;
    }
    if let Some(sealed) = find_removal(storage, &creation)?
        && sealed.phase == RemovalPhase::Quarantined
    {
        return Ok((
            archive::receipt(&repository, &dest, &creation, &sealed),
            publication,
        ));
    }
    require_no_document_record(
        reservation.document(),
        &target,
        checkout_id,
        publication.as_ref().map(|record| &record.0),
    )?;
    let authorized = prepare_removal(
        &repository,
        &dest,
        storage,
        &creation,
        reservation.document(),
        cancelled,
    )?;
    finish_removal(&dest, storage, &creation, &authorized, cancelled)?;
    let sealed = find_removal(storage, &creation)?.ok_or_else(conflict)?;
    if sealed.phase != RemovalPhase::Quarantined {
        return Err(conflict());
    }
    let receipt = archive::receipt(&repository, &dest, &creation, &sealed);
    Ok((receipt, publication))
}

pub(super) fn archive_destinations(
    repository: &RepositoryRead<'_>,
    storage: &Path,
    creations: &Creations,
    workspace_identity: DirectoryId,
) -> Result<Option<Destinations>, RpcError> {
    let (_, removals) = load_removals(storage)?;
    let mut archived = creations.intents.iter().filter_map(|creation| {
        if creation.phase != Phase::Ready
            || creation.scope.root_id != workspace_identity
            || creation.scope.common_id != repository.layout.common_identity
        {
            return None;
        }
        let removal = removals.entries.iter().find(|removal| {
            removal.creation_token == creation.token
                && removal.name == creation.name
                && removal.phase == RemovalPhase::Quarantined
        })?;
        Some((creation, removal))
    });
    let Some(first) = archived.next() else {
        return Ok(None);
    };
    let dest = Destinations::open_archive(repository, workspace_identity)?;
    if dest.registration.is_some() {
        return Ok(Some(dest));
    }
    for (creation, removal) in std::iter::once(first).chain(archived) {
        let state = archive::receipt(repository, &dest, creation, removal).state;
        if matches!(
            state,
            WorktreeArchiveState::Recoverable | WorktreeArchiveState::RestoreBlocked
        ) {
            registration_parent::recreate(&dest, storage, creation)?;
            return Destinations::open(repository, workspace_identity, false).map(Some);
        }
    }
    Err(conflict())
}

fn raw_live_observation(creation: &Intent) -> Result<String, RpcError> {
    let root = crate::workspace::native_path(creation.scope.root.clone()).map_err(fs_error)?;
    let target = root.join(MANAGED_ROOT).join(&creation.name);
    let checkout = creation.prepared_checkout.ok_or_else(conflict)?;
    let registration = creation.prepared_registration.ok_or_else(conflict)?;
    Ok(crate::repository::worktree_observation(
        registration,
        checkout,
        &target,
    ))
}

fn expected_live_observation(
    creation: &Intent,
    removal: Option<&Removal>,
) -> Result<String, RpcError> {
    let raw = raw_live_observation(creation)?;
    let generation = removal.map_or(0, |entry| entry.live_generation);
    if generation == 0 {
        return Ok(raw);
    }
    Ok(sha256_hex(
        &[
            b"cate managed worktree live v1\0".as_slice(),
            creation.token.as_bytes(),
            &generation.to_be_bytes(),
            raw.as_bytes(),
        ]
        .concat(),
    ))
}

pub(crate) fn refresh_live_observations(
    storage: &Path,
    linked: &mut [LinkedWorktree],
) -> Result<(), RpcError> {
    let (_, removals) = load_removals(storage)?;
    if removals.entries.is_empty() {
        return Ok(());
    }
    let (_, creations) = load_creations(storage)?;
    for worktree in linked {
        let FilePath::Utf8(name) = &worktree.registration else {
            continue;
        };
        let Some(removal) = removals
            .entries
            .iter()
            .find(|entry| entry.name == name.as_str())
        else {
            continue;
        };
        let Some(creation) = creations.intents.iter().find(|entry| {
            entry.name == name.as_str()
                && entry.token == removal.creation_token
                && entry.phase == Phase::Ready
        }) else {
            continue;
        };
        let raw = raw_live_observation(creation)?;
        if worktree.observation.as_ref() == Some(&raw) {
            worktree.observation = if removal.phase == RemovalPhase::Restored {
                Some(expected_live_observation(creation, Some(removal))?)
            } else {
                None
            };
        }
    }
    Ok(())
}

/// Forget the creation and archive records of worktree `id`, whose checkout the
/// user's Git removed. Returns the reference that kept its archived commit.
pub(crate) fn retire(
    storage: &Path,
    id: &cate_model::WorktreeId,
) -> Result<Option<String>, RpcError> {
    let (mut creations, mut created) = load_creations(storage)?;
    let mut token = None;
    for intent in &created.intents {
        if intent.phase == Phase::Ready && managed_document_id(intent)? == *id {
            token = Some(intent.token.clone());
        }
    }
    let Some(token) = token else {
        return Ok(None);
    };
    let (mut removals, mut removed) = load_removals(storage)?;
    let archived = removed
        .entries
        .iter()
        .position(|entry| entry.creation_token == token);
    let reference = archived
        .map(|index| removed.entries.remove(index))
        .and_then(|entry| entry.pin)
        .map(|pin| pin.name());
    // The creation goes last: it is what finds the other record on a retry.
    if archived.is_some() {
        removals
            .save(&removed)
            .map_err(|_| removal_journal_error())?;
    }
    created.intents.retain(|intent| intent.token != token);
    creations.save(&created).map_err(|_| journal_error())?;
    Ok(reference)
}

fn find_removal(storage: &Path, creation: &Intent) -> Result<Option<Removal>, RpcError> {
    let (_, ledger) = load_removals(storage)?;
    let entry = ledger
        .entries
        .into_iter()
        .find(|entry| entry.name == creation.name);
    if entry
        .as_ref()
        .is_some_and(|entry| entry.creation_token != creation.token)
    {
        return Err(conflict());
    }
    Ok(entry)
}

pub(super) fn recover_all(
    root: &Path,
    storage: &Path,
    workspace_identity: DirectoryId,
) -> Result<(), RpcError> {
    let (_, removals) = load_removals(storage)?;
    let pending = removals.entries.iter().filter(|entry| {
        matches!(
            entry.phase,
            RemovalPhase::Prepared | RemovalPhase::Attested | RemovalPhase::Restoring
        ) || (entry.phase == RemovalPhase::Quarantined
            && entry.pin.as_ref().is_none_or(|pin| !pin.retained()))
    });
    if pending.clone().next().is_none() {
        return Ok(());
    }
    let (_, mut creations) = load_creations(storage)?;
    let repository = repository(root, workspace_identity)?;
    let mut dest = Destinations::open_archive(&repository, workspace_identity)?;
    let mut failure = None;
    for entry in pending {
        let matches = |creation: &&Intent| {
            creation.name == entry.name
                && creation.token == entry.creation_token
                && creation.phase == Phase::Ready
        };
        let result = (|| {
            if dest.registration.is_none() && entry.phase != RemovalPhase::Quarantined {
                let creation = creations
                    .intents
                    .iter()
                    .find(matches)
                    .ok_or_else(conflict)?;
                recover_pruned_registration_parent(&dest, root, storage, creation)?;
                dest = Destinations::open(&repository, workspace_identity, false)?;
                // Parent repair rebinds every ready intent in the old scope.
                (_, creations) = load_creations(storage)?;
            }
            let creation = creations
                .intents
                .iter()
                .find(matches)
                .ok_or_else(conflict)?;
            match entry.phase {
                RemovalPhase::Prepared | RemovalPhase::Attested => {
                    recover_removal(&dest, storage, creation)?;
                }
                RemovalPhase::Restoring => restoration::roll_back(&dest, storage, creation)?,
                _ => {}
            }
            retention::backfill(&repository, &dest, storage, creation)
        })();
        if let Err(error) = result {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

fn recover_pruned_registration_parent(
    dest: &Destinations,
    root: &Path,
    storage: &Path,
    creation: &Intent,
) -> Result<(), RpcError> {
    dest.check_archive_scope(creation)?;
    archive::verify_private_parents(dest, root)?;
    let active = OsStr::new(&creation.name);
    let archived = format!("removed-{}", creation.token);
    let archived = OsStr::new(&archived);
    let checkout = creation.prepared_checkout.ok_or_else(conflict)?;
    let registration = creation.prepared_registration.ok_or_else(conflict)?;
    if dest
        .checkout
        .child_directory_identity(active)
        .map_err(fs_error)?
        .is_some()
        || dest
            .checkout_staging
            .child_directory_identity(archived)
            .map_err(fs_error)?
            != Some(checkout)
        || dest
            .registration_staging
            .child_directory_identity(archived)
            .map_err(fs_error)?
            != Some(registration)
    {
        return Err(conflict());
    }
    registration_parent::recreate(dest, storage, creation)
}

pub(crate) fn recover_document_publications(
    root: &Path,
    storage: &Path,
    workspace_identity: DirectoryId,
    document: &Document,
) -> Result<Vec<Result<PublishedWorktree, RpcError>>, RpcError> {
    let (_, creations) = load_creations(storage)?;
    let (_, removals) = load_removals(storage)?;
    let mut pending = Vec::new();
    for intent in &creations.intents {
        if intent.phase != Phase::Ready {
            continue;
        }
        let Some(path) = root
            .join(MANAGED_ROOT)
            .join(&intent.name)
            .to_str()
            .map(str::to_owned)
        else {
            continue;
        };
        let removal = removals
            .entries
            .iter()
            .find(|entry| entry.name == intent.name);
        let archived = match removal {
            None => false,
            Some(entry) if entry.creation_token != intent.token => continue,
            Some(entry) if entry.phase == RemovalPhase::Quarantined => true,
            Some(entry) if entry.phase == RemovalPhase::Restored => false,
            Some(_) => continue,
        };
        let record = document_record(intent, &path, archived)?;
        let current = document.worktrees.get(&record.0);
        // The document owner chose the recorded color; a replay keeps it.
        let replayed = current.map(|current| cate_model::Worktree {
            color: current.color.clone(),
            ..record.1.clone()
        });
        if (archived && current.is_some())
            || (!archived && (current.is_none() || current != replayed.as_ref()))
        {
            pending.push((intent, removal, record));
        }
    }
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let repository = repository(root, workspace_identity)?;
    let dest = Destinations::open_archive(&repository, workspace_identity)?;
    let publications = pending
        .into_iter()
        .map(|(intent, removal, record)| {
            if let Some(removal) = removal.filter(|entry| entry.phase == RemovalPhase::Quarantined)
            {
                let receipt = archive::receipt(&repository, &dest, intent, removal);
                if !matches!(
                    receipt.state,
                    WorktreeArchiveState::Recoverable | WorktreeArchiveState::RestoreBlocked
                ) {
                    return Err(conflict());
                }
            } else {
                dest.check_scope(intent)?;
                ready_checkout(root, &dest, intent)?;
            }
            Ok(record)
        })
        .collect();
    repository.verify()?;
    Ok(publications)
}

mod archive;
mod restoration;
mod retention;
pub(crate) use archive::{archives, verify_selected as verify_archive};
pub(crate) use restoration::restore;
pub(super) use retention::require_file_refs;
#[cfg(test)]
mod tests;
