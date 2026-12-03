use super::*;
pub const MAX_TERMINAL_TEXT_BYTES: u32 = 2 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalTextPoint {
    /// Relative to the live screen; retained history rows are negative.
    pub line: i16,
    pub col: u16,
}
impl TerminalTextPoint {
    pub fn valid(self) -> bool {
        self.line >= -4096 && self.line < 256 && self.col < 512
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalSelectionKind {
    Linear,
    Block,
    Lines,
    Visible,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalSelection {
    pub start: TerminalTextPoint,
    pub end: TerminalTextPoint,
    pub kind: TerminalSelectionKind,
}
impl TerminalSelection {
    pub fn valid(&self) -> bool {
        self.start.valid() && self.end.valid()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalTextRequest {
    pub read: u64,
    pub cursor: crate::terminal_screen::Cursor,
    pub selection: TerminalSelection,
}
impl TerminalTextRequest {
    pub fn valid(&self) -> bool {
        self.read != 0
            && self.cursor.terminal != 0
            && self.cursor.viewport <= crate::terminal_screen::MAX_HISTORY_OFFSET
            && self.selection.valid()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalTextReply {
    pub request: TerminalTextRequest,
    pub content: crate::BulkHandle,
}
impl TerminalTextReply {
    pub fn matches(&self, request: &TerminalTextRequest) -> bool {
        request.valid()
            && &self.request == request
            && self.content.descriptor.id != 0
            && self.content.descriptor.length <= u64::from(MAX_TERMINAL_TEXT_BYTES)
    }
}
