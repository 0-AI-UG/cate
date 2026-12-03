use crate::ClientFeature;
use cate_model::{EpochId, PanelId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_CONNECTIONS: usize = 64;
pub const MAX_VIEWED_PANELS: usize = 32;
crate::rpc::methods! {
    include [];
    Update, UPDATE, "presence.update", PresenceReport => PresenceCursor, Workspace, 1000;
    Poll, POLL, "presence.poll", PresencePollRequest => PresenceSnapshot, Workspace, 30000;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Attention {
    Active,
    Away,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceReport {
    /// Positive, increasing within this control connection; exact retries are idempotent.
    pub report: u64,
    pub viewed: BTreeSet<PanelId>,
    pub focused: Option<PanelId>,
    pub attention: Attention,
    /// Record a real interaction now; false preserves the previous activity time.
    pub active: bool,
}
impl PresenceReport {
    pub fn valid(&self) -> bool {
        self.report != 0
            && self.viewed.len() <= MAX_VIEWED_PANELS
            && self
                .focused
                .as_ref()
                .is_none_or(|id| self.viewed.contains(id))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceCursor {
    pub epoch: EpochId,
    pub revision: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresencePollRequest {
    pub after: Option<PresenceCursor>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresenceEntry {
    pub connection: u64,
    pub device: String,
    pub name: String,
    pub features: BTreeSet<ClientFeature>,
    pub viewed: BTreeSet<PanelId>,
    pub focused: Option<PanelId>,
    pub attention: Attention,
    pub last_activity_ms: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresenceSnapshot {
    pub cursor: PresenceCursor,
    pub connection: u64,
    /// Identity of the admitted caller, regardless of its publication state.
    pub local_device: String,
    pub observed_at_ms: u64,
    pub entries: Vec<PresenceEntry>,
}
