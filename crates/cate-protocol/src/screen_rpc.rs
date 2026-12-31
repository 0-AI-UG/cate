use crate::{BulkHandle, terminal_screen::Cursor};
use serde::{Deserialize, Serialize};
crate::rpc::methods! {
    include [];
    Next, NEXT, "screen.next", ScreenNext => ScreenReply, Workspace, 30000;
    Close, CLOSE, "screen.close", ScreenClose => bool, Workspace, 5000;
}
/// Packets and VT bytes up to this size come in the reply itself, so that an
/// update costs no transfer of its own.
pub const MAX_INLINE_BYTES: usize = 32 * 1024;
/// Where the bytes of an update are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ScreenContent {
    Inline(#[serde(with = "inline")] Vec<u8>),
    Bulk(BulkHandle),
}
mod inline {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(D::Error::custom)
    }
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
    /// Names this viewer of the terminal among the client's viewers. It stays
    /// while the feed reopens at another place.
    pub viewer: u64,
    /// The holder the client was last told of. The reply is `Held` while it
    /// differs.
    #[serde(default, skip_serializing_if = "Holding::is_free")]
    pub told: Holding,
    /// The viewer is a terminal of its own: it gets VT output in place of
    /// frames, its first chunk the screen with at most this many lines above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vt: Option<u16>,
}
/// The device of the viewer a PTY is sized for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Holder {
    pub name: String,
    pub kind: crate::DeviceKind,
}
/// Who holds a terminal's size, as one viewer is told: another viewer's
/// device, or this one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Holding {
    pub holder: Option<Holder>,
    pub mine: bool,
}
impl Holding {
    fn is_free(&self) -> bool {
        *self == Self::default()
    }
}
impl ScreenNext {
    pub fn valid(&self) -> bool {
        self.view != 0
            && self.terminal != 0
            && self.viewer != 0
            && self.vt.is_none_or(|lines| {
                lines <= crate::terminal_screen::SCROLLBACK && self.history_offset == 0
            })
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
    /// The viewer is gone, so it holds no terminal's size any more. Absent
    /// while its feed reopens at another place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaves: Option<ScreenLeaves>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenLeaves {
    pub terminal: u64,
    pub viewer: u64,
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
        /// A frame, or for a `vt` viewer the next bytes of its terminal.
        frame: ScreenContent,
        exit: Option<ScreenExit>,
        /// A `vt` viewer clears its screen and takes this grid first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reset: Option<crate::terminal_screen::Size>,
    },
    Idle {
        view: u64,
        cursor: Cursor,
    },
    Held {
        view: u64,
        cursor: Cursor,
        holding: Holding,
    },
}
