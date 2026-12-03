use super::{BundledSkillTarget, SkillSourceSpec, skill_component};
use cate_model::AgentProvider;
use serde::{Deserialize, Serialize};

pub const MAX_SKILL_CATALOG_PAGE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogInstallationsRequest {
    pub id: String,
}

impl CatalogInstallationsRequest {
    pub fn valid(&self) -> bool {
        valid_catalog_id(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogInstallationsSnapshot {
    pub id: String,
    pub targets: Vec<CatalogInstallationTarget>,
}

impl CatalogInstallationsSnapshot {
    pub fn valid(&self) -> bool {
        valid_catalog_id(&self.id)
            && self.targets.len() <= AgentProvider::ALL.len()
            && self
                .targets
                .windows(2)
                .all(|pair| pair[0].provider() < pair[1].provider())
            && self.targets.iter().all(|target| match target {
                CatalogInstallationTarget::Bundled(target) => {
                    target.id == self.id && target.valid()
                }
                CatalogInstallationTarget::External(target) => {
                    target.id == self.id && target.valid()
                }
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "target",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum CatalogInstallationTarget {
    Bundled(BundledSkillTarget),
    External(InstalledCatalogSkill),
}

impl CatalogInstallationTarget {
    pub fn provider(&self) -> AgentProvider {
        match self {
            Self::Bundled(target) => target.provider,
            Self::External(target) => target.provider,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillCatalogRequest {
    pub query: Option<String>,
    pub after: Option<SkillCatalogCursor>,
}

impl SkillCatalogRequest {
    pub fn valid(&self) -> bool {
        self.query
            .as_ref()
            .is_none_or(|query| bounded_text(query, 256))
            && self.after.as_ref().is_none_or(SkillCatalogCursor::valid)
    }
}

pub fn valid_catalog_id(id: &str) -> bool {
    id.len() <= 512
        && id
            .split_once('/')
            .is_some_and(|(source, name)| skill_component(source) && skill_component(name))
}

pub fn bounded_text(value: &str, bytes: usize) -> bool {
    value.len() <= bytes && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkillCatalogOrigin {
    Bundled,
    Curated,
    Registered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillCatalogEntry {
    pub id: String,
    pub name: String,
    pub origin: SkillCatalogOrigin,
    pub source: Option<SkillSourceSpec>,
    pub stars: Option<u32>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillCatalogPage {
    pub curated_at: String,
    pub skills: Vec<SkillCatalogEntry>,
    pub next: Option<SkillCatalogCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillCatalogCursor {
    pub revision: String,
    pub id: String,
}

impl SkillCatalogCursor {
    fn valid(&self) -> bool {
        self.revision.len() == 64
            && self.revision.bytes().all(|byte| byte.is_ascii_hexdigit())
            && valid_catalog_id(&self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CatalogRefreshStatus {
    Refreshed,
    Unchanged,
    Unavailable,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogRefresh {
    pub status: CatalogRefreshStatus,
    pub curated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogSkillTarget {
    pub id: String,
    pub provider: cate_model::AgentProvider,
}

impl CatalogSkillTarget {
    pub fn valid(&self) -> bool {
        valid_catalog_id(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledCatalogSkill {
    pub id: String,
    pub provider: cate_model::AgentProvider,
    pub directory: String,
}

impl InstalledCatalogSkill {
    pub fn valid(&self) -> bool {
        valid_catalog_id(&self.id) && valid_catalog_skill_directory(&self.directory)
    }
}

pub fn valid_catalog_skill_directory(name: &str) -> bool {
    let word = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    bytes.len() <= 64
        && bytes.first().is_some_and(word)
        && bytes.last().is_some_and(word)
        && bytes.iter().all(|byte| word(byte) || *byte == b'-')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogSkillInstallation {
    pub target: InstalledCatalogSkill,
    pub commit: String,
    pub entry: String,
    pub reused: bool,
}
