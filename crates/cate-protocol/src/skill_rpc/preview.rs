use super::{SkillCatalogOrigin, valid_catalog_id};
use serde::{Deserialize, Serialize};

/// Leaves room for worst-case JSON escaping in a single control frame.
pub const MAX_SKILL_PREVIEW_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPreviewRequest {
    pub id: String,
}

impl SkillPreviewRequest {
    pub fn valid(&self) -> bool {
        valid_catalog_id(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPreview {
    pub id: String,
    pub origin: SkillCatalogOrigin,
    pub markdown: String,
}
