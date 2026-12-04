use super::{BundledSkills, registered};
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc as rpc};
use rpc::MAX_CURATED_SEED_BYTES;
use std::io;

mod remote;

#[cfg(test)]
#[path = "curated/phase2_legacy_catalog_ranking.rs"]
mod phase2_legacy_catalog_ranking;
pub(super) use remote::CuratedCatalog;

const CURATED_SEED: &[u8] = include_bytes!("../../../../assets/registry/skills-index.json");
const CATE_REPOSITORY: &str = "0-ai-ug/cate";

pub(super) struct CuratedIndex {
    generated_at: String,
    revision: String,
    /// Sorted by ID for lookup.
    entries: Vec<rpc::SkillCatalogEntry>,
    /// Each entry's lowercase description, by entry position.
    descriptions: Vec<String>,
    /// Entry positions in browse order: most stars first, then by ID
    /// (legacy catalog ranking).
    ranked: Vec<usize>,
}

impl CuratedIndex {
    pub(super) fn load() -> io::Result<Self> {
        Self::parse(CURATED_SEED)
    }

    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let seed = rpc::CuratedSkillSeed::decode(bytes).ok_or_else(invalid)?;
        let mut items: Vec<_> = seed
            .skills
            .into_iter()
            .map(|item| {
                let description = item.description.unwrap_or_default().to_lowercase();
                let entry = rpc::SkillCatalogEntry {
                    id: item.id,
                    name: item.name,
                    origin: rpc::SkillCatalogOrigin::Curated,
                    source: Some(item.source),
                    stars: item.stars,
                    updated_at: item.updated_at,
                };
                (entry, description)
            })
            .collect();
        items.sort_unstable_by(|(left, _), (right, _)| left.id.cmp(&right.id));
        let (entries, descriptions): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        let mut ranked: Vec<_> = (0..entries.len()).collect();
        ranked.sort_by_key(|&position| std::cmp::Reverse(entries[position].stars.unwrap_or(0)));
        Ok(Self {
            generated_at: seed.generated_at,
            revision: cate_foundation::sha256_hex(bytes),
            entries,
            descriptions,
            ranked,
        })
    }
}

impl BundledSkills {
    pub(super) async fn remote_source(
        &self,
        id: &str,
    ) -> Option<(rpc::SkillCatalogOrigin, rpc::SkillSourceSpec)> {
        if let Some(source_id) = registered::source_id(id) {
            let snapshots = self.registered.snapshots.lock().await;
            let entry = snapshots
                .get(source_id)?
                .iter()
                .find(|entry| entry.id == id)?;
            return Some((entry.origin, entry.source.clone()?));
        }
        let index = self.curated.snapshot().await;
        Some((
            rpc::SkillCatalogOrigin::Curated,
            self.curated_source(&index, id)?.clone(),
        ))
    }

    pub(super) async fn pin_curated_source(
        &self,
        id: &str,
        source: &rpc::SkillSourceSpec,
    ) -> Result<tokio::sync::OwnedRwLockReadGuard<std::sync::Arc<CuratedIndex>>, RpcError> {
        let current = self.curated.read_current().await;
        let selected = self.curated_source(&current, id).ok_or_else(|| RpcError {
            code: RpcErrorCode::Gone,
            message: "curated skill is no longer available".into(),
        })?;
        if selected != source {
            return Err(RpcError {
                code: RpcErrorCode::Conflict,
                message: "curated skill changed during download".into(),
            });
        }
        Ok(current)
    }

    fn curated_source<'a>(
        &self,
        index: &'a CuratedIndex,
        id: &str,
    ) -> Option<&'a rpc::SkillSourceSpec> {
        let position = index
            .entries
            .binary_search_by(|entry| entry.id.as_str().cmp(id))
            .ok()?;
        let entry = &index.entries[position];
        (!self.is_bundled_alias(entry)).then_some(entry.source.as_ref()?)
    }

    pub(super) async fn catalog_page(
        &self,
        request: rpc::SkillCatalogRequest,
    ) -> Result<rpc::SkillCatalogPage, RpcError> {
        let query = request.query.as_deref().unwrap_or("").trim().to_lowercase();
        let index = self.curated.snapshot().await;
        let snapshots = self.registered.snapshots.lock().await;
        let revision = registered::revision(&index.revision, snapshots.values());
        if request
            .after
            .as_ref()
            .is_some_and(|after| after.revision != revision)
        {
            return Err(RpcError {
                code: RpcErrorCode::Conflict,
                message: "skill catalog changed during pagination".into(),
            });
        }
        let terms: Vec<_> = query.split_whitespace().collect();
        let bundled = self.skills.keys().map(|id| {
            let entry = rpc::SkillCatalogEntry {
                id: id.clone(),
                name: id
                    .strip_prefix(rpc::BUNDLED_SKILL_ID_PREFIX)
                    .unwrap_or(id)
                    .to_owned(),
                origin: rpc::SkillCatalogOrigin::Bundled,
                source: None,
                stars: None,
                updated_at: None,
            };
            (entry, "")
        });
        let registered = snapshots
            .values()
            .flatten()
            .map(|entry| (entry.clone(), ""));
        let curated = index
            .ranked
            .iter()
            .map(|&position| (&index.entries[position], &index.descriptions[position]))
            .filter(|(entry, _)| !self.is_bundled_alias(entry))
            .map(|(entry, description)| (entry.clone(), description.as_str()));
        let mut entries = bundled
            .chain(registered)
            .chain(curated)
            .filter(|(entry, description)| query_matches(entry, description, &terms))
            .map(|(entry, _)| entry);
        if let Some(after) = request.after
            && !entries.by_ref().any(|entry| entry.id == after.id)
        {
            return Err(RpcError {
                code: RpcErrorCode::InvalidRequest,
                message: "skill catalog marker is outside this query".into(),
            });
        }
        let mut skills: Vec<_> = entries.take(rpc::MAX_SKILL_CATALOG_PAGE + 1).collect();
        let next = if skills.len() > rpc::MAX_SKILL_CATALOG_PAGE {
            skills.pop();
            skills.last().map(|entry| rpc::SkillCatalogCursor {
                revision,
                id: entry.id.clone(),
            })
        } else {
            None
        };
        Ok(rpc::SkillCatalogPage {
            curated_at: index.generated_at.clone(),
            skills,
            next,
        })
    }

    fn is_bundled_alias(&self, entry: &rpc::SkillCatalogEntry) -> bool {
        self.skills.contains_key(&entry.id)
            || entry.source.as_ref().is_some_and(|source| {
                source.repo == CATE_REPOSITORY
                    && source
                        .path
                        .as_deref()
                        .and_then(|path| path.strip_prefix("skills/"))
                        .is_some_and(|name| {
                            self.skills
                                .contains_key(&format!("{}{name}", rpc::BUNDLED_SKILL_ID_PREFIX))
                        })
            })
    }
}

/// Every lowercase term matches the name, ID, source or description; terms
/// may match different fields (legacy catalog search).
fn query_matches(entry: &rpc::SkillCatalogEntry, description: &str, terms: &[&str]) -> bool {
    let (name, id) = (entry.name.to_lowercase(), entry.id.to_lowercase());
    terms.iter().all(|term| {
        name.contains(term)
            || id.contains(term)
            || description.contains(term)
            || entry.source.as_ref().is_some_and(|source| {
                source.repo.contains(term)
                    || source
                        .path
                        .as_ref()
                        .is_some_and(|path| path.to_lowercase().contains(term))
            })
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid pinned curated skill index",
    )
}
