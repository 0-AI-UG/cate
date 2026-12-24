use crate::{BulkHandle, terminal_screen::Cursor};
use serde::{Deserialize, Serialize};
crate::rpc::methods! {
    include [];
    Next, NEXT, "screen.next", ScreenNext => ScreenReply, Workspace, 30000;
    Close, CLOSE, "screen.close", ScreenClose => bool, Workspace, 5000;
}
/// Screens one client shows at once: every terminal of a workspace.
pub const MAX_VIEWS: usize = crate::terminal_rpc::MAX_TERMINALS;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScreenNext {
    pub view: u64,
    pub terminal: u64,
    /// Rows above the live screen to start at. From then on the view keeps
    /// its lines while output arrives; 0 follows the live screen.
    pub history_offset: u16,
    /// The `scrolled_lines` of the frame the offset was measured on, so
    /// output since then does not move the lines. Absent: measured now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<u64>,
    pub after: Option<Cursor>,
    /// The viewer does not show this view now (the app is in
    /// the background).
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
                .is_none_or(|c| c.terminal == self.terminal && self.admits(c.viewport))
    }
    /// Whether a screen of this view can sit `viewport` rows above live.
    fn admits(&self, viewport: u16) -> bool {
        viewport <= crate::terminal_screen::MAX_HISTORY_OFFSET
            && (viewport == 0 || self.history_offset > 0)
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
