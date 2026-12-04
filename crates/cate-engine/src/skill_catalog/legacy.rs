use super::{
    BundledSkills, CatalogBundleRecord, SKILL_RECORD, SKILL_RECORD_FORMAT, SkillManifest,
    installation_error, managed_member_path, ownership_conflict, unique_hashes,
};
use cate_foundation::{ConfinedFileWriter, sha256_hex};
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc as rpc};
use serde::Deserialize;
use std::{collections::BTreeMap, io, path::Path};

const MAX_LEGACY_FILE_BYTES: usize = 1024 * 1024;
const MAX_LEGACY_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_LEGACY_FILES: usize = 256;

#[derive(Deserialize)]
struct LegacyManifest {
    skills: Vec<LegacySkill>,
    #[serde(default)]
    seeded: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacySkill {
    skill_id: String,
    target_id: String,
    name: String,
    origin: String,
    #[serde(default, deserialize_with = "optional_unique_hashes")]
    managed_files: Option<BTreeMap<String, String>>,
}

fn optional_unique_hashes<'de, D>(source: D) -> Result<Option<BTreeMap<String, String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Hashes(#[serde(deserialize_with = "unique_hashes")] BTreeMap<String, String>);

    Ok(Option::<Hashes>::deserialize(source)?.map(|hashes| hashes.0))
}

pub(super) fn adopt_catalog(
    writer: &ConfinedFileWriter,
    target: &rpc::CatalogSkillTarget,
    legacy_id: &str,
    directory: &str,
    commit: &str,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(), RpcError> {
    let raw = writer
        .read_unaliased(Path::new(".cate/skills.json"), MAX_LEGACY_FILE_BYTES)
        .map_err(|_| ownership_conflict())?;
    let manifest: LegacyManifest =
        serde_json::from_slice(&raw).map_err(|_| ownership_conflict())?;
    let mut matches = manifest.skills.into_iter().filter(|row| {
        row.target_id == target.provider.as_str()
            && (row.skill_id == legacy_id
                || row.skill_id == target.id
                || legacy_slug(&row.name) == directory)
    });
    let row = matches.next().ok_or_else(ownership_conflict)?;
    // Legacy marks locally installed copies as local even if the catalog was remote.
    if matches.next().is_some()
        || row.skill_id != legacy_id
        || legacy_slug(&row.name) != directory
        || row.origin != "local"
    {
        return Err(ownership_conflict());
    }
    let expected = files
        .iter()
        .map(|(name, bytes)| (name.clone(), sha256_hex(bytes)))
        .collect();
    if row.managed_files.as_ref() != Some(&expected) {
        return Err(ownership_conflict());
    }
    let record = SkillManifest {
        format: SKILL_RECORD_FORMAT,
        id: target.id.clone(),
        provider: target.provider,
        catalog: Some(CatalogBundleRecord {
            commit: commit.to_owned(),
            directory: directory.to_owned(),
        }),
        files: expected,
    };
    let record = serde_json::to_vec(&record)
        .map_err(io::Error::other)
        .map_err(installation_error)?;
    let destination = Path::new(target.provider.definition().project_skills).join(directory);
    let files = files
        .iter()
        .map(|(name, bytes)| (name.clone(), bytes.as_slice()))
        .collect();
    writer
        .add_directory_record(&destination, &files, SKILL_RECORD, &record)
        .map_err(installation_error)
}

pub(super) fn legacy_seed_intent(
    writer: &ConfinedFileWriter,
    target: &rpc::BundledSkillTarget,
) -> io::Result<Option<super::SeedIntent>> {
    let bytes = match writer.read_unaliased(Path::new(".cate/skills.json"), MAX_LEGACY_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(cause),
    };
    let manifest: LegacyManifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let name = target
        .id
        .strip_prefix(rpc::BUNDLED_SKILL_ID_PREFIX)
        .expect("validated skill ID");
    let mut owners = manifest
        .skills
        .iter()
        .filter(|row| row.target_id == target.provider.as_str() && legacy_slug(&row.name) == name);
    if let Some(owner) = owners.next() {
        if owners.next().is_some() || owner.skill_id != target.id || owner.origin != "local" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ambiguous legacy skill ownership",
            ));
        }
        return Ok(Some(super::SeedIntent::Wanted));
    }
    let key = format!("{}:{}", target.id, target.provider.as_str());
    let versioned = format!("{key}@");
    Ok(manifest
        .seeded
        .iter()
        .any(|entry| entry == &key || entry.starts_with(&versioned))
        .then_some(super::SeedIntent::Removed))
}

impl BundledSkills {
    pub(super) fn adopt_legacy(
        &self,
        writer: &ConfinedFileWriter,
        request: rpc::BundledSkillTarget,
    ) -> Result<rpc::AdoptedBundledSkill, RpcError> {
        let gone = |message: &str| RpcError {
            code: RpcErrorCode::Gone,
            message: message.into(),
        };
        let conflict = || RpcError {
            code: RpcErrorCode::Conflict,
            message: "legacy skill ownership or file contents could not be verified".into(),
        };
        let current = self
            .skills
            .get(&request.id)
            .ok_or_else(|| gone("bundled skill is unavailable"))?;
        let name = request
            .id
            .strip_prefix(rpc::BUNDLED_SKILL_ID_PREFIX)
            .expect("validated skill ID");
        let raw_manifest = writer
            .read_unaliased(Path::new(".cate/skills.json"), MAX_LEGACY_FILE_BYTES)
            .map_err(|cause| {
                if cause.kind() == io::ErrorKind::NotFound {
                    gone("legacy skill manifest is unavailable")
                } else {
                    conflict()
                }
            })?;
        let manifest: LegacyManifest =
            serde_json::from_slice(&raw_manifest).map_err(|_| conflict())?;
        // The legacy absolute entry can refer to an earlier checkout location.
        let mut owners = manifest.skills.into_iter().filter(|row| {
            row.target_id == request.provider.as_str() && legacy_slug(&row.name) == name
        });
        let owner = owners
            .next()
            .ok_or_else(|| gone("legacy skill is unavailable for this provider"))?;
        if owners.next().is_some() || owner.skill_id != request.id || owner.origin != "local" {
            return Err(conflict());
        }
        let hashes = owner
            .managed_files
            .filter(|hashes| hashes.len() <= MAX_LEGACY_FILES && hashes.contains_key("SKILL.md"))
            .ok_or_else(conflict)?;
        let definition = request.provider.definition();
        let destination = Path::new(definition.project_skills).join(name);
        let mut total = 0;
        let mut files = BTreeMap::new();
        for (path, digest) in &hashes {
            if !managed_member_path(path) {
                return Err(conflict());
            }
            let bytes = writer
                .read_unaliased(&destination.join(path), MAX_LEGACY_FILE_BYTES)
                .map_err(|_| conflict())?;
            total += bytes.len();
            if total > MAX_LEGACY_BUNDLE_BYTES || sha256_hex(&bytes) != *digest {
                return Err(conflict());
            }
            files.insert(path.clone(), bytes);
        }
        let record = SkillManifest {
            catalog: None,
            format: SKILL_RECORD_FORMAT,
            id: request.id.clone(),
            provider: request.provider,
            files: hashes,
        };
        let update_available = &files != current;
        let record = serde_json::to_vec(&record)
            .map_err(io::Error::other)
            .map_err(installation_error)?;
        let files = files
            .iter()
            .map(|(path, bytes)| (path.clone(), bytes.as_slice()))
            .collect();
        writer
            .add_directory_record(&destination, &files, SKILL_RECORD, &record)
            .map_err(installation_error)?;
        super::set_intent(writer, &request, super::SeedIntent::Wanted)?;
        Ok(rpc::AdoptedBundledSkill {
            entry: format!("{}/{name}/SKILL.md", definition.project_skills),
            update_available,
        })
    }
}

pub(super) fn legacy_slug(name: &str) -> String {
    let lowercase = name.to_lowercase();
    let mut slug = lowercase
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    slug.truncate(slug.len().min(64));
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { "skill" } else { slug }.to_owned()
}

#[cfg(test)]
mod tests {
    use super::legacy_slug;

    #[test]
    fn legacy_skill_names_become_opencode_safe_directory_slugs() {
        for (original, expected) in [
            ("PDF Tools!", "pdf-tools"),
            ("  Weird __ Name -- ", "weird-name"),
            ("   ", "skill"),
        ] {
            assert_eq!(legacy_slug(original), expected, "skill {original:?}");
        }
        assert_eq!(
            legacy_slug(&format!("{}-tail", "a".repeat(63))),
            "a".repeat(63)
        );
    }
}
