//! `cate panel create|close|title`: changes a terminal makes to the workspace's
//! panels. A refusal is an RPC error whose message the caller reads.
use super::*;
use crate::file_rpc::FilePath;

/// The longest panel type a caller may name.
pub const MAX_PANEL_TYPE_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelCreateRequest {
    /// The panel type's name; an unknown one is refused by name.
    pub kind: String,
    /// The first page of a browser panel.
    pub url: Option<String>,
    /// The file of an editor panel, absolute on the runtime machine.
    pub file: Option<FilePath>,
}
impl PanelCreateRequest {
    pub fn valid(&self) -> bool {
        !self.kind.is_empty()
            && self.kind.len() <= MAX_PANEL_TYPE_BYTES
            && self.url.as_deref().is_none_or(valid_web_address)
            && self.file.as_ref().is_none_or(|file| {
                EditorOpenRequest {
                    path: file.clone(),
                    line: None,
                    column: None,
                }
                .valid()
            })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelCreated {
    pub panel: PanelId,
}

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
