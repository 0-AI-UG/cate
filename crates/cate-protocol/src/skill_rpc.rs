use serde::{Deserialize, Serialize};
mod catalog;
mod curated_seed;
mod preview;
mod sources;
pub use catalog::*;
pub use curated_seed::{CuratedSkillSeed, CuratedSkillSeedEntry, MAX_CURATED_SEED_BYTES};
pub use preview::*;
pub use sources::*;

crate::rpc::methods! {
    include [];
    Bundled, BUNDLED, "skill.bundled", BundledSkillRequest => BundledSkillPage, Workspace, 5000;
    ReadBundled, READ_BUNDLED, "skill.readBundled", BundledSkillFileRequest => BundledSkillChunk, Workspace, 5000;
    InstallBundled, INSTALL_BUNDLED, "skill.installBundled", BundledSkillTarget => BundledSkillInstallation, Workspace, 15000;
    AdoptLegacyBundled, ADOPT_LEGACY_BUNDLED, "skill.adoptLegacyBundled", BundledSkillTarget => AdoptedBundledSkill, Workspace, 15000;
    UpdateBundled, UPDATE_BUNDLED, "skill.updateBundled", BundledSkillTarget => BundledSkillInstallation, Workspace, 15000;
    ReinstallBundled, REINSTALL_BUNDLED, "skill.reinstallBundled", ReinstallBundledSkill => ReinstalledBundledSkill, Workspace, 15000;
    RemoveBundled, REMOVE_BUNDLED, "skill.removeBundled", BundledSkillTarget => BundledSkillRemoval, Workspace, 15000;
    SyncWorktree, SYNC_WORKTREE, "skill.syncWorktree", WorktreeSkillRequest => WorktreeSkillSync, Workspace, 15000;
    Catalog, CATALOG, "skill.catalog", SkillCatalogRequest => SkillCatalogPage, Workspace, 5000;
    RefreshCatalog, REFRESH_CATALOG, "skill.refreshCatalog", () => CatalogRefresh, Workspace, 12000;
    Preview, PREVIEW, "skill.preview", SkillPreviewRequest => SkillPreview, Workspace, 12000;
    CatalogInstallations, CATALOG_INSTALLATIONS, "skill.catalogInstallations", CatalogInstallationsRequest => CatalogInstallationsSnapshot, Workspace, 5000;
    InstallCatalog, INSTALL_CATALOG, "skill.installCatalog", CatalogSkillTarget => CatalogSkillInstallation, Workspace, 55000;
    UpdateCatalog, UPDATE_CATALOG, "skill.updateCatalog", CatalogSkillTarget => CatalogSkillInstallation, Workspace, 55000;
    RemoveCatalog, REMOVE_CATALOG, "skill.removeCatalog", InstalledCatalogSkill => BundledSkillRemoval, Workspace, 15000;
    Sources, SOURCES, "skill.sources", () => SkillSources, Workspace, 5000;
    AddSource, ADD_SOURCE, "skill.addSource", SkillSourceSpec => SkillSource, Workspace, 5000;
    RefreshSource, REFRESH_SOURCE, "skill.refreshSource", RefreshSkillSource => u32, Workspace, 22000;
    RemoveSource, REMOVE_SOURCE, "skill.removeSource", RemoveSkillSource => bool, Workspace, 5000;
}

pub const MAX_BUNDLED_SKILLS_PER_PAGE: usize = 64;
pub const MAX_BUNDLED_SKILL_CHUNK: usize = 16 * 1024;
pub const BUNDLED_SKILL_ID_PREFIX: &str = "cate/";

fn bundled_id(value: &str) -> bool {
    value
        .strip_prefix(BUNDLED_SKILL_ID_PREFIX)
        .is_some_and(|id| id.len() <= 255 && skill_component(id))
}

fn skill_component(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkillRequest {
    pub after: Option<String>,
}

impl BundledSkillRequest {
    pub fn valid(&self) -> bool {
        self.after.as_ref().is_none_or(|id| bundled_id(id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkill {
    pub id: String,
    pub file_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkillPage {
    pub skills: Vec<BundledSkill>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkillFileRequest {
    pub id: String,
    pub path: String,
    pub offset: u32,
}

impl BundledSkillFileRequest {
    pub fn valid(&self) -> bool {
        bundled_id(&self.id) && self.path.len() <= 255 && self.path.split('/').all(skill_component)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkillChunk {
    pub bytes: Vec<u8>,
    pub total_bytes: u32,
    pub next_offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkillTarget {
    pub id: String,
    pub provider: cate_model::AgentProvider,
}

pub type InstallBundledSkill = BundledSkillTarget;

impl BundledSkillTarget {
    pub fn valid(&self) -> bool {
        bundled_id(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptedBundledSkill {
    pub entry: String,
    pub update_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundledSkillInstallation {
    pub id: String,
    pub provider: cate_model::AgentProvider,
    /// Workspace-relative path of the installed entry point.
    pub entry: String,
    pub reused: bool,
}

/// Replaces every installed copy of a bundled skill, edited ones too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReinstallBundledSkill {
    pub id: String,
}

impl ReinstallBundledSkill {
    pub fn valid(&self) -> bool {
        bundled_id(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReinstalledBundledSkill {
    /// The agents that have the bundled copy now.
    pub installed_targets: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BundledSkillRemoval {
    Removed,
    RemovedKeepingLocalEntries,
    AlreadyUnmanaged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeSkillRequest {
    pub registration: crate::file_rpc::FilePath,
    pub target: BundledSkillTarget,
}

impl WorktreeSkillRequest {
    pub fn valid(&self) -> bool {
        self.registration.is_name() && self.target.valid()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeSkillSync {
    Copied,
    Updated,
    Unchanged,
    Removed,
    RemovedKeepingLocalEntries,
}
