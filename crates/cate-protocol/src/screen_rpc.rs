use crate::{BulkHandle, terminal_screen::Cursor};
use serde::{Deserialize, Serialize};
crate::rpc::methods! {
    include [];
    Next, NEXT, "screen.next", ScreenNext => ScreenReply, Workspace, 30000;
    Close, CLOSE, "screen.close", ScreenClose => bool, Workspace, 5000;
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScreenNext {
    pub view: u64,
    pub terminal: u64,
    pub history_offset: u16,
    pub after: Option<Cursor>,
    /// The viewer does not show this view now (culled, offscreen or in the
    /// background). A terminal no viewer shows may be suspended when idle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}
impl ScreenNext {
    pub fn valid(&self) -> bool {
        self.view != 0
            && self.terminal != 0
            && self.history_offset <= crate::terminal_screen::MAX_HISTORY_OFFSET
            && self
                .after
                .as_ref()
                .is_none_or(|c| c.terminal == self.terminal && c.viewport <= self.history_offset)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenClose {
    pub view: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenExit {
    pub code: Option<u32>,
    pub signal: Option<u16>,
}
impl ScreenExit {
    pub fn valid(self) -> bool {
        matches!(
            (self.code, self.signal),
            (Some(_), None) | (None, Some(1..=255))
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ScreenReply {
    Update {
        view: u64,
        cursor: Cursor,
        frame: BulkHandle,
        exit: Option<ScreenExit>,
    },
    Idle {
        view: u64,
        cursor: Cursor,
    },
}
