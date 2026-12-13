use super::{
    MAX_SKILL_RECORD_BYTES, SKILL_RECORD, SkillManifest, Target, conflict, load_ownership,
};
use cate_foundation::{
    ConfinedFileWriter, DirectoryEntry, DirectoryEntryKind, FileContentVersion, sha256_hex,
};
use cate_model::AgentProvider;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::{MAX_DIRECTORY_ENTRIES, MAX_DIRECTORY_NAME_UNITS},
    skill_rpc::{
        BUNDLED_SKILL_ID_PREFIX, BundledSkillTarget, CatalogInstallationTarget,
        InstalledCatalogSkill, valid_catalog_id, valid_catalog_skill_directory,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 512;
const MAX_REMOVAL_BYTES: usize = 2048;
const REMOVAL_FORMAT: u32 = 1;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    format: u32,
    target: InstalledCatalogSkill,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reinstall: Option<String>,
}

impl Removal {
    fn read(writer: &ConfinedFileWriter, path: &Path) -> Result<Option<(Self, Vec<u8>)>, RpcError> {
        let bytes = match writer.read_unaliased_components(path, MAX_REMOVAL_BYTES) {
            Ok(bytes) => bytes,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(unverified()),
        };
        let removal: Self = serde_json::from_slice(&bytes).map_err(|_| unverified())?;
        if removal.format != REMOVAL_FORMAT
            || !removal.target.valid()
            || path != removal_path(&removal.target)
            || removal.reinstall.as_ref().is_some_and(|digest| {
                digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        {
            return Err(unverified());
        }
        Ok(Some((removal, bytes)))
    }
}

pub(in crate::skill_catalog) fn record_removal(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
) -> Result<(), RpcError> {
    let path = removal_path(target);
    let previous = Removal::read(writer, &path)?;
    if let Some((removal, _)) = &previous {
        verify_target(&removal.target, target)?;
        if removal.reinstall.is_none() {
            return Ok(());
        }
    } else if entries(writer, &removal_directory(target.provider))?.len() >= MAX_ENTRIES {
        return Err(limit());
    }
    let removal = Removal {
        format: REMOVAL_FORMAT,
        target: target.clone(),
        reinstall: None,
    };
    write_removal(
        writer,
        &path,
        previous.as_ref().map(|(_, bytes)| bytes.as_slice()),
        &removal,
    )
    .map(|_| ())
}

pub(in crate::skill_catalog) fn prepare_reinstall(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
    commit: &str,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<Option<FileContentVersion>, RpcError> {
    let path = removal_path(target);
    let Some((mut removal, bytes)) = Removal::read(writer, &path)? else {
        return Ok(None);
    };
    verify_target(&removal.target, target)?;
    let hashes = files
        .iter()
        .map(|(name, bytes)| (name.clone(), sha256_hex(bytes)))
        .collect();
    let expected = fingerprint(commit, &hashes)?;
    let version = if removal.reinstall.as_ref() == Some(&expected) {
        FileContentVersion::of(&bytes)
    } else {
        removal.reinstall = Some(expected);
        write_removal(writer, &path, Some(&bytes), &removal)?
    };
    Ok(Some(version))
}

fn write_removal(
    writer: &ConfinedFileWriter,
    path: &Path,
    previous: Option<&[u8]>,
    removal: &Removal,
) -> Result<FileContentVersion, RpcError> {
    let bytes = serde_json::to_vec(removal).map_err(|_| unverified())?;
    if bytes.len() > MAX_REMOVAL_BYTES {
        return Err(limit());
    }
    writer
        .replace_if_matches(path, previous, &bytes)
        .map(|_| FileContentVersion::of(&bytes))
        .map_err(|_| unverified())
}

pub(in crate::skill_catalog) fn clear_removal(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
    version: FileContentVersion,
) -> Result<(), RpcError> {
    writer
        .remove_matching(&removal_path(target), version)
        .map_err(|_| unverified())
}

pub(super) fn settle_reinstall(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
    record: &SkillManifest,
) -> Result<(), RpcError> {
    let path = removal_path(target);
    let Some((removal, bytes)) = Removal::read(writer, &path)? else {
        return Ok(());
    };
    verify_target(&removal.target, target)?;
    let expected = removal.reinstall.ok_or_else(unverified)?;
    let catalog = record.catalog.as_ref().ok_or_else(unverified)?;
    if expected != fingerprint(&catalog.commit, &record.files)? {
        return Err(unverified());
    }
    clear_removal(writer, target, FileContentVersion::of(&bytes))
}

fn fingerprint(commit: &str, hashes: &BTreeMap<String, String>) -> Result<String, RpcError> {
    let encoded = serde_json::to_vec(&(commit, hashes)).map_err(|_| unverified())?;
    Ok(sha256_hex(&encoded))
}

fn verify_target(
    actual: &InstalledCatalogSkill,
    expected: &InstalledCatalogSkill,
) -> Result<(), RpcError> {
    if actual == expected {
        Ok(())
    } else {
        Err(unverified())
    }
}

pub(super) fn pending_removals(writer: &ConfinedFileWriter) -> Vec<InstalledCatalogSkill> {
    AgentProvider::ALL
        .into_iter()
        .flat_map(|provider| {
            let directory = removal_directory(provider);
            entries(writer, &directory)
                .unwrap_or_default()
                .into_iter()
                .filter_map(move |entry| {
                    if entry.kind != DirectoryEntryKind::File {
                        return None;
                    }
                    let (removal, _) =
                        Removal::read(writer, &directory.join(entry.name)).ok()??;
                    Some(removal.target)
                })
        })
        .collect()
}

pub(super) fn removal_pending(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
) -> Result<bool, RpcError> {
    Ok(pending_removal_version(writer, target)?.is_some())
}

pub(super) fn pending_removal_version(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
) -> Result<Option<FileContentVersion>, RpcError> {
    let Some((removal, bytes)) = Removal::read(writer, &removal_path(target))? else {
        return Ok(None);
    };
    verify_target(&removal.target, target)?;
    Ok(source_is_retired(writer, target)?.then(|| FileContentVersion::of(&bytes)))
}

fn source_is_retired(
    writer: &ConfinedFileWriter,
    target: &InstalledCatalogSkill,
) -> Result<bool, RpcError> {
    let location = Target::Catalog(target).location();
    let bytes = match writer
        .read_unaliased_components(&location.join(SKILL_RECORD), MAX_SKILL_RECORD_BYTES)
    {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(_) => return Err(unverified()),
    };
    let record: SkillManifest = serde_json::from_slice(&bytes).map_err(|_| unverified())?;
    // A tracked removal does not finish an interrupted uninstall while the
    // original source still owns its directory. Unverified owners also stop it.
    if record.catalog.is_some() {
        if !valid_catalog_id(&record.id)
            || !record.matches(&record.id, target.provider, Some(&target.directory))
        {
            return Err(unverified());
        }
        Ok(record.id != target.id)
    } else if record.id.strip_prefix(BUNDLED_SKILL_ID_PREFIX) == Some(target.directory.as_str())
        && record.matches(&record.id, target.provider, None)
    {
        Ok(true)
    } else {
        Err(unverified())
    }
}

pub(super) fn installed(writer: &ConfinedFileWriter) -> Vec<InstalledCatalogSkill> {
    AgentProvider::ALL
        .into_iter()
        .flat_map(|provider| {
            let parent = Path::new(provider.definition().project_skills);
            entries(writer, parent)
                .unwrap_or_default()
                .into_iter()
                .filter_map(move |entry| {
                    if entry.kind != DirectoryEntryKind::Directory {
                        return None;
                    }
                    let directory = entry.name.into_string().ok()?;
                    if !valid_catalog_skill_directory(&directory) {
                        return None;
                    }
                    let (record, _) = load_ownership(writer, &parent.join(&directory)).ok()??;
                    let target = InstalledCatalogSkill {
                        id: record.id.clone(),
                        provider,
                        directory,
                    };
                    (target.valid()
                        && record.matches(&target.id, provider, Some(&target.directory)))
                    .then_some(target)
                })
        })
        .collect()
}

pub(in crate::skill_catalog) fn inventory(
    writer: &ConfinedFileWriter,
    id: &str,
) -> Result<Vec<CatalogInstallationTarget>, RpcError> {
    let mut targets = Vec::new();
    for provider in AgentProvider::ALL {
        let mut managed = managed(writer, id, provider)?;
        if managed.len() > 1 {
            return Err(conflict(
                "multiple managed installations match this skill and provider",
            ));
        }
        targets.append(&mut managed);
    }
    Ok(targets)
}

/// Every copy of the skill Cate manages for `provider`, whatever its
/// directory is named.
pub(in crate::skill_catalog) fn managed(
    writer: &ConfinedFileWriter,
    id: &str,
    provider: AgentProvider,
) -> Result<Vec<CatalogInstallationTarget>, RpcError> {
    let mut targets = Vec::new();
    let parent = Path::new(provider.definition().project_skills);
    let directories = entries(writer, parent).map_err(|cause| RpcError {
        code: cause.code,
        message: if cause.code == RpcErrorCode::ResourceExhausted {
            "skill installation inventory exceeds its directory entry limit"
        } else {
            "provider skill directory could not be verified"
        }
        .into(),
    })?;
    for entry in directories {
        if entry.kind != DirectoryEntryKind::Directory {
            continue;
        }
        let Ok(directory) = entry.name.into_string() else {
            continue;
        };
        let Ok(Some((record, _))) = load_ownership(writer, &parent.join(&directory)) else {
            continue;
        };
        if record.id != id {
            continue;
        }
        targets.push(if record.catalog.is_some() {
            let target = InstalledCatalogSkill {
                id: id.to_owned(),
                provider,
                directory,
            };
            if !target.valid() || !record.matches(id, provider, Some(&target.directory)) {
                continue;
            }
            CatalogInstallationTarget::External(target)
        } else {
            let target = BundledSkillTarget {
                id: id.to_owned(),
                provider,
            };
            if id.strip_prefix(BUNDLED_SKILL_ID_PREFIX) != Some(directory.as_str())
                || !target.valid()
                || !record.matches(id, provider, None)
            {
                continue;
            }
            CatalogInstallationTarget::Bundled(target)
        });
    }
    Ok(targets)
}

fn entries(writer: &ConfinedFileWriter, directory: &Path) -> Result<Vec<DirectoryEntry>, RpcError> {
    let mut listing = match writer.list_unaliased(directory) {
        Ok(listing) => listing,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unverified()),
    };
    let mut entries = Vec::new();
    loop {
        let page = listing
            .next_page(MAX_DIRECTORY_ENTRIES, MAX_DIRECTORY_NAME_UNITS)
            .map_err(|_| unverified())?;
        if page.entries.len() > MAX_ENTRIES - entries.len() {
            return Err(limit());
        }
        entries.extend(page.entries);
        if page.complete {
            return Ok(entries);
        }
    }
}

fn removal_directory(provider: AgentProvider) -> PathBuf {
    Path::new(".cate/catalog-skill-mirror-removals").join(provider.as_str())
}

fn removal_path(target: &InstalledCatalogSkill) -> PathBuf {
    let key = format!("{}\0{}", target.id, target.directory);
    removal_directory(target.provider).join(sha256_hex(key.as_bytes()))
}

fn unverified() -> RpcError {
    conflict("catalog skill mirror removal intent could not be verified")
}

fn limit() -> RpcError {
    RpcError {
        code: RpcErrorCode::ResourceExhausted,
        message: "catalog skill mirror state exceeds its entry limit".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill_catalog::{Publication, mirror::Prepared, publish_bundle};
    use std::{fs, os::unix::fs::symlink};

    const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn fixture() -> (
        cate_test_support::TestRun,
        ConfinedFileWriter,
        InstalledCatalogSkill,
    ) {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let writer = ConfinedFileWriter::open(&fixture.root().canonicalize().unwrap()).unwrap();
        let target = InstalledCatalogSkill {
            id: "example/fixture".into(),
            provider: AgentProvider::Codex,
            directory: "fixture".into(),
        };
        (fixture, writer, target)
    }

    #[test]
    fn retirement_does_not_treat_dangling_aliases_or_corruption_as_absence() {
        let (fixture, writer, target) = fixture();
        record_removal(&writer, &target).unwrap();
        assert!(removal_pending(&writer, &target).unwrap());
        let source = fixture.root().join(Target::Catalog(&target).location());
        fs::create_dir_all(&source).unwrap();
        let marker = source.join(SKILL_RECORD);
        symlink("missing", &marker).unwrap();
        assert_eq!(
            removal_pending(&writer, &target).unwrap_err().code,
            RpcErrorCode::Conflict
        );
        fs::remove_file(&marker).unwrap();
        fs::write(&marker, b"broken record").unwrap();
        assert_eq!(
            removal_pending(&writer, &target).unwrap_err().code,
            RpcErrorCode::Conflict
        );
        fs::remove_file(&marker).unwrap();
        fs::remove_dir(&source).unwrap();
        symlink("missing", &source).unwrap();
        assert_eq!(
            removal_pending(&writer, &target).unwrap_err().code,
            RpcErrorCode::Conflict
        );
        fs::remove_file(&source).unwrap();
        let intent = fixture.root().join(removal_path(&target));
        fs::remove_file(&intent).unwrap();
        symlink("missing", &intent).unwrap();
        assert_eq!(
            removal_pending(&writer, &target).unwrap_err().code,
            RpcErrorCode::Conflict
        );
    }

    #[test]
    fn an_observed_removal_cannot_clear_a_newer_reinstall_intent() {
        let (_fixture, writer, target) = fixture();
        record_removal(&writer, &target).unwrap();
        let before = pending_removal_version(&writer, &target).unwrap().unwrap();
        let files = BTreeMap::from([("SKILL.md".into(), b"planned content".to_vec())]);
        let after = prepare_reinstall(&writer, &target, COMMIT, &files)
            .unwrap()
            .unwrap();
        assert_ne!(before, after);
        assert_eq!(
            clear_removal(&writer, &target, before).unwrap_err().code,
            RpcErrorCode::Conflict
        );
        assert_eq!(
            pending_removal_version(&writer, &target).unwrap(),
            Some(after)
        );
    }

    #[test]
    fn verified_reinstall_clears_its_intent_after_publication_and_restart() {
        let (fixture, writer, target) = fixture();
        let root = fixture.root().canonicalize().unwrap();
        let files = BTreeMap::from([(
            "SKILL.md".into(),
            b"---\nname: fixture\n---\n# Verified\n".to_vec(),
        )]);
        record_removal(&writer, &target).unwrap();
        assert!(
            prepare_reinstall(&writer, &target, COMMIT, &files)
                .unwrap()
                .is_some()
        );
        assert!(removal_pending(&writer, &target).unwrap());
        let publish = |commit, update| {
            publish_bundle(
                &writer,
                &target.id,
                target.provider,
                &target.directory,
                Some(commit),
                &files,
                Publication::updating(update),
            )
            .unwrap()
        };
        assert!(publish("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", false));
        assert!(!removal_pending(&writer, &target).unwrap());
        assert!(Prepared::read_catalog(&root, &writer, Target::Catalog(&target)).is_err());
        assert!(
            Removal::read(&writer, &removal_path(&target))
                .unwrap()
                .is_some()
        );
        assert!(publish(COMMIT, true));
        let markdown = root
            .join(Target::Catalog(&target).location())
            .join("SKILL.md");
        fs::write(&markdown, b"local edit").unwrap();
        assert!(Prepared::read_catalog(&root, &writer, Target::Catalog(&target)).is_err());
        assert!(
            Removal::read(&writer, &removal_path(&target))
                .unwrap()
                .is_some()
        );
        fs::write(&markdown, &files["SKILL.md"]).unwrap();
        drop(writer);
        let writer = ConfinedFileWriter::open(&root).unwrap();
        assert!(Prepared::read_catalog(&root, &writer, Target::Catalog(&target)).is_ok());
        assert!(
            Removal::read(&writer, &removal_path(&target))
                .unwrap()
                .is_none()
        );
    }
}
