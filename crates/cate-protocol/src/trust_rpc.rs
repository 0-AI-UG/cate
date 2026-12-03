use cate_model::EpochId;
use serde::{Deserialize, Serialize};
crate::rpc::methods! {
    include [];
    Snapshot, SNAPSHOT, "trust.snapshot", () => TrustSnapshot, Workspace, 5000;
    Change, CHANGE, "trust.change", TrustChange => TrustSnapshot, Workspace, 10000;
    Poll, POLL, "trust.poll", TrustPoll => TrustSnapshot, Workspace, 30000;
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustCursor {
    pub epoch: EpochId,
    pub revision: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrustHealth {
    Ready,
    Changing,
    Blocked,
    Stopped,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustSnapshot {
    pub cursor: TrustCursor,
    pub trusted: bool,
    pub decided: bool,
    pub health: TrustHealth,
}
impl TrustSnapshot {
    pub fn valid(&self) -> bool {
        !self.trusted || (self.decided && self.health == TrustHealth::Ready)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustChange {
    pub expected: TrustCursor,
    pub trusted: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustPoll {
    pub after: Option<TrustCursor>,
}
