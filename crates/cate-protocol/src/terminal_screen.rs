//! Pure bounded screen records shared by screen feeds.
use cate_model::EpochId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
mod binary;
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScreenEncoding {
    #[default]
    Json,
    Binary,
}
impl ScreenEncoding {
    pub fn encode(self, packet: &Packet) -> Result<Vec<u8>, ScreenError> {
        match self {
            Self::Json => packet.encode(),
            Self::Binary => packet.encode_binary(),
        }
    }
    pub fn decode(self, bytes: &[u8]) -> Result<Packet, ScreenError> {
        match self {
            Self::Json => Packet::decode(bytes),
            Self::Binary => Packet::decode_binary(bytes),
        }
    }
}
pub const FORMAT: u16 = 4;
/// The most history the `terminalScrollback` setting allows. A full one takes
/// 20 MiB in the runtime at 80 columns and 51 MiB at 200.
pub const MAX_HISTORY_OFFSET: u16 = 10_000;
/// One run of equal cells covers any screen.
pub const MAX_CELLS: usize = u16::MAX as usize;
pub const MAX_PACKET_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINKS: usize = 256;
pub const CELL_FLAGS: u16 = 0x7fff;
pub const MODE_FLAGS: u32 = 0xffffff;
/// Stable format-2 cell attribute bits, independent of parser representation.
pub mod attributes {
    pub const INVERSE: u16 = 1 << 0;
    pub const BOLD: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const WRAPLINE: u16 = 1 << 4;
    pub const WIDE_CHAR: u16 = 1 << 5;
    pub const WIDE_CHAR_SPACER: u16 = 1 << 6;
    pub const DIM: u16 = 1 << 7;
    pub const HIDDEN: u16 = 1 << 8;
    pub const STRIKEOUT: u16 = 1 << 9;
    pub const LEADING_WIDE_CHAR_SPACER: u16 = 1 << 10;
    pub const DOUBLE_UNDERLINE: u16 = 1 << 11;
    pub const UNDERCURL: u16 = 1 << 12;
    pub const DOTTED_UNDERLINE: u16 = 1 << 13;
    pub const DASHED_UNDERLINE: u16 = 1 << 14;
}
/// Stable terminal mode bits. Unknown bits are refused.
pub mod modes {
    pub const SHOW_CURSOR: u32 = 1 << 0;
    pub const APP_CURSOR: u32 = 1 << 1;
    pub const APP_KEYPAD: u32 = 1 << 2;
    pub const MOUSE_REPORT_CLICK: u32 = 1 << 3;
    pub const BRACKETED_PASTE: u32 = 1 << 4;
    pub const SGR_MOUSE: u32 = 1 << 5;
    pub const MOUSE_MOTION: u32 = 1 << 6;
    pub const LINE_WRAP: u32 = 1 << 7;
    pub const LINE_FEED_NEW_LINE: u32 = 1 << 8;
    pub const ORIGIN: u32 = 1 << 9;
    pub const INSERT: u32 = 1 << 10;
    pub const FOCUS_IN_OUT: u32 = 1 << 11;
    pub const ALT_SCREEN: u32 = 1 << 12;
    pub const MOUSE_DRAG: u32 = 1 << 13;
    pub const UTF8_MOUSE: u32 = 1 << 14;
    pub const ALTERNATE_SCROLL: u32 = 1 << 15;
    pub const VI: u32 = 1 << 16;
    pub const URGENCY_HINTS: u32 = 1 << 17;
    pub const DISAMBIGUATE_ESC_CODES: u32 = 1 << 18;
    pub const REPORT_EVENT_TYPES: u32 = 1 << 19;
    pub const REPORT_ALTERNATE_KEYS: u32 = 1 << 20;
    pub const REPORT_ALL_KEYS_AS_ESC: u32 = 1 << 21;
    pub const REPORT_ASSOCIATED_TEXT: u32 = 1 << 22;
    pub const MOUSE_X10: u32 = 1 << 23;
    pub const MOUSE_TRACKING: u32 = MOUSE_X10 | MOUSE_REPORT_CLICK | MOUSE_DRAG | MOUSE_MOTION;
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub epoch: EpochId,
    pub terminal: u64,
    pub revision: u64,
    pub viewport: u16,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub rows: u16,
    pub cols: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}
impl Size {
    pub fn cells(self) -> Option<usize> {
        let n = usize::from(self.rows) * usize::from(self.cols);
        (self.rows > 0 && self.cols > 0 && self.rows <= 256 && self.cols <= 512 && n <= MAX_CELLS)
            .then_some(n)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Color {
    Named(u16),
    Indexed(u8),
    Rgb([u8; 3]),
}
impl Color {
    fn valid(self) -> bool {
        !matches!(self,Self::Named(n) if n>268)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub text: String,
    pub foreground: Color,
    pub background: Color,
    pub underline: Option<Color>,
    pub flags: u16,
    pub link: Option<u16>,
}
impl Default for Cell {
    fn default() -> Self {
        Self {
            text: " ".into(),
            foreground: Color::Named(256),
            background: Color::Named(257),
            underline: None,
            flags: 0,
            link: None,
        }
    }
}
impl Cell {
    pub fn valid(&self, links: usize) -> bool {
        !self.text.is_empty()
            && self.text.len() <= 260
            && self.text.chars().count() <= 65
            && !self.text.chars().any(|c| c.is_control() && c != '\t')
            && self.foreground.valid()
            && self.background.valid()
            && self.underline.is_none_or(Color::valid)
            && self.flags & !CELL_FLAGS == 0
            && self.link.is_none_or(|id| usize::from(id) < links)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub id: String,
    pub uri: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shape {
    Block,
    Underline,
    Beam,
    HollowBlock,
    Hidden,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caret {
    pub row: u16,
    pub col: u16,
    pub shape: Shape,
    pub blinking: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub caret: Caret,
    pub modes: u32,
    pub palette: Vec<[u8; 3]>,
    pub links: Vec<Link>,
    pub title: String,
    pub history_lines: u16,
    pub scrolled_lines: u64,
    pub selection_generation: u64,
    pub blocked: bool,
    pub clipboard_requests_denied: u64,
}
impl Metadata {
    pub fn valid(&self, size: Size) -> bool {
        self.caret.row < size.rows
            && self.caret.col < size.cols
            && self.modes & !MODE_FLAGS == 0
            && self.palette.len() == 269
            && self.links.len() <= MAX_LINKS
            && self.links.iter().all(|l| {
                l.id.len() <= 256
                    && l.uri.len() <= 4096
                    && !l.id.chars().any(char::is_control)
                    && !l.uri.chars().any(char::is_control)
            })
            && self
                .links
                .iter()
                .map(|l| (&l.id, &l.uri))
                .collect::<BTreeSet<_>>()
                .len()
                == self.links.len()
            && self.title.len() <= 4096
            && !self.title.chars().any(char::is_control)
            && self.history_lines <= MAX_HISTORY_OFFSET
            && u64::from(self.history_lines) <= self.scrolled_lines
            && self
                .scrolled_lines
                .checked_add(u64::from(size.rows))
                .is_some()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub count: u16,
    pub cell: Cell,
}
pub fn compress(cells: &[Cell]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for cell in cells {
        if let Some(last) = runs.last_mut()
            && last.cell == *cell
            && last.count < u16::MAX
        {
            last.count += 1;
        } else {
            runs.push(Run {
                count: 1,
                cell: cell.clone(),
            });
        }
    }
    runs
}
fn run_length(runs: &[Run], limit: usize, links: usize) -> Option<usize> {
    if limit > MAX_CELLS || runs.len() > limit {
        return None;
    }
    let mut count = 0usize;
    let mut previous = None;
    for run in runs {
        if run.count == 0 || !run.cell.valid(links) || previous == Some(&run.cell) {
            return None;
        }
        count = count.checked_add(usize::from(run.count))?;
        if count > limit {
            return None;
        }
        previous = Some(&run.cell);
    }
    Some(count)
}
pub fn expand(runs: &[Run], limit: usize, links: usize) -> Option<Vec<Cell>> {
    let count = run_length(runs, limit, links)?;
    let mut cells = Vec::with_capacity(count);
    for run in runs {
        cells.resize(cells.len() + usize::from(run.count), run.cell.clone());
    }
    Some(cells)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub format: u16,
    pub cursor: Cursor,
    pub size: Size,
    pub metadata: Metadata,
    pub cells: Vec<Run>,
}
impl Snapshot {
    pub fn valid(&self) -> bool {
        self.format == FORMAT
            && self.cursor.terminal != 0
            && self.cursor.viewport <= self.metadata.history_lines
            && self.size.cells().is_some_and(|n| {
                self.metadata.valid(self.size)
                    && run_length(&self.cells, n, self.metadata.links.len()) == Some(n)
            })
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caret: Option<Caret>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette: Option<Vec<[u8; 3]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<Link>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_lines: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrolled_lines: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clipboard_requests_denied: Option<u64>,
}
impl MetadataPatch {
    pub fn between(old: &Metadata, new: &Metadata) -> Self {
        Self {
            caret: (old.caret != new.caret).then_some(new.caret),
            modes: (old.modes != new.modes).then_some(new.modes),
            palette: (old.palette != new.palette).then(|| new.palette.clone()),
            links: (old.links != new.links).then(|| new.links.clone()),
            title: (old.title != new.title).then(|| new.title.clone()),
            history_lines: (old.history_lines != new.history_lines).then_some(new.history_lines),
            scrolled_lines: (old.scrolled_lines != new.scrolled_lines)
                .then_some(new.scrolled_lines),
            selection_generation: (old.selection_generation != new.selection_generation)
                .then_some(new.selection_generation),
            blocked: (old.blocked != new.blocked).then_some(new.blocked),
            clipboard_requests_denied: (old.clipboard_requests_denied
                != new.clipboard_requests_denied)
                .then_some(new.clipboard_requests_denied),
        }
    }
    pub fn apply(&self, m: &mut Metadata) {
        if let Some(v) = self.caret {
            m.caret = v;
        }
        if let Some(v) = self.modes {
            m.modes = v;
        }
        if let Some(v) = &self.palette {
            m.palette = v.clone();
        }
        if let Some(v) = &self.links {
            m.links = v.clone();
        }
        if let Some(v) = &self.title {
            m.title = v.clone();
        }
        if let Some(v) = self.history_lines {
            m.history_lines = v;
        }
        if let Some(v) = self.scrolled_lines {
            m.scrolled_lines = v;
        }
        if let Some(v) = self.selection_generation {
            m.selection_generation = v;
        }
        if let Some(v) = self.blocked {
            m.blocked = v;
        }
        if let Some(v) = self.clipboard_requests_denied {
            m.clipboard_requests_denied = v;
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub start: u16,
    pub cells: Vec<Run>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delta {
    pub format: u16,
    pub from: Cursor,
    pub to: Cursor,
    /// Positive rows scroll upward, negative downward; exposed cells become default blanks.
    pub scroll: i16,
    pub metadata: MetadataPatch,
    pub patches: Vec<Patch>,
}
impl Delta {
    pub fn valid_header(&self) -> bool {
        let mut end = 0usize;
        let links = self.metadata.links.as_ref().map_or(MAX_LINKS, Vec::len);
        let patches_valid = self.patches.iter().all(|patch| {
            let start = usize::from(patch.start);
            if start < end || start >= MAX_CELLS {
                return false;
            }
            let Some(count) = run_length(&patch.cells, MAX_CELLS - start, links) else {
                return false;
            };
            if count == 0 {
                return false;
            }
            end = start + count;
            true
        });
        let m = &self.metadata;
        self.format == FORMAT
            && self.from.terminal != 0
            && self.from.terminal == self.to.terminal
            && self.from.epoch == self.to.epoch
            && self.from.viewport <= MAX_HISTORY_OFFSET
            && self.to.viewport <= MAX_HISTORY_OFFSET
            && self.to.revision > self.from.revision
            && self.patches.len() <= MAX_CELLS
            && self.scroll.unsigned_abs() < 256
            && patches_valid
            && m.caret.is_none_or(|c| c.row < 256 && c.col < 512)
            && m.modes.is_none_or(|v| v & !MODE_FLAGS == 0)
            && m.palette.as_ref().is_none_or(|v| v.len() == 269)
            && m.links.as_ref().is_none_or(|links| {
                links.len() <= MAX_LINKS
                    && links.iter().all(|l| {
                        l.id.len() <= 256
                            && l.uri.len() <= 4096
                            && !l.id.chars().any(char::is_control)
                            && !l.uri.chars().any(char::is_control)
                    })
                    && links
                        .iter()
                        .map(|l| (&l.id, &l.uri))
                        .collect::<BTreeSet<_>>()
                        .len()
                        == links.len()
            })
            && m.title
                .as_ref()
                .is_none_or(|v| v.len() <= 4096 && !v.chars().any(char::is_control))
            && m.history_lines.is_none_or(|n| n <= MAX_HISTORY_OFFSET)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Packet {
    Snapshot(Snapshot),
    Delta(Delta),
}
impl Packet {
    pub fn encode_binary(&self) -> Result<Vec<u8>, ScreenError> {
        binary::encode(self)
    }
    pub fn decode_binary(bytes: &[u8]) -> Result<Self, ScreenError> {
        binary::decode(bytes)
    }
    pub fn encode(&self) -> Result<Vec<u8>, ScreenError> {
        if !match self {
            Self::Snapshot(s) => s.valid(),
            Self::Delta(d) => d.valid_header(),
        } {
            return Err(ScreenError::Invalid);
        }
        let bytes = serde_json::to_vec(self).map_err(|_| ScreenError::Invalid)?;
        if bytes.len() > MAX_PACKET_BYTES {
            return Err(ScreenError::Limit);
        }
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, ScreenError> {
        if bytes.len() > MAX_PACKET_BYTES {
            return Err(ScreenError::Limit);
        }
        let packet: Self = crate::decode_json(bytes).map_err(|_| ScreenError::Invalid)?;
        if match &packet {
            Self::Snapshot(s) => s.valid(),
            Self::Delta(d) => d.valid_header(),
        } {
            Ok(packet)
        } else {
            Err(ScreenError::Invalid)
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenError {
    Invalid,
    Limit,
    BaseMismatch,
    Conflict,
    Exhausted,
}
impl std::fmt::Display for ScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ScreenError {}
/// Bounded expanded grid used for atomic validation and client rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub cursor: Cursor,
    pub size: Size,
    pub metadata: Metadata,
    pub cells: Vec<Cell>,
}
impl Frame {
    pub fn from_snapshot(snapshot: Snapshot) -> Result<Self, ScreenError> {
        if !snapshot.valid() {
            return Err(ScreenError::Invalid);
        }
        let cells = expand(&snapshot.cells, MAX_CELLS, snapshot.metadata.links.len())
            .ok_or(ScreenError::Invalid)?;
        Ok(Self {
            cursor: snapshot.cursor,
            size: snapshot.size,
            metadata: snapshot.metadata,
            cells,
        })
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            format: FORMAT,
            cursor: self.cursor.clone(),
            size: self.size,
            metadata: self.metadata.clone(),
            cells: compress(&self.cells),
        }
    }
    pub fn valid(&self) -> bool {
        self.cursor.terminal != 0
            && self.cursor.viewport <= self.metadata.history_lines
            && self.size.cells() == Some(self.cells.len())
            && self.metadata.valid(self.size)
            && self
                .cells
                .iter()
                .all(|c| c.valid(self.metadata.links.len()))
    }
    pub fn apply(&self, delta: &Delta) -> Result<Self, ScreenError> {
        if !delta.valid_header() || !self.valid() {
            return Err(ScreenError::Invalid);
        }
        if delta.from != self.cursor {
            return Err(ScreenError::BaseMismatch);
        }
        let mut next = self.clone();
        delta.metadata.apply(&mut next.metadata);
        if !next.metadata.valid(next.size)
            || next.metadata.clipboard_requests_denied < self.metadata.clipboard_requests_denied
            || next.metadata.scrolled_lines < self.metadata.scrolled_lines
            || next.metadata.selection_generation < self.metadata.selection_generation
            || (self.metadata.blocked && !next.metadata.blocked)
        {
            return Err(ScreenError::Invalid);
        }
        next.scroll(delta.scroll)?;
        let mut end = 0;
        for patch in &delta.patches {
            let start = usize::from(patch.start);
            if start < end {
                return Err(ScreenError::Invalid);
            }
            let cells = expand(&patch.cells, MAX_CELLS, next.metadata.links.len())
                .ok_or(ScreenError::Invalid)?;
            if cells.is_empty() {
                return Err(ScreenError::Invalid);
            }
            end = start.checked_add(cells.len()).ok_or(ScreenError::Invalid)?;
            if end > next.cells.len() {
                return Err(ScreenError::Invalid);
            }
            next.cells[start..end].clone_from_slice(&cells);
        }
        next.cursor = delta.to.clone();
        if !next.valid() {
            return Err(ScreenError::Invalid);
        }
        Ok(next)
    }
    pub fn scroll(&mut self, rows: i16) -> Result<(), ScreenError> {
        if self.size.cells() != Some(self.cells.len()) {
            return Err(ScreenError::Invalid);
        }
        if rows == 0 {
            return Ok(());
        }
        let count = usize::from(rows.unsigned_abs());
        if count >= usize::from(self.size.rows) {
            return Err(ScreenError::Invalid);
        }
        let count = count * usize::from(self.size.cols);
        let len = self.cells.len();
        if rows > 0 {
            self.cells.rotate_left(count);
            self.cells[len - count..].fill(Cell::default());
        } else {
            self.cells.rotate_right(count);
            self.cells[..count].fill(Cell::default());
        }
        Ok(())
    }
}
