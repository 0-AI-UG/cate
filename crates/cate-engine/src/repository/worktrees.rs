use super::{
    GitLayout, RegisteredCheckout, RepositoryRead, checkout, common_git_dir, error, git_layout,
    inventory, native, real_directory, registered_checkout_path, unverifiable,
};
use cate_foundation::{ConfinedDirectory, JsonStore};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::{FileHandoff, FilePath},
    repository_rpc::{
        AdoptWorktreeRequest, ExternalFileRequest, ExternalFileTarget, ForgetWorktreeRequest,
        LinkedCheckout, LinkedWorktree, MAX_LINKED_WORKTREES, WorktreeInventory, WorktreeRecord,
        WorktreeRepositorySelection,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const JOURNAL: &str = "worktrees.json";
const MAX_JOURNAL_BYTES: usize = 512 * 1024;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    adopted: Vec<Adoption>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Adoption {
    registration: FilePath,
    identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<AdoptionProvenance>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdoptionProvenance {
    checkout_path_hash: String,
    generation: [u8; 16],
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    registration: (u64, u64),
    checkout: (u64, u64),
}

#[derive(PartialEq, Eq)]
enum CheckoutOwner {
    Managed(String),
    Adopted(Option<[u8; 16]>),
}

impl Journal {
    fn valid(&self) -> bool {
        if self.adopted.len() > MAX_LINKED_WORKTREES {
            return false;
        }
        let mut names = BTreeSet::new();
        self.adopted.iter().all(|entry| {
            valid_registration(&entry.registration)
                && names.insert(&entry.registration)
                && entry
                    .provenance
                    .as_ref()
                    .is_none_or(|provenance| valid_observation(&provenance.checkout_path_hash))
        })
    }
}

fn valid_registration(name: &FilePath) -> bool {
    name.is_name() && crate::workspace::native_path(name.clone()).is_ok()
}

fn load(storage: &Path) -> Result<(JsonStore<Journal>, Journal), RpcError> {
    let mut store = JsonStore::new(&storage.join(JOURNAL), MAX_JOURNAL_BYTES, Journal::valid)
        .map_err(|_| blocked())?;
    let state = store
        .load_strict()
        .map_err(|_| blocked())?
        .unwrap_or_default();
    Ok((store, state))
}

fn blocked() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree adoption records are unavailable",
    )
}

pub(crate) fn list(root: &Path, storage: &Path) -> Result<WorktreeInventory, RpcError> {
    let mut result = inventory(root)?;
    publication::refresh_live_observations(storage, &mut result.linked)?;
    let (_, state) = load(storage)?;
    result.archives = publication::archives(root, storage)?;
    let managed = publication::records(root, storage, &result.linked)?;
    let layout = if state.adopted.is_empty() {
        None
    } else {
        git_layout(root, true).ok().flatten()
    };
    result.records = state
        .adopted
        .into_iter()
        .map(|record| {
            let found = result
                .linked
                .iter()
                .find(|entry| entry.registration == record.registration);
            let live = found
                .and_then(|entry| verified_identity(root, entry).ok())
                .is_some_and(|identity| identity == record.identity);
            if live {
                WorktreeRecord::Adopted {
                    registration: record.registration,
                }
            } else if !managed
                .iter()
                .any(|managed| managed.registration() == &record.registration)
                && !result
                    .archives
                    .iter()
                    .any(|archive| archive.registration == record.registration)
                && let Some(observation) = layout
                    .as_ref()
                    .and_then(|layout| stale_adoption(root, layout, &record))
            {
                WorktreeRecord::StaleAdoption {
                    registration: record.registration,
                    observation,
                }
            } else {
                WorktreeRecord::Stale {
                    registration: record.registration,
                }
            }
        })
        .collect();
    result.records.extend(managed.into_iter().filter(|record| {
        let WorktreeRecord::Stale { registration } = record else {
            return true;
        };
        !result
            .archives
            .iter()
            .any(|archive| &archive.registration == registration)
    }));
    Ok(result)
}

/// Map each verified nested checkout to whether the runtime manages it.
pub(super) fn merge_checkout_paths(
    root: &Path,
    storage: &Path,
    destination: &Path,
) -> Result<BTreeMap<PathBuf, bool>, RpcError> {
    let linked = inventory(root)?.linked;
    let records = publication::records(root, storage, &linked)?;
    let mut paths = BTreeMap::new();
    for entry in linked {
        let managed = records.iter().any(|record| {
            matches!(record, WorktreeRecord::Managed { registration } if registration == &entry.registration)
        });
        let LinkedCheckout::Ready { path } = &entry.checkout else {
            if managed {
                return Err(unverifiable());
            }
            continue;
        };
        let path = crate::workspace::native_path(path.clone()).map_err(|_| unverifiable())?;
        if managed && !path.starts_with(root) {
            return Err(unverifiable());
        }
        let Ok(relative) = path.strip_prefix(destination) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            // Inventory excludes the primary but includes the selected linked
            // worktree when it is the destination.
            continue;
        }
        verified_identity(root, &entry)?;
        if paths.insert(relative.to_owned(), managed).is_some() {
            return Err(unverifiable());
        }
    }
    Ok(paths)
}

#[derive(PartialEq, Eq, Serialize)]
enum StaleCheckout {
    Missing,
    Replaced((u64, u64)),
}

/// Verify a missing registration or a change to the exact recorded checkout.
/// Older records lack checkout path provenance and require a missing registration.
fn stale_adoption(root: &Path, layout: &GitLayout, record: &Adoption) -> Option<String> {
    let name = crate::workspace::native_path(record.registration.clone()).ok()?;
    let registrations = layout.common.join("worktrees");
    let parent = real_directory(&registrations).ok()?;
    let admin = registrations.join(name);
    let current = real_directory(&admin).ok()?;
    let observed_checkout = match current {
        Some(identity) if identity == record.identity.registration => {
            Some(stale_checkout(&admin, layout, record)?)
        }
        Some(_) => return None,
        None => None,
    };
    if real_directory(&admin).ok()? != current
        || real_directory(&registrations).ok()? != parent
        || git_layout(root, true).ok()?? != *layout
        || current.is_some() && stale_checkout(&admin, layout, record) != observed_checkout
    {
        return None;
    }
    let value = serde_json::to_vec(&(
        "cate-stale-worktree-adoption-v2",
        record,
        layout.common_identity,
        parent,
        current,
        observed_checkout,
    ))
    .ok()?;
    Some(cate_foundation::sha256_hex(&value))
}

fn stale_checkout(admin: &Path, layout: &GitLayout, record: &Adoption) -> Option<StaleCheckout> {
    let provenance = record.provenance.as_ref()?;
    let path = registered_checkout_path(admin, &layout.common).ok()?;
    let (absolute, observation) = match real_directory(&path).ok()? {
        Some(identity) if identity != record.identity.checkout => {
            (path.canonicalize().ok()?, StaleCheckout::Replaced(identity))
        }
        Some(_) => return None,
        None => (path, StaleCheckout::Missing),
    };
    (checkout_path_hash(&absolute) == provenance.checkout_path_hash).then_some(observation)
}

/// The journal and position of the stale adoption `request` observed, while
/// it is still that one.
fn stale_entry(
    root: &Path,
    storage: &Path,
    request: &ForgetWorktreeRequest,
) -> Result<(JsonStore<Journal>, Journal, usize), RpcError> {
    if !valid_registration(&request.registration) || !valid_observation(&request.observation) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree forget observation",
        ));
    }
    let (store, state) = load(storage)?;
    let index = state
        .adopted
        .iter()
        .position(|entry| entry.registration == request.registration)
        .ok_or_else(|| {
            error(
                RpcErrorCode::Gone,
                "Git worktree adoption record is unavailable",
            )
        })?;
    if publication::registered(storage, &request.registration)?
        || publication::archives(root, storage)?
            .iter()
            .any(|archive| archive.registration == request.registration)
        || git_layout(root, true)
            .ok()
            .flatten()
            .and_then(|layout| stale_adoption(root, &layout, &state.adopted[index]))
            .as_deref()
            != Some(request.observation.as_str())
    {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree adoption changed before it could be forgotten",
        ));
    }
    Ok((store, state, index))
}

/// The retirement of the document record of the stale adoption `request`
/// would forget, published before forgetting so a retry finds the adoption.
/// Panels still bound to that record block forgetting, as they block
/// removing a checkout (legacy instead closed or rebound them).
pub(crate) fn forget_retirement(
    root: &Path,
    storage: &Path,
    request: &ForgetWorktreeRequest,
    document: &cate_model::Document,
) -> Result<Option<PublishedWorktree>, RpcError> {
    let (_, state, index) = stale_entry(root, storage, request)?;
    let Some(provenance) = state.adopted[index].provenance.as_ref() else {
        return Ok(None);
    };
    let id = adoption_id(provenance)?;
    if document
        .panels
        .values()
        .any(|panel| panel.worktree.as_ref() == Some(&id))
    {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree still has bound panels",
        ));
    }
    Ok(document
        .worktrees
        .get(&id)
        .map(|record| PublishedWorktree::retired(id, record.clone())))
}

pub(crate) fn forget(
    root: &Path,
    storage: &Path,
    request: ForgetWorktreeRequest,
) -> Result<(), RpcError> {
    let (mut store, mut state, index) = stale_entry(root, storage, &request)?;
    state.adopted.remove(index);
    store.save(&state).map_err(|_| blocked())
}

/// The document identity of the checkout that Cate created or adopted as
/// `registration`.
pub(crate) fn recorded(
    storage: &Path,
    registration: &FilePath,
) -> Result<Option<cate_model::WorktreeId>, RpcError> {
    if let Some(managed) = publication::recorded(storage, registration)? {
        return Ok(Some(managed));
    }
    let (_, state) = load(storage)?;
    (state.adopted.iter())
        .find(|entry| entry.registration == *registration)
        .and_then(|entry| entry.provenance.as_ref())
        .map(adoption_id)
        .transpose()
}

/// The document identity an adoption's durable generation names.
fn adoption_id(provenance: &AdoptionProvenance) -> Result<cate_model::WorktreeId, RpcError> {
    let generation: String = provenance
        .generation
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    cate_model::WorktreeId::new(format!("adopted-{generation}")).map_err(|_| blocked())
}

fn valid_observation(observation: &str) -> bool {
    observation.len() == 64 && observation.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn checkout_path_hash(path: &Path) -> String {
    cate_foundation::sha256_hex(path.as_os_str().as_encoded_bytes())
}

pub(crate) fn adopt(
    root: &Path,
    storage: &Path,
    request: AdoptWorktreeRequest,
) -> Result<LinkedWorktree, RpcError> {
    if !valid_registration(&request.registration) || !valid_observation(&request.observation) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree adoption observation",
        ));
    }
    if publication::registered(storage, &request.registration)? {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree is managed by Cate",
        ));
    }
    let (mut store, mut state) = load(storage)?;
    let listed = inventory(root)?.linked;
    let registered: BTreeSet<_> = listed
        .iter()
        .map(|linked| linked.registration.clone())
        .collect();
    let linked = listed
        .into_iter()
        .find(|linked| linked.registration == request.registration)
        .ok_or_else(|| {
            error(
                RpcErrorCode::Gone,
                "Git worktree registration is unavailable",
            )
        })?;
    let identity = verified_identity(root, &linked)?;
    let LinkedCheckout::Ready { path: checkout } = &linked.checkout else {
        return Err(unverifiable());
    };
    let path = crate::workspace::native_path(checkout.clone()).map_err(|_| unverifiable())?;
    let current = super::worktree_observation(identity.registration, identity.checkout, &path);
    if current != request.observation || linked.observation.as_deref() != Some(current.as_str()) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree changed before adoption",
        ));
    }
    let checkout_path_hash = checkout_path_hash(&path);
    let mut generation = None;
    if let Some(index) = state
        .adopted
        .iter()
        .position(|entry| entry.registration == request.registration)
    {
        if identity == state.adopted[index].identity {
            return Ok(linked);
        }
        // Git gave the name of a removed checkout to this one. At the same
        // place it goes on under the same record.
        let replaced = state.adopted.remove(index);
        generation = replaced
            .provenance
            .filter(|provenance| provenance.checkout_path_hash == checkout_path_hash)
            .map(|provenance| provenance.generation);
    }
    if state.adopted.len() >= MAX_LINKED_WORKTREES {
        // Checkouts come and go. The records of those that Git no longer knows
        // are cleaned up without their adoption.
        state
            .adopted
            .retain(|entry| registered.contains(&entry.registration));
    }
    let generation = match generation {
        Some(generation) => generation,
        None => {
            let mut generation = [0; 16];
            cate_foundation::fill_random(&mut generation).map_err(|_| blocked())?;
            generation
        }
    };
    state.adopted.push(Adoption {
        registration: request.registration,
        identity,
        provenance: Some(AdoptionProvenance {
            checkout_path_hash,
            generation,
        }),
    });
    state
        .adopted
        .sort_unstable_by(|left, right| left.registration.cmp(&right.registration));
    store.save(&state).map_err(|_| blocked())?;
    Ok(linked)
}

/// The checkouts that are there without a record in `document`: those made
/// outside Cate, as legacy `reconcileWorktrees` finds them.
pub(crate) fn unrecorded(
    root: &Path,
    storage: &Path,
    document: &cate_model::Document,
) -> Result<Vec<AdoptWorktreeRequest>, RpcError> {
    let linked = inventory(root)?.linked;
    if linked.is_empty() {
        return Ok(Vec::new());
    }
    let (_, state) = load(storage)?;
    let mut found = Vec::new();
    for entry in linked {
        let LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = &entry.checkout
        else {
            continue;
        };
        let Some(observation) = entry.observation.clone() else {
            continue;
        };
        let adopted = state
            .adopted
            .iter()
            .find(|record| record.registration == entry.registration)
            .filter(|record| {
                verified_identity(root, &entry).is_ok_and(|identity| identity == record.identity)
            });
        let settled = match adopted {
            Some(record) => record.provenance.is_none() || records(document, path),
            None => publication::registered(storage, &entry.registration)?,
        };
        if !settled {
            found.push(AdoptWorktreeRequest {
                registration: entry.registration,
                observation,
            });
        }
    }
    Ok(found)
}

/// Whether `document` has a record of the checkout at `path`, as Git names it.
/// The record can name the folder through a link.
fn records(document: &cate_model::Document, path: &str) -> bool {
    let mut known = document.worktrees.values().map(|known| &known.path);
    known.clone().any(|known| known == path)
        || known.any(|known| std::fs::canonicalize(known).is_ok_and(|real| real == Path::new(path)))
}

/// The document record an adoption publishes, so the adopted checkout is a
/// Ready worktree like a created one (legacy `reconcileWorktrees` lists every
/// live checkout). None when `document` already records its path or the
/// adoption predates its durable generation, which names the record.
pub(crate) fn adoption_record(
    storage: &Path,
    linked: &LinkedWorktree,
    document: &cate_model::Document,
) -> Result<Option<PublishedWorktree>, RpcError> {
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &linked.checkout
    else {
        return Ok(None);
    };
    if records(document, path) {
        return Ok(None);
    }
    let (_, state) = load(storage)?;
    let Some(provenance) = state
        .adopted
        .iter()
        .find(|entry| entry.registration == linked.registration)
        .and_then(|entry| entry.provenance.as_ref())
    else {
        return Ok(None);
    };
    Ok(Some(PublishedWorktree::adopted(
        adoption_id(provenance)?,
        path.clone(),
    )))
}

fn verified_identity(root: &Path, linked: &LinkedWorktree) -> Result<Identity, RpcError> {
    let expected = match &linked.checkout {
        LinkedCheckout::Ready { path } => path,
        LinkedCheckout::Unverified => return Err(unverifiable()),
        LinkedCheckout::Missing { .. } => {
            return Err(error(
                RpcErrorCode::Gone,
                "Git worktree checkout is unavailable",
            ));
        }
    };
    let common = common_git_dir(root)
        .map_err(|_| unverifiable())?
        .ok_or_else(unverifiable)?;
    let name =
        crate::workspace::native_path(linked.registration.clone()).map_err(|_| unverifiable())?;
    let registrations = common.join("worktrees");
    real_directory(&registrations)
        .map_err(|_| unverifiable())?
        .ok_or_else(unverifiable)?;
    let admin = registrations.join(name);
    let registration = real_directory(&admin)
        .map_err(|_| unverifiable())?
        .ok_or_else(unverifiable)?;
    let RegisteredCheckout::Ready {
        root: path,
        identity,
    } = checkout(&admin, &common).map_err(|_| unverifiable())?
    else {
        return Err(error(
            RpcErrorCode::Gone,
            "Git worktree checkout is unavailable",
        ));
    };
    if path == root
        || native(path.as_os_str()).as_ref() != Some(expected)
        || real_directory(&admin).map_err(|_| unverifiable())? != Some(registration)
    {
        return Err(unverifiable());
    }
    Ok(Identity {
        registration,
        checkout: identity,
    })
}

/// Open the observed live checkout and require the same identity and
/// live generation in the repository owner's durable records.
pub(crate) fn open_terminal_checkout(
    root: &Path,
    storage: &Path,
    path: &Path,
) -> Option<(std::fs::File, String)> {
    let mut linked = inventory(root).ok()?.linked.into_iter().find(|entry| {
        matches!(&entry.checkout, LinkedCheckout::Ready { path: current }
                if native(path.as_os_str()).as_ref() == Some(current))
    })?;
    let (directory, _, _) = open_owned_checkout(root, storage, &linked, path)?;
    publication::refresh_live_observations(storage, std::slice::from_mut(&mut linked)).ok()?;
    Some((directory, linked.observation?))
}

fn open_owned_checkout(
    root: &Path,
    storage: &Path,
    linked: &LinkedWorktree,
    path: &Path,
) -> Option<(File, Identity, CheckoutOwner)> {
    if !path.is_absolute() || path.canonicalize().ok()?.as_path() != path {
        return None;
    }
    let identity = verified_identity(root, linked).ok()?;
    let directory = pin_directory(path, identity.checkout).ok()?;
    let owner = if let Some(token) =
        publication::owned_generation(root, storage, &linked.registration, &identity).ok()?
    {
        CheckoutOwner::Managed(token)
    } else {
        let record = load(storage).ok()?.1.adopted.into_iter().find(|record| {
            record.registration == linked.registration && record.identity == identity
        })?;
        CheckoutOwner::Adopted(record.provenance.map(|provenance| provenance.generation))
    };
    (verified_identity(root, linked).ok()? == identity).then_some((directory, identity, owner))
}

pub(crate) fn read_selected<T>(
    root: &Path,
    storage: &Path,
    selection: &WorktreeRepositorySelection,
    read: impl FnOnce(&mut RepositoryRead<'_>, &ConfinedDirectory) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    validate_selection(selection)?;
    let (directory, identity, path, owner) = selected_checkout(root, storage, selection)?;
    let layout = selected_layout(root, selection, &path, &identity)?;
    let admin = pin_directory(&layout.admin, layout.admin_identity)?;
    let common = pin_directory(&layout.common, layout.common_identity)?;
    // Held, so that their identities are not used again meanwhile. Git and
    // other programs add and remove files in them at any time.
    let _pins = (admin, common);
    let before = directory.metadata().map_err(|_| unverifiable())?;
    let confined = ConfinedDirectory::open(&path).map_err(|_| unverifiable())?;
    if confined.durable_identity().map_err(|_| unverifiable())?.0 != identity.checkout {
        return Err(unverifiable());
    }
    let mut repository = RepositoryRead::open_layout(&path, layout)?;
    let result = read(&mut repository, &confined);
    let (_, current, current_path, current_owner) = selected_checkout(root, storage, selection)?;
    if current != identity
        || current_path != path
        || current_owner != owner
        || directory
            .metadata()
            .map_or(true, |now| moved(&before, &now))
    {
        return Err(unverifiable());
    }
    repository.verify()?;
    result
}

/// Holds an owned linked checkout across preparation and index publication.
/// Index locks and loose objects can change the administration timestamps.
pub(super) struct SelectedIndexCheckout<'a> {
    root: &'a Path,
    storage: &'a Path,
    selection: &'a WorktreeRepositorySelection,
    path: PathBuf,
    identity: Identity,
    layout: GitLayout,
    directory: File,
    checkout_stamp: (i64, i64),
    owner: CheckoutOwner,
    _admin: File,
    _common: File,
}

impl<'a> SelectedIndexCheckout<'a> {
    pub(super) fn open(
        root: &'a Path,
        storage: &'a Path,
        selection: &'a WorktreeRepositorySelection,
    ) -> Result<Self, RpcError> {
        validate_selection(selection)?;
        let (directory, identity, path, owner) = selected_checkout(root, storage, selection)?;
        let checkout_stamp = directory_change(&directory).ok_or_else(unverifiable)?;
        let layout = selected_layout(root, selection, &path, &identity)?;
        let admin = pin_directory(&layout.admin, layout.admin_identity)?;
        let common = pin_directory(&layout.common, layout.common_identity)?;
        Ok(Self {
            root,
            storage,
            selection,
            path,
            identity,
            layout,
            directory,
            checkout_stamp,
            owner,
            _admin: admin,
            _common: common,
        })
    }

    pub(super) fn repository(&self) -> Result<RepositoryRead<'_>, RpcError> {
        RepositoryRead::open_layout(&self.path, self.verified_layout()?)
    }

    pub(super) fn verify(&self) -> Result<(), RpcError> {
        self.verified_layout().map(drop)
    }

    fn workspace_prefix(&self) -> Result<&Path, RpcError> {
        self.path
            .strip_prefix(self.root)
            .ok()
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| {
                error(
                    RpcErrorCode::Unauthorized,
                    "Git worktree needs its own workspace connection",
                )
            })
    }

    pub(super) fn fingerprint(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"cate-linked-index-owner-v1\0");
        hash.update(self.selection.observation.as_bytes());
        match &self.owner {
            CheckoutOwner::Managed(token) => {
                hash.update([1]);
                hash.update(token.as_bytes());
            }
            CheckoutOwner::Adopted(Some(generation)) => {
                hash.update([2]);
                hash.update(generation);
            }
            CheckoutOwner::Adopted(None) => hash.update([3]),
        }
        hash.finalize().into()
    }

    fn verified_layout(&self) -> Result<GitLayout, RpcError> {
        let (_, identity, path, owner) =
            selected_checkout(self.root, self.storage, self.selection)?;
        if identity != self.identity || path != self.path || owner != self.owner {
            return Err(unverifiable());
        }
        let layout = selected_layout(self.root, self.selection, &path, &identity)?;
        if layout != self.layout || directory_change(&self.directory) != Some(self.checkout_stamp) {
            return Err(unverifiable());
        }
        Ok(layout)
    }
}

pub(crate) fn verify_workspace_checkout(
    root: &Path,
    storage: &Path,
    selection: &WorktreeRepositorySelection,
) -> Result<(), RpcError> {
    let selected = SelectedIndexCheckout::open(root, storage, selection)?;
    selected.workspace_prefix()?;
    selected.verify()
}

/// The managed or adopted linked checkout holding the canonical `file`, with
/// the file's path inside it (a terminal link into a worktree).
pub(crate) fn linked_checkout_file(
    root: &Path,
    storage: &Path,
    file: &Path,
) -> Option<(WorktreeRepositorySelection, FilePath)> {
    let mut linked = inventory(root).ok()?.linked;
    publication::refresh_live_observations(storage, &mut linked).ok()?;
    linked.into_iter().find_map(|entry| {
        let LinkedCheckout::Ready { path } = &entry.checkout else {
            return None;
        };
        let observation = entry.observation.clone()?;
        let checkout = crate::workspace::native_path(path.clone()).ok()?;
        let relative = file.strip_prefix(&checkout).ok()?.to_str()?;
        if relative.is_empty() || relative.contains(['\\', ':']) {
            return None;
        }
        open_owned_checkout(root, storage, &entry, &checkout)?;
        let relative = FilePath::Utf8(relative.to_owned());
        (relative.within_limit() && relative.is_relative_file()).then_some((
            WorktreeRepositorySelection {
                registration: entry.registration,
                observation,
            },
            relative,
        ))
    })
}

pub(super) fn resolve_external_file(
    root: &Path,
    storage: &Path,
    request: ExternalFileRequest,
) -> Result<Option<ExternalFileTarget>, RpcError> {
    let invalid = || error(RpcErrorCode::InvalidRequest, "invalid Git working path");
    if !request.path.is_relative_file() {
        return Err(invalid());
    }
    let path = crate::workspace::native_path(request.path.clone()).map_err(|_| invalid())?;
    if !super::valid_repository_path(path.as_os_str().as_bytes()) {
        return Err(invalid());
    }
    let selected = SelectedIndexCheckout::open(root, storage, &request.checkout)?;
    if selected.path.as_path() != root && selected.path.starts_with(root) {
        selected.verify()?;
        return Ok(None);
    }
    if root.starts_with(&selected.path) || !matches!(selected.owner, CheckoutOwner::Adopted(_)) {
        return Err(unverifiable());
    }
    let directory = ConfinedDirectory::open(&selected.path).map_err(|_| unverifiable())?;
    let identity = directory
        .unaliased_directory_identity(Path::new("."))
        .map_err(|_| unverifiable())?;
    if identity != selected.identity.checkout {
        return Err(unverifiable());
    }
    let file = directory
        .unaliased_single_file_identity(&path)
        .map_err(|failure| {
            if failure.kind() == io::ErrorKind::NotFound {
                error(RpcErrorCode::Gone, "working file unavailable")
            } else {
                unverifiable()
            }
        })?;
    selected.verify()?;
    Ok(Some(ExternalFileTarget {
        workspace: native(selected.path.as_os_str()).ok_or_else(unverifiable)?,
        proof: FileHandoff {
            path: request.path,
            directory: [identity.0, identity.1],
            file: [file.0, file.1],
        },
    }))
}

pub(crate) fn capture_workspace_file(
    root: &Path,
    storage: &Path,
    workspace: &ConfinedDirectory,
    selection: &WorktreeRepositorySelection,
    file: &FilePath,
    max_bytes: usize,
) -> Result<(FilePath, cate_foundation::ConfinedFile), RpcError> {
    let invalid = || error(RpcErrorCode::InvalidRequest, "invalid Git working path");
    if !file.within_limit() {
        return Err(invalid());
    }
    let file = crate::workspace::native_path(file.clone()).map_err(|_| invalid())?;
    if !super::valid_repository_path(file.as_os_str().as_bytes()) {
        return Err(invalid());
    }
    let selected = SelectedIndexCheckout::open(root, storage, selection)?;
    let path = selected.workspace_prefix()?.join(&file);
    if !super::valid_repository_path(path.as_os_str().as_bytes()) {
        return Err(invalid());
    }
    let wire_path = native(path.as_os_str()).ok_or_else(invalid)?;
    let checkout = ConfinedDirectory::open(&selected.path).map_err(|_| unverifiable())?;
    if checkout.durable_identity().map_err(|_| unverifiable())?.0 != selected.identity.checkout {
        return Err(unverifiable());
    }
    let observe = |directory: &ConfinedDirectory, name: &Path| {
        directory
            .read_unaliased_with_metadata(name, max_bytes)
            .map_err(|failure| match failure.kind() {
                io::ErrorKind::NotFound => error(RpcErrorCode::Gone, "working file unavailable"),
                io::ErrorKind::InvalidData => error(
                    RpcErrorCode::ResourceExhausted,
                    "working file exceeds capture bound",
                ),
                _ => unverifiable(),
            })
    };
    let (checkout_bytes, checkout_metadata) = observe(&checkout, &file)?;
    let (bytes, metadata) = observe(workspace, &path)?;
    let identity = (metadata.dev(), metadata.ino());
    if checkout_metadata.nlink() != 1
        || metadata.nlink() != 1
        || (checkout_metadata.dev(), checkout_metadata.ino()) != identity
        || (checkout_metadata.ctime(), checkout_metadata.ctime_nsec())
            != (metadata.ctime(), metadata.ctime_nsec())
        || checkout_bytes != bytes
    {
        return Err(unverifiable());
    }
    selected.verify()?;
    Ok((
        wire_path,
        cate_foundation::ConfinedFile {
            path,
            identity,
            bytes,
        },
    ))
}

fn selected_layout(
    root: &Path,
    selection: &WorktreeRepositorySelection,
    path: &Path,
    identity: &Identity,
) -> Result<GitLayout, RpcError> {
    let layout = git_layout(path, true)
        .map_err(|_| unverifiable())?
        .ok_or_else(unverifiable)?;
    let workspace = git_layout(root, true)
        .map_err(|_| unverifiable())?
        .ok_or_else(unverifiable)?;
    let registration = crate::workspace::native_path(selection.registration.clone())
        .map_err(|_| unverifiable())?;
    if layout.admin != workspace.common.join("worktrees").join(registration)
        || layout.admin_identity != identity.registration
        || layout.common != workspace.common
        || layout.common_identity != workspace.common_identity
    {
        return Err(unverifiable());
    }
    Ok(layout)
}

pub(super) fn validate_selection(selection: &WorktreeRepositorySelection) -> Result<(), RpcError> {
    if !valid_registration(&selection.registration) || !valid_observation(&selection.observation) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree selection",
        ));
    }
    Ok(())
}

fn pin_directory(path: &Path, expected: (u64, u64)) -> Result<File, RpcError> {
    use rustix::fs::{Mode, OFlags, open};
    let file = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| unverifiable())?,
    );
    let metadata = file.metadata().map_err(|_| unverifiable())?;
    ((metadata.dev(), metadata.ino()) == expected)
        .then_some(file)
        .ok_or_else(unverifiable)
}

/// Whether the folder itself was renamed or changed its rights in between. A
/// new or removed entry sets both times.
fn moved(before: &std::fs::Metadata, now: &std::fs::Metadata) -> bool {
    let changed = |of: &std::fs::Metadata| (of.ctime(), of.ctime_nsec());
    let entries = |of: &std::fs::Metadata| (of.mtime(), of.mtime_nsec());
    changed(before) != changed(now) && entries(before) == entries(now)
}

fn directory_change(file: &File) -> Option<(i64, i64)> {
    let metadata = file.metadata().ok()?;
    Some((metadata.ctime(), metadata.ctime_nsec()))
}

fn selected_checkout(
    root: &Path,
    storage: &Path,
    selection: &WorktreeRepositorySelection,
) -> Result<(File, Identity, PathBuf, CheckoutOwner), RpcError> {
    let mut linked = inventory(root)?
        .linked
        .into_iter()
        .find(|entry| entry.registration == selection.registration)
        .ok_or_else(|| {
            error(
                RpcErrorCode::Gone,
                "Git worktree registration is unavailable",
            )
        })?;
    publication::refresh_live_observations(storage, std::slice::from_mut(&mut linked))?;
    let LinkedCheckout::Ready { path } = &linked.checkout else {
        return Err(unverifiable());
    };
    if linked.observation.as_deref() != Some(selection.observation.as_str()) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git worktree selection is stale",
        ));
    }
    let path = crate::workspace::native_path(path.clone()).map_err(|_| unverifiable())?;
    let (directory, identity, owner) = open_owned_checkout(root, storage, &linked, &path)
        .ok_or_else(|| {
            error(
                RpcErrorCode::Unauthorized,
                "Git worktree is not managed or adopted",
            )
        })?;
    Ok((directory, identity, path, owner))
}

pub(crate) mod discard;
pub(crate) mod editor;
pub(crate) mod overview;
mod publication;
mod stage;
pub(crate) mod start;
pub(crate) use publication::{
    PublishedWorktree, create_pull_request_with_credential, create_with_document_record, recover,
    recover_document_publications, remove, restore, verify_archive,
};
#[cfg(test)]
mod tests;
