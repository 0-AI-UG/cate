use super::{
    MAX_SKILL_RECORD_BYTES, SKILL_RECORD, SKILL_RECORD_FORMAT, SkillManifest, installation_error,
    installed_ownership, load_ownership, matching_skill_name, read_ownership, seed::was_removed,
};
use cate_foundation::{ConfinedFileWriter, sha256_hex};
use cate_model::AgentProvider;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{LinkedCheckout, WorktreeRecord},
    skill_rpc::{
        BundledSkillTarget, InstalledCatalogSkill, WorktreeSkillRequest, WorktreeSkillSync,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(super) mod catalog;
mod legacy;
mod observe;

pub(super) const MIRROR_RECORD: &str = ".cate-skill-mirror.json";
const MAX_MIRROR_FILES: usize = 1023;
const MAX_MIRROR_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_MIRROR_TOTAL_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MirrorRecord {
    source: String,
    skill: SkillManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_hash: Option<String>,
}

impl MirrorRecord {
    fn new(owner: &str, target: &BundledSkillTarget, files: &BTreeMap<String, Vec<u8>>) -> Self {
        Self {
            source: owner.to_owned(),
            skill: SkillManifest {
                catalog: None,
                format: SKILL_RECORD_FORMAT,
                id: target.id.clone(),
                provider: target.provider,
                files: files
                    .iter()
                    .map(|(name, bytes)| (name.clone(), sha256_hex(bytes)))
                    .collect(),
            },
            legacy_hash: None,
        }
    }

    fn encode(&self) -> Result<Vec<u8>, RpcError> {
        let bytes = serde_json::to_vec(self)
            .map_err(io::Error::other)
            .map_err(installation_error)?;
        if bytes.len() > MAX_SKILL_RECORD_BYTES {
            return Err(resource_limit());
        }
        Ok(bytes)
    }

    fn into_previous(mut self, bytes: &[u8]) -> Previous {
        self.skill
            .files
            .insert(MIRROR_RECORD.into(), sha256_hex(bytes));
        Previous {
            hashes: self.skill.files,
            legacy_hash: self.legacy_hash,
        }
    }
}

struct Previous {
    hashes: BTreeMap<String, String>,
    legacy_hash: Option<String>,
}

struct Desired {
    files: BTreeMap<String, Vec<u8>>,
    record: MirrorRecord,
}

pub(super) fn sync(
    workspace: &Path,
    source: &ConfinedFileWriter,
    request: &WorktreeSkillRequest,
) -> Result<WorktreeSkillSync, RpcError> {
    // Like legacy, a source without ownership or the source checkout itself
    // has nothing to mirror: a quiet no-op, not an error.
    let prepared = match Prepared::read(workspace, source, &request.target) {
        Err(error) if error.code == RpcErrorCode::Gone => return Ok(WorktreeSkillSync::Unchanged),
        prepared => prepared?,
    };
    let Some(worktree) =
        crate::repository::open_linked_worktree(workspace, request.registration.clone())?
    else {
        return Ok(WorktreeSkillSync::Unchanged);
    };
    prepared.apply(source, &worktree)
}

pub(super) fn reconcile(
    workspace: &Path,
    source: &ConfinedFileWriter,
    targets: impl IntoIterator<Item = BundledSkillTarget>,
) {
    let targets: Vec<_> = targets.into_iter().collect();
    reconcile_ready(
        workspace,
        source,
        targets
            .iter()
            .filter_map(|target| Prepared::read(workspace, source, target).ok()),
    );
}

pub(super) fn reconcile_catalog(
    workspace: &Path,
    source: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
) {
    reconcile_ready(
        workspace,
        source,
        std::iter::once_with(|| {
            Prepared::read_catalog(workspace, source, Target::Catalog(target)).ok()
        })
        .flatten(),
    );
}

pub(super) fn reconcile_catalogs(
    workspace: &Path,
    storage: &Path,
    source: &ConfinedFileWriter,
    registration: Option<&FilePath>,
) {
    reconcile_catalog_removals(
        workspace,
        storage,
        source,
        &catalog::pending_removals(source),
    );
    let registrations =
        registration.map_or_else(|| ready_registrations(workspace), |name| vec![name.clone()]);
    if registrations.is_empty() {
        return;
    }
    let installed = catalog::installed(source);
    let prepared = installed.iter().filter_map(|target| {
        Prepared::read_catalog(workspace, source, Target::Catalog(target)).ok()
    });
    reconcile_registrations(workspace, source, prepared, &registrations);
}

pub(super) fn reconcile_catalog_removals(
    workspace: &Path,
    storage: &Path,
    source: &ConfinedFileWriter,
    targets: &[InstalledCatalogSkill],
) {
    if targets.is_empty() {
        return;
    }
    let complete = crate::repository::worktrees::list(workspace, storage).ok();
    let partial;
    let inventory = if let Some(inventory) = &complete {
        inventory
    } else {
        let Ok(inventory) = crate::repository::inventory(workspace) else {
            return;
        };
        partial = inventory;
        &partial
    };
    let can_compact = complete.is_some()
        && inventory.archives.is_empty()
        && inventory
            .linked
            .iter()
            .all(|row| matches!(row.checkout, LinkedCheckout::Ready { .. }))
        && inventory.records.iter().all(|row| {
            matches!(
                row,
                WorktreeRecord::Managed { .. } | WorktreeRecord::Adopted { .. }
            )
        });
    let mut settled = Vec::new();
    for target in targets {
        let Ok(Some(version)) = catalog::pending_removal_version(source, target) else {
            continue;
        };
        let prepared = Prepared::removed(workspace, Target::Catalog(target));
        let mut acknowledged = can_compact;
        for row in &inventory.linked {
            if matches!(row.checkout, LinkedCheckout::Ready { .. }) {
                let result = crate::repository::open_worktree(workspace, row.registration.clone())
                    .and_then(|worktree| prepared.apply(source, &worktree));
                acknowledged &= result.is_ok();
            }
        }
        if acknowledged {
            settled.push((target, version));
        }
    }
    // Archived, stale, and offline registrations can still have an original
    // mirror. Compact only after every current, verified checkout acknowledged
    // the removal and the complete set of known registrations was reobserved.
    if !settled.is_empty()
        && crate::repository::worktrees::list(workspace, storage)
            .ok()
            .as_ref()
            == complete.as_ref()
    {
        for (target, version) in settled {
            if catalog::pending_removal_version(source, target)
                .ok()
                .flatten()
                == Some(version)
            {
                let _ = catalog::clear_removal(source, target, version);
            }
        }
    }
}

fn ready_registrations(workspace: &Path) -> Vec<FilePath> {
    let Ok(inventory) = crate::repository::inventory(workspace) else {
        return Vec::new();
    };
    inventory
        .linked
        .into_iter()
        .filter(|row| matches!(row.checkout, LinkedCheckout::Ready { .. }))
        .map(|row| row.registration)
        .collect()
}

fn reconcile_ready<'a>(
    workspace: &Path,
    source: &ConfinedFileWriter,
    prepared: impl IntoIterator<Item = Prepared<'a>>,
) {
    let registrations = ready_registrations(workspace);
    if registrations.is_empty() {
        return;
    }
    reconcile_registrations(workspace, source, prepared, &registrations);
}

fn reconcile_registrations<'a>(
    workspace: &Path,
    source: &ConfinedFileWriter,
    prepared: impl IntoIterator<Item = Prepared<'a>>,
    registrations: &[FilePath],
) {
    for prepared in prepared {
        for registration in registrations {
            if let Ok(worktree) = crate::repository::open_worktree(workspace, registration.clone())
            {
                let _ = prepared.apply(source, &worktree);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Bundled(&'a BundledSkillTarget),
    Catalog(&'a InstalledCatalogSkill),
}

impl<'a> Target<'a> {
    fn identity(self) -> (&'a str, AgentProvider, Option<&'a str>) {
        match self {
            Self::Bundled(target) => (&target.id, target.provider, None),
            Self::Catalog(target) => (&target.id, target.provider, Some(&target.directory)),
        }
    }

    fn location(self) -> PathBuf {
        let (id, provider, directory) = self.identity();
        let directory = directory.unwrap_or_else(|| {
            id.strip_prefix(cate_protocol::skill_rpc::BUNDLED_SKILL_ID_PREFIX)
                .expect("validated bundled skill ID")
        });
        Path::new(provider.definition().project_skills).join(directory)
    }
}

struct Prepared<'a> {
    target: Target<'a>,
    location: PathBuf,
    owner: String,
    desired: Option<Desired>,
}

impl<'a> Prepared<'a> {
    fn read(
        workspace: &Path,
        source: &ConfinedFileWriter,
        target: &'a BundledSkillTarget,
    ) -> Result<Self, RpcError> {
        let name = target
            .id
            .strip_prefix(cate_protocol::skill_rpc::BUNDLED_SKILL_ID_PREFIX)
            .expect("validated skill ID");
        let definition = target.provider.definition();
        let location = Path::new(definition.project_skills).join(name);
        let owner = sha256_hex(workspace.as_os_str().as_bytes());
        let source_ownership = installed_ownership(source, &location, target)?;
        let files = match &source_ownership {
            Some(ownership) => Some(read_source(source, &location, ownership)?),
            None if was_removed(source, target)? => None,
            None => {
                return Err(RpcError {
                    code: RpcErrorCode::Gone,
                    message: "source skill has no available ownership record".into(),
                });
            }
        };
        if let Some(files) = &files
            && definition.skill_name_matches_directory
            && !files
                .get("SKILL.md")
                .is_some_and(|entry| matching_skill_name(entry, name))
        {
            return Err(conflict(
                "source skill name does not match its provider directory",
            ));
        }
        if installed_ownership(source, &location, target)? != source_ownership {
            return Err(conflict("source ownership changed during synchronization"));
        }
        let desired = files.map(|files| Desired {
            record: MirrorRecord::new(&owner, target, &files),
            files,
        });
        Ok(Self {
            target: Target::Bundled(target),
            location,
            owner,
            desired,
        })
    }

    fn read_catalog(
        workspace: &Path,
        source: &ConfinedFileWriter,
        target: Target<'a>,
    ) -> Result<Self, RpcError> {
        let Target::Catalog(catalog_target) = target else {
            return Err(conflict("invalid catalog mirror target"));
        };
        let mut prepared = Self::removed(workspace, target);
        let (id, provider, directory) = target.identity();
        let Some((skill, hash)) = load_ownership(source, &prepared.location)? else {
            return Err(conflict("source catalog skill ownership is unavailable"));
        };
        if !skill.matches(id, provider, directory) {
            return Err(conflict(
                "source catalog skill ownership could not be verified",
            ));
        }
        let files = read_source(source, &prepared.location, &skill.files)?;
        if files
            .iter()
            .any(|(name, bytes)| sha256_hex(bytes) != skill.files[name])
            || !load_ownership(source, &prepared.location)?
                .is_some_and(|(_, current)| current == hash)
        {
            return Err(conflict(
                "source catalog skill changed during synchronization",
            ));
        }
        catalog::settle_reinstall(source, catalog_target, &skill)?;
        prepared.desired = Some(Desired {
            record: MirrorRecord {
                source: prepared.owner.clone(),
                skill,
                legacy_hash: None,
            },
            files,
        });
        Ok(prepared)
    }

    fn removed(workspace: &Path, target: Target<'a>) -> Self {
        Self {
            target,
            location: target.location(),
            owner: sha256_hex(workspace.as_os_str().as_bytes()),
            desired: None,
        }
    }

    fn apply(
        &self,
        source: &ConfinedFileWriter,
        worktree: &ConfinedFileWriter,
    ) -> Result<WorktreeSkillSync, RpcError> {
        let Self {
            target, location, ..
        } = self;
        let (id, provider, directory) = target.identity();
        let previous = if directory.is_some() && self.desired.is_none() {
            let Some(previous) = self.previous(worktree)? else {
                return Ok(WorktreeSkillSync::Unchanged);
            };
            Some(previous)
        } else {
            None
        };
        if read_ownership(worktree, location, id, provider, directory)?.is_some() {
            return Err(conflict("worktree skill is owned by this checkout"));
        }
        let previous = match previous {
            Some(previous) => Some(previous),
            None => self.previous(worktree)?,
        };
        let legacy_hash = previous
            .as_ref()
            .and_then(|record| record.legacy_hash.as_deref());
        if let (Target::Bundled(target), Some(hash)) = (target, legacy_hash) {
            legacy::consume(worktree, target, hash)?;
        }
        let Some(desired) = &self.desired else {
            return match previous {
                Some(previous) => {
                    if let Target::Catalog(target) = target
                        && !catalog::removal_pending(source, target)?
                    {
                        return Err(conflict(
                            "source catalog removal changed during reconciliation",
                        ));
                    }
                    let retained = worktree
                        .remove_managed_directory(location, &previous.hashes, MIRROR_RECORD)
                        .map_err(installation_error)?;
                    Ok(if retained {
                        WorktreeSkillSync::RemovedKeepingLocalEntries
                    } else {
                        WorktreeSkillSync::Removed
                    })
                }
                None => Ok(WorktreeSkillSync::Unchanged),
            };
        };
        let record = if let Some(hash) = legacy_hash {
            let mut record = desired.record.clone();
            record.legacy_hash = Some(hash.into());
            record.encode()?
        } else {
            desired.record.encode()?
        };
        let mut bundle: BTreeMap<_, _> = desired
            .files
            .iter()
            .map(|(name, bytes)| (name.clone(), bytes.as_slice()))
            .collect();
        bundle.insert(MIRROR_RECORD.into(), &record);
        let (changed, changed_result) = if let Some(previous) = previous {
            (
                worktree.update_directory(location, &previous.hashes, &bundle),
                WorktreeSkillSync::Updated,
            )
        } else {
            match worktree.publish_new_directory(location, &bundle) {
                // An unowned copy already there is kept as it is, as in legacy.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Ok(WorktreeSkillSync::Unchanged);
                }
                published => (published, WorktreeSkillSync::Copied),
            }
        };
        if changed.map_err(installation_error)? {
            Ok(changed_result)
        } else {
            Ok(WorktreeSkillSync::Unchanged)
        }
    }
    fn previous(&self, worktree: &ConfinedFileWriter) -> Result<Option<Previous>, RpcError> {
        let Self {
            target,
            location,
            owner,
            ..
        } = self;
        let marker = location.join(MIRROR_RECORD);
        let bytes = match target {
            Target::Bundled(_) => worktree.read_unaliased(&marker, MAX_SKILL_RECORD_BYTES),
            Target::Catalog(_) => {
                worktree.read_unaliased_components(&marker, MAX_SKILL_RECORD_BYTES)
            }
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
                return match target {
                    Target::Bundled(target) => legacy::adopt(worktree, target, location, owner),
                    Target::Catalog(_) => Ok(None),
                };
            }
            Err(_) => return Err(conflict("worktree mirror ownership could not be read")),
        };
        let record: MirrorRecord = serde_json::from_slice(&bytes)
            .map_err(|_| conflict("worktree mirror ownership is invalid"))?;
        let (id, provider, directory) = target.identity();
        if &record.source != owner
            || !record.skill.matches(id, provider, directory)
            || (directory.is_some() && record.legacy_hash.is_some())
        {
            return Err(conflict(
                "worktree mirror belongs to another source or skill",
            ));
        }
        Ok(Some(record.into_previous(&bytes)))
    }
}

fn read_source(
    writer: &ConfinedFileWriter,
    location: &Path,
    ownership: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, Vec<u8>>, RpcError> {
    let mut total = 0;
    let mut files = BTreeMap::new();
    for name in ownership.keys().filter(|name| *name != SKILL_RECORD) {
        if files.len() == MAX_MIRROR_FILES {
            return Err(resource_limit());
        }
        let bytes = writer
            .read_unaliased(&location.join(name), MAX_MIRROR_FILE_BYTES)
            .map_err(|_| conflict("source skill member could not be read"))?;
        total += bytes.len();
        if total > MAX_MIRROR_TOTAL_BYTES {
            return Err(resource_limit());
        }
        files.insert(name.clone(), bytes);
    }
    Ok(files)
}

fn conflict(message: &str) -> RpcError {
    RpcError {
        code: RpcErrorCode::Conflict,
        message: message.into(),
    }
}

fn resource_limit() -> RpcError {
    RpcError {
        code: RpcErrorCode::ResourceExhausted,
        message: "mirrored skill exceeds its size limit".into(),
    }
}
