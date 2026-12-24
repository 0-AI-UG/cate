use super::*;
use crate::terminal_screen::{Cursor, MAX_HISTORY_OFFSET, Size};
pub const MAX_TERMINAL_TEXT_BYTES: u32 = 8 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalTextPoint {
    /// Relative to the live screen; retained history rows are negative.
    pub line: i16,
    pub col: u16,
}
impl TerminalTextPoint {
    pub fn valid(self) -> bool {
        self.line >= -(MAX_HISTORY_OFFSET as i16) && self.line < 256 && self.col < 512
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalAbsolutePoint {
    pub line: u64,
    pub col: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalAnchoredSelection {
    pub generation: u64,
    pub start: TerminalAbsolutePoint,
    pub end: TerminalAbsolutePoint,
    pub kind: TerminalSelectionKind,
}

impl TerminalAnchoredSelection {
    fn valid(&self) -> bool {
        self.start.col < 512 && self.end.col < 512 && self.kind != TerminalSelectionKind::Visible
    }

    /// The selected rows now. Like xterm.js, lines that left the history drop
    /// off the selection; without any left there is none.
    pub fn resolve(
        &self,
        generation: u64,
        scrolled_lines: u64,
        history_lines: u16,
        size: Size,
    ) -> Option<TerminalSelection> {
        if !self.valid() || self.generation != generation {
            return None;
        }
        let history = u64::from(history_lines);
        let first = scrolled_lines.checked_sub(history)?;
        let limit = scrolled_lines.checked_add(u64::from(size.rows))?;
        if self.start.line.max(self.end.line) < first {
            return None;
        }
        let resolve = |mut point: TerminalAbsolutePoint| {
            if point.line < first {
                point.line = first;
                if self.kind != TerminalSelectionKind::Block {
                    point.col = 0;
                }
            }
            if !(first..limit).contains(&point.line) || point.col >= size.cols {
                return None;
            }
            Some(TerminalTextPoint {
                line: i16::try_from(point.line - first).ok()? - i16::try_from(history).ok()?,
                col: point.col,
            })
        };
        Some(TerminalSelection {
            start: resolve(self.start)?,
            end: resolve(self.end)?,
            kind: self.kind,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TerminalTextTarget {
    Observed {
        cursor: Cursor,
        selection: TerminalSelection,
    },
    Anchored {
        epoch: cate_model::EpochId,
        terminal: u64,
        selection: TerminalAnchoredSelection,
    },
}

impl TerminalTextTarget {
    pub fn epoch(&self) -> &cate_model::EpochId {
        match self {
            Self::Observed { cursor, .. } => &cursor.epoch,
            Self::Anchored { epoch, .. } => epoch,
        }
    }

    pub fn terminal(&self) -> u64 {
        match self {
            Self::Observed { cursor, .. } => cursor.terminal,
            Self::Anchored { terminal, .. } => *terminal,
        }
    }

    fn valid(&self) -> bool {
        self.terminal() != 0
            && match self {
                Self::Observed { cursor, selection } => {
                    cursor.viewport <= MAX_HISTORY_OFFSET && selection.valid()
                }
                Self::Anchored { selection, .. } => selection.valid(),
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalTextRequest {
    pub read: u64,
    pub target: TerminalTextTarget,
}
impl TerminalTextRequest {
    pub fn valid(&self) -> bool {
        self.read != 0 && self.target.valid()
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
