use crate::TerminalTextIssue;
use cate_protocol::{
    terminal_rpc::{TerminalSelection, TerminalSelectionKind, TerminalTextPoint},
    terminal_screen::{Cursor, Frame, Size},
};
/// An explicit observed cell, independent of physical pointer/clipboard APIs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSelectionAnchor {
    cursor: Cursor,
    size: Size,
    point: TerminalTextPoint,
}
impl TerminalSelectionAnchor {
    pub fn observe(
        frame: &Frame,
        observed: &Cursor,
        row: u16,
        col: u16,
    ) -> Result<Self, TerminalTextIssue> {
        if !frame.valid()
            || &frame.cursor != observed
            || row >= frame.size.rows
            || col >= frame.size.cols
        {
            return Err(TerminalTextIssue::InvalidRequest);
        }
        Ok(Self {
            cursor: observed.clone(),
            size: frame.size,
            point: TerminalTextPoint {
                line: (i32::from(row) - i32::from(observed.viewport)) as i16,
                col,
            },
        })
    }

    /// Observe another cell in the already validated viewport of this anchor.
    pub fn at_cell(&self, row: u16, col: u16) -> Result<Self, TerminalTextIssue> {
        if row >= self.size.rows || col >= self.size.cols {
            return Err(TerminalTextIssue::InvalidRequest);
        }
        Ok(Self {
            cursor: self.cursor.clone(),
            size: self.size,
            point: TerminalTextPoint {
                line: (i32::from(row) - i32::from(self.cursor.viewport)) as i16,
                col,
            },
        })
    }
    pub fn select_to(
        &self,
        end: &Self,
        kind: TerminalSelectionKind,
    ) -> Result<(Cursor, TerminalSelection), TerminalTextIssue> {
        if self.cursor.epoch != end.cursor.epoch
            || self.cursor.terminal != end.cursor.terminal
            || self.cursor.revision != end.cursor.revision
        {
            return Err(TerminalTextIssue::InvalidRequest);
        }
        Ok((
            self.cursor.clone(),
            TerminalSelection {
                start: self.point,
                end: end.point,
                kind,
            },
        ))
    }
}
