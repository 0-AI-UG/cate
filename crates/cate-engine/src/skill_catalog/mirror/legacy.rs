use super::{
    MAX_MIRROR_FILE_BYTES, MAX_MIRROR_FILES, MAX_MIRROR_TOTAL_BYTES, MAX_SKILL_RECORD_BYTES,
    MIRROR_RECORD, MirrorRecord, Previous, conflict, installation_error, resource_limit,
};
use crate::skill_catalog::{legacy::legacy_slug, managed_member_path};
use cate_foundation::{ConfinedFileWriter, DirectoryEntryKind, sha256_hex_digest};
use cate_protocol::{RpcError, skill_rpc::BundledSkillTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path};

const LEGACY_MANIFEST: &str = ".cate/skills-mirror.json";
const MAX_LEGACY_DEPTH: usize = 32;

pub(super) fn adopt(
    writer: &ConfinedFileWriter,
    target: &BundledSkillTarget,
    location: &Path,
    owner: &str,
) -> Result<Option<Previous>, RpcError> {
    if !writer
        .has_unaliased_directory(location)
        .map_err(installation_error)?
    {
        return Ok(None);
    }
    let Some(claim) = Claim::read(writer, target)? else {
        return Ok(None);
    };
    let mut tree = LegacyTree::default();
    tree.read(writer, location, Path::new(""), 0)?;
    if !tree.files.contains_key("SKILL.md") || !legacy_hash_matches(&tree.files, &claim.hash) {
        return Err(conflict(
            "legacy mirror content differs from its ownership record",
        ));
    }
    let mut record = MirrorRecord::new(owner, target, &tree.files);
    record.legacy_hash = Some(claim.hash);
    let encoded = record.encode()?;
    let files = tree
        .files
        .iter()
        .map(|(name, bytes)| (name.clone(), bytes.as_slice()))
        .collect();
    writer
        .add_directory_record(location, &files, MIRROR_RECORD, &encoded)
        .map_err(installation_error)?;
    Ok(Some(record.into_previous(&encoded)))
}

pub(super) fn consume(
    writer: &ConfinedFileWriter,
    target: &BundledSkillTarget,
    hash: &str,
) -> Result<(), RpcError> {
    let Some(mut claim) = Claim::read(writer, target)? else {
        return Ok(());
    };
    if claim.hash != hash {
        return Err(conflict("legacy mirror ownership changed during adoption"));
    }
    claim.manifest.skills.remove(claim.index);
    let updated = serde_json::to_vec(&claim.manifest)
        .map_err(io::Error::other)
        .map_err(installation_error)?;
    if updated.len() > MAX_SKILL_RECORD_BYTES {
        return Err(resource_limit());
    }
    writer
        .replace_if_matches(Path::new(LEGACY_MANIFEST), Some(&claim.bytes), &updated)
        .map_err(installation_error)
}

#[derive(Deserialize, Serialize)]
struct LegacyManifest {
    version: u32,
    skills: Vec<LegacyRow>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct LegacyRow {
    skill_id: String,
    name: String,
    target_id: String,
    content_hash: String,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

struct Claim {
    bytes: Vec<u8>,
    manifest: LegacyManifest,
    index: usize,
    hash: String,
}

impl Claim {
    fn read(
        writer: &ConfinedFileWriter,
        target: &BundledSkillTarget,
    ) -> Result<Option<Self>, RpcError> {
        let bytes = match writer.read_unaliased(Path::new(LEGACY_MANIFEST), MAX_SKILL_RECORD_BYTES)
        {
            Ok(bytes) => bytes,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(legacy_conflict()),
        };
        let manifest: LegacyManifest =
            serde_json::from_slice(&bytes).map_err(|_| legacy_conflict())?;
        if manifest.version != 1 {
            return Err(legacy_conflict());
        }
        let name = target
            .id
            .strip_prefix(cate_protocol::skill_rpc::BUNDLED_SKILL_ID_PREFIX)
            .expect("validated skill ID");
        let mut claims = manifest.skills.iter().enumerate().filter(|(_, row)| {
            row.target_id == target.provider.as_str()
                && (row.skill_id == target.id || legacy_slug(&row.name) == name)
        });
        let Some((index, row)) = claims.next() else {
            return Ok(None);
        };
        if claims.next().is_some()
            || row.skill_id != target.id
            || legacy_slug(&row.name) != name
            || row.content_hash.len() != 64
            || !row
                .content_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(legacy_conflict());
        }
        let hash = row.content_hash.clone();
        Ok(Some(Self {
            bytes,
            manifest,
            index,
            hash,
        }))
    }
}

#[derive(Default)]
struct LegacyTree {
    files: BTreeMap<String, Vec<u8>>,
    entries: usize,
    bytes: usize,
}

impl LegacyTree {
    fn read(
        &mut self,
        writer: &ConfinedFileWriter,
        location: &Path,
        relative: &Path,
        depth: usize,
    ) -> Result<(), RpcError> {
        if depth > MAX_LEGACY_DEPTH {
            return Err(resource_limit());
        }
        let mut listing = writer
            .list_unaliased(&location.join(relative))
            .map_err(installation_error)?;
        loop {
            let page = listing
                .next_page(
                    cate_protocol::file_rpc::MAX_DIRECTORY_ENTRIES,
                    cate_protocol::file_rpc::MAX_DIRECTORY_NAME_UNITS,
                )
                .map_err(installation_error)?;
            for entry in page.entries {
                self.entries += 1;
                if self.entries > MAX_MIRROR_FILES {
                    return Err(resource_limit());
                }
                let path = relative.join(entry.name);
                let name = path
                    .to_str()
                    .filter(|name| managed_member_path(name))
                    .ok_or_else(legacy_conflict)?;
                match entry.kind {
                    DirectoryEntryKind::Directory => {
                        self.read(writer, location, &path, depth + 1)?
                    }
                    DirectoryEntryKind::File => {
                        let bytes = writer
                            .read_unaliased(&location.join(&path), MAX_MIRROR_FILE_BYTES)
                            .map_err(installation_error)?;
                        self.bytes += bytes.len();
                        if self.bytes > MAX_MIRROR_TOTAL_BYTES {
                            return Err(resource_limit());
                        }
                        self.files.insert(name.to_owned(), bytes);
                    }
                    _ => return Err(legacy_conflict()),
                }
            }
            if page.complete {
                return Ok(());
            }
        }
    }
}

fn digest<'a>(files: impl IntoIterator<Item = (&'a String, &'a Vec<u8>)>) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(bytes.len().to_string().as_bytes());
        hash.update([0]);
        hash.update(bytes);
        hash.update([0]);
    }
    sha256_hex_digest(hash.finalize().into())
}

fn legacy_hash_matches(files: &BTreeMap<String, Vec<u8>>, expected: &str) -> bool {
    if digest(files) == expected {
        return true;
    }
    // The legacy hash did not record its JavaScript collation locale. Try
    // case-folded order for customary bundle names and require the exact digest.
    let mut ordered: Vec<_> = files.iter().collect();
    ordered.sort_by_cached_key(|(name, _)| (name.to_lowercase(), std::cmp::Reverse(*name)));
    digest(ordered) == expected
}

fn legacy_conflict() -> RpcError {
    conflict("legacy mirror ownership could not be verified")
}
