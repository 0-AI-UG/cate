use cate_model::EpochId;
use serde::{Deserialize, Serialize};
crate::rpc::methods! {
    include [];
    Snapshot, SNAPSHOT, "cli.snapshot", () => CliSnapshot, Workspace, 5000;
    Change, CHANGE, "cli.change", CliChange => CliSnapshot, Workspace, 10000;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApiArea {
    Panels,
    Canvas,
    Terminal,
    Browser,
    Editor,
    Agent,
    Notification,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiAccess {
    Read,
    Control,
    ReadOrControl,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiExtra {
    None,
    Passwords,
    Skills,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaPolicy {
    pub read: bool,
    pub control: bool,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliPolicy {
    pub enabled: bool,
    pub panels: AreaPolicy,
    pub canvas: AreaPolicy,
    pub terminal: AreaPolicy,
    pub browser: AreaPolicy,
    pub editor: AreaPolicy,
    pub agent: AreaPolicy,
    pub notification: AreaPolicy,
    pub passwords: bool,
    pub skills: bool,
}
impl CliPolicy {
    pub fn allows(&self, area: ApiArea, access: ApiAccess, extra: ApiExtra) -> bool {
        let area = match area {
            ApiArea::Panels => self.panels,
            ApiArea::Canvas => self.canvas,
            ApiArea::Terminal => self.terminal,
            ApiArea::Browser => self.browser,
            ApiArea::Editor => self.editor,
            ApiArea::Agent => self.agent,
            ApiArea::Notification => self.notification,
        };
        self.enabled
            && match access {
                ApiAccess::Read => area.read,
                ApiAccess::Control => area.control,
                ApiAccess::ReadOrControl => area.read || area.control,
            }
            && match extra {
                ApiExtra::None => true,
                ApiExtra::Passwords => self.passwords,
                ApiExtra::Skills => self.skills,
            }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliCursor {
    pub epoch: EpochId,
    pub revision: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CliHealth {
    Ready,
    Blocked,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliSnapshot {
    pub cursor: CliCursor,
    pub policy: CliPolicy,
    pub health: CliHealth,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliChange {
    pub expected: CliCursor,
    pub policy: CliPolicy,
}
