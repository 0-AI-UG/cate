//! `cate panel close|title`: changes a terminal makes to the workspace's
//! panels. A refusal is an RPC error whose message the caller reads.
use super::*;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelCloseRequest {
    pub target: String,
    /// End a running program and drop unsaved changes instead of refusing.
    pub discard: bool,
}
impl PanelCloseRequest {
    pub fn valid(&self) -> bool {
        valid_selector(&self.target)
    }
}
/// Every panel the close removed: a canvas takes the panels on it along.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelsClosed {
    pub panels: Vec<PanelId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelTitleRequest {
    /// Absent: the calling panel.
    pub target: Option<String>,
    pub title: String,
}
impl PanelTitleRequest {
    pub fn valid(&self) -> bool {
        self.target.as_deref().is_none_or(valid_selector) && !self.title.trim().is_empty()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelTitled {
    pub panel: PanelId,
    pub title: String,
}
