mod read;
mod search;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    index::Point,
    term::{ClipboardType, Config, Osc52, RenderableCursor, TermMode, cell::Cell, color},
    vte::ansi::{Handler, NamedPrivateMode, Processor, Rgb},
};
use cate_foundation::NativePtySize;
use std::sync::{Arc, Mutex};

pub const MAX_MANAGED_TERMINALS: usize = cate_protocol::terminal_rpc::MAX_TERMINALS;
pub const MAX_TERMINAL_REPLY_BYTES: usize = 16 * 1024;
/// Combining characters and links of the visible cells, or of the history.
const MAX_CELL_EXTRA_BYTES: usize = 4 * 1024 * 1024;
const MAX_HISTORY_LINES: usize = cate_protocol::terminal_screen::MAX_HISTORY_OFFSET as usize;
pub use cate_protocol::terminal_rpc::LaunchPalette as TerminalPalette;
#[derive(Clone)]
pub struct TerminalOptions {
    pub history_lines: usize,
    pub palette: TerminalPalette,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalScreenError {
    InvalidSize,
    Limit,
    Blocked,
    Exhausted,
}
impl std::fmt::Display for TerminalScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("terminal screen unavailable")
    }
}
impl std::error::Error for TerminalScreenError {}
/// Native composition snapshot, not a wire record. Cells preserve upstream
/// colors, flags, combining marks and shared hyperlink storage without text replay.
pub struct TerminalSnapshot {
    pub revision: u64,
    pub size: NativePtySize,
    pub cells: Vec<Cell>,
    pub cursor: RenderableCursor,
    pub cursor_blinking: bool,
    pub modes: TermMode,
    pub colors: Vec<Option<Rgb>>,
    pub palette: TerminalPalette,
    pub history_lines: usize,
    pub title: String,
    pub clipboard_requests_denied: u64,
    pub blocked: bool,
}
#[derive(Default)]
struct Events {
    pending: Vec<Event>,
    failed: bool,
    clipboard_denied: u64,
    /// The latest OSC 52 clipboard text and how many were stored.
    clipboard: Option<cate_protocol::terminal_rpc::TerminalClipboard>,
}
#[derive(Clone)]
struct Listener(Arc<Mutex<Events>>);
impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut events = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match event {
            // A program may set the clipboard (OSC 52) for clients to copy;
            // reading it back and the selection buffer stay denied.
            Event::ClipboardStore(ClipboardType::Clipboard, text)
                if !text.is_empty()
                    && text.len() <= cate_protocol::terminal_rpc::MAX_CLIPBOARD_BYTES =>
            {
                let sequence = events
                    .clipboard
                    .as_ref()
                    .map_or(1, |clipboard| clipboard.sequence.saturating_add(1));
                events.clipboard =
                    Some(cate_protocol::terminal_rpc::TerminalClipboard { sequence, text });
            }
            Event::ClipboardStore(..) | Event::ClipboardLoad(..) => {
                events.clipboard_denied = events.clipboard_denied.saturating_add(1)
            }
            Event::Title(ref title) if title.len() > 4096 => events.failed = true,
            Event::PtyWrite(ref bytes) if bytes.len() > MAX_TERMINAL_REPLY_BYTES => {
                events.failed = true
            }
            Event::Title(_)
            | Event::ResetTitle
            | Event::PtyWrite(_)
            | Event::ColorRequest(..)
            | Event::TextAreaSizeRequest(_) => {
                if events.pending.len() < 64 {
                    events.pending.push(event);
                } else {
                    events.failed = true;
                }
            }
            _ => {}
        }
    }
}
struct Size {
    rows: usize,
    cols: usize,
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}
#[derive(Clone, Copy)]
pub(crate) struct ScreenRevision {
    pub revision: u64,
    pub exhausted: bool,
}
/// Where one viewer looks: the live screen, or lines of the history that stay
/// in place while output arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollPosition {
    offset: u16,
    /// `scrolled_lines` when the offset was measured.
    measured_at: Option<u64>,
    /// Rows, columns and history lines of the last frame shown there.
    shown: Option<(u16, u16, u16)>,
}
impl ScrollPosition {
    pub(crate) fn new(offset: u16, measured_at: Option<u64>) -> Self {
        Self {
            offset,
            measured_at,
            shown: None,
        }
    }
    /// The offset that shows the same lines now. Dropped lines leave the
    /// oldest retained ones.
    fn offset_now(self, scrolled_lines: u64, size: NativePtySize, history: u16) -> u16 {
        if self.offset == 0 {
            return 0;
        }
        match self.shown {
            // Resizing remaps rows; the distance from the oldest line holds.
            Some((rows, cols, before)) if (rows, cols) != (size.rows, size.cols) => {
                history.saturating_sub(before.saturating_sub(self.offset))
            }
            _ => {
                let moved = self
                    .measured_at
                    .map_or(0, |then| scrolled_lines.saturating_sub(then));
                u16::try_from(u64::from(self.offset).saturating_add(moved)).unwrap_or(u16::MAX)
            }
        }
        .clamp(1, cate_protocol::terminal_screen::MAX_HISTORY_OFFSET)
    }
    /// The position of a viewer that was just shown `frame`.
    pub(crate) fn shown(self, frame: &cate_protocol::terminal_screen::Frame) -> Self {
        use cate_protocol::terminal_screen::modes::ALT_SCREEN;
        let metadata = &frame.metadata;
        if self.offset == 0 {
            self
        } else if metadata.modes & ALT_SCREEN != 0 {
            // The alternate screen hides the history; its own scrolling
            // counts in `scrolled_lines` but leaves that history alone.
            Self {
                measured_at: Some(metadata.scrolled_lines),
                ..self
            }
        } else if frame.cursor.viewport == 0 && self.measured_at.is_none() {
            // Opened before there was any history: still to be found.
            self
        } else if frame.cursor.viewport == 0 {
            // The history was cleared: nothing is left to hold.
            Self::new(0, None)
        } else {
            Self {
                offset: frame.cursor.viewport,
                measured_at: Some(metadata.scrolled_lines),
                shown: Some((frame.size.rows, frame.size.cols, metadata.history_lines)),
            }
        }
    }
}
/// What combining characters and links cost per retained history line, oldest
/// first. Only lines that entered the history since the last look are read.
#[derive(Default)]
struct HistoryExtras {
    lines: std::collections::VecDeque<u32>,
    total: usize,
    scrolled_lines: u64,
    generation: u64,
}
impl HistoryExtras {
    fn push(&mut self, bytes: usize) {
        // One line is below MAX_CELL_EXTRA_BYTES.
        self.lines.push_back(bytes as u32);
        self.total += bytes;
    }
    fn drop_oldest(&mut self) {
        self.total -= self.lines.pop_front().unwrap_or_default() as usize;
    }
}
#[derive(Clone, Copy)]
enum HistoryLimit {
    /// Screens built in tests keep the requested history; workspace
    /// terminals follow the `terminalScrollback` setting.
    #[cfg(test)]
    Explicit,
    Workspace(Option<u16>),
}
pub(crate) struct TerminalScreen {
    changes: tokio::sync::watch::Sender<ScreenRevision>,
    term: Term<Listener>,
    parser: Processor,
    events: Listener,
    options: TerminalOptions,
    history_limit: HistoryLimit,
    effective_history: usize,
    history_extras: HistoryExtras,
    size: NativePtySize,
    revision: u64,
    title: String,
    blocked: bool,
    replies: Vec<u8>,
    reply_offset: usize,
}
impl TerminalScreen {
    pub(crate) fn info(
        &self,
        epoch: cate_model::EpochId,
        terminal: u64,
    ) -> cate_protocol::terminal_rpc::TerminalInfo {
        cate_protocol::terminal_rpc::TerminalInfo {
            cursor: cate_protocol::terminal_screen::Cursor {
                viewport: 0,
                epoch,
                terminal,
                revision: self.revision,
            },
            size: cate_protocol::terminal_screen::Size {
                rows: self.size.rows,
                cols: self.size.cols,
                pixel_width: self.size.pixel_width,
                pixel_height: self.size.pixel_height,
            },
            blocked: self.blocked,
            exit: None,
            foreground: None,
            clipboard: self
                .events
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clipboard
                .clone(),
        }
    }
    pub(crate) fn can_continue(&self, source: &cate_protocol::terminal_screen::Cursor) -> bool {
        !self.blocked
            && source.revision == self.revision
            && usize::from(source.viewport) <= self.term.grid().history_size()
            && self.pending_reply().is_empty()
    }
    pub(crate) fn continuation_size(&self) -> NativePtySize {
        self.size
    }
    pub(crate) fn continuation_options(&self) -> &TerminalOptions {
        &self.options
    }
    pub(crate) fn prepare_shell_continuation(&mut self) {
        use NamedPrivateMode::*;

        self.parser = Processor::new();
        for mode in [
            SwapScreenAndSetRestoreCursor,
            CursorKeys,
            ReportX10MousePress,
            ReportMouseClicks,
            ReportCellMouseMotion,
            ReportAllMouseMotion,
            ReportFocusInOut,
            Utf8Mouse,
            SgrMouse,
            BracketedPaste,
        ] {
            self.term.unset_private_mode(mode.into());
        }
        self.term.unset_keypad_application_mode();
        self.term.set_private_mode(ShowCursor.into());
        self.term.set_private_mode(AlternateScroll.into());
        // Toggling Kitty support clears the stacks of both grids.
        let options = Self::parser_config(self.effective_history);
        self.term.set_options(Config {
            kitty_keyboard: false,
            ..options.clone()
        });
        self.term.set_options(options);
    }
    pub(crate) fn input_ready(&self) -> bool {
        !self.blocked
    }
    pub(crate) fn prompt_input_state(&self) -> (u64, bool) {
        (
            self.revision,
            self.term.mode().contains(TermMode::BRACKETED_PASTE),
        )
    }
    pub(crate) fn cursor_shown(&self) -> bool {
        self.term.mode().contains(TermMode::SHOW_CURSOR)
    }
    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<ScreenRevision> {
        self.changes.subscribe()
    }
    pub(crate) fn finished(&mut self) {
        if let Some(revision) = self.revision.checked_add(1) {
            self.revision = revision;
            self.changes.send_replace(ScreenRevision {
                revision,
                exhausted: false,
            });
        } else {
            self.blocked = true;
            self.changes.send_replace(ScreenRevision {
                revision: self.revision,
                exhausted: true,
            });
        }
    }
    pub(crate) fn selected_text(
        &self,
        request: &cate_protocol::terminal_rpc::TerminalTextRequest,
    ) -> Result<Vec<u8>, cate_protocol::RpcErrorCode> {
        use alacritty_terminal::{
            index::{Column, Direction, Line},
            term::cell::Flags,
        };
        use cate_protocol::{
            RpcErrorCode as E,
            terminal_rpc::{
                MAX_TERMINAL_TEXT_BYTES, TerminalSelectionKind as K, TerminalTextTarget,
            },
        };
        if !request.valid() {
            return Err(E::InvalidRequest);
        }
        let history_lines = self.term.grid().history_size();
        let (selection, viewport) = match &request.target {
            TerminalTextTarget::Observed { cursor, selection } => {
                if cursor.revision != self.revision || usize::from(cursor.viewport) > history_lines
                {
                    return Err(E::Conflict);
                }
                (selection.clone(), cursor.viewport)
            }
            TerminalTextTarget::Anchored { selection, .. } => {
                let (scrolled_lines, generation) = self.term.selection_coordinates();
                if self.blocked {
                    return Err(E::Gone);
                }
                let selection = selection
                    .resolve(
                        generation,
                        scrolled_lines,
                        history_lines as u16,
                        cate_protocol::terminal_screen::Size {
                            rows: self.size.rows,
                            cols: self.size.cols,
                            pixel_width: self.size.pixel_width,
                            pixel_height: self.size.pixel_height,
                        },
                    )
                    .ok_or(E::Gone)?;
                (selection, 0)
            }
        };
        for point in [selection.start, selection.end] {
            if i32::from(point.line) < -(self.term.grid().history_size() as i32)
                || i32::from(point.line) >= i32::from(self.size.rows)
                || point.col >= self.size.cols
            {
                return Err(E::InvalidRequest);
            }
        }
        let point = |p: cate_protocol::terminal_rpc::TerminalTextPoint| {
            Point::new(Line(i32::from(p.line)), Column(usize::from(p.col)))
        };
        let start = selection.start.min(selection.end);
        let end = selection.start.max(selection.end);
        let copy_bounds = |start: Point, end: Point| -> Result<String, E> {
            for p in [start, end] {
                if p.line.0 < -(self.term.grid().history_size() as i32)
                    || p.line.0 >= i32::from(self.size.rows)
                    || p.column.0 >= usize::from(self.size.cols)
                {
                    return Err(E::InvalidRequest);
                }
            }
            if (start.column.0 == 0
                && self.term.grid()[start]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER))
                || self.term.grid()[end]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                return Err(E::InvalidRequest);
            }
            Ok(self.term.bounds_to_string(start, end))
        };
        let text = match selection.kind {
            K::Visible => {
                let top = -(viewport as i16);
                let bottom = top + self.size.rows as i16 - 1;
                if self.blocked {
                    return Err(E::Gone);
                }
                if start.line != top
                    || start.col != 0
                    || end.line != bottom
                    || end.col != self.size.cols - 1
                {
                    return Err(E::InvalidRequest);
                }
                self.term
                    .visible_rows_to_string(Line(i32::from(top)), Line(i32::from(bottom)))
            }
            K::Linear => copy_bounds(
                self.term.expand_wide(point(start), Direction::Left),
                self.term.expand_wide(point(end), Direction::Right),
            )?,
            K::Lines => {
                let start = self.term.line_search_left(point(start));
                let end = self
                    .term
                    .expand_wide(self.term.line_search_right(point(end)), Direction::Right);
                let mut text = copy_bounds(start, end)?;
                text.push('\n');
                text
            }
            K::Block => {
                let left = selection.start.col.min(selection.end.col);
                let right = selection.start.col.max(selection.end.col);
                let mut text = String::new();
                for row in start.line..=end.line {
                    if row != start.line {
                        text.push('\n');
                    }
                    // A leading wrap pad is not a glyph in this rectangle.
                    // Passing it as an inclusive end would read an adjacent row.
                    let right = if self.term.grid()
                        [Point::new(Line(i32::from(row)), Column(usize::from(right)))]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        right.checked_sub(1)
                    } else {
                        Some(right)
                    };
                    if let Some(right) = right.filter(|right| *right >= left) {
                        let row = copy_bounds(
                            Point::new(Line(i32::from(row)), Column(usize::from(left))),
                            Point::new(Line(i32::from(row)), Column(usize::from(right))),
                        )?;
                        text.push_str(row.trim_end());
                    }
                    if text.len() > MAX_TERMINAL_TEXT_BYTES as usize {
                        return Err(E::ResourceExhausted);
                    }
                }
                text
            }
        };
        if text.len() > MAX_TERMINAL_TEXT_BYTES as usize {
            return Err(E::ResourceExhausted);
        }
        Ok(text.into_bytes())
    }
    pub(crate) fn frame(
        &self,
        epoch: cate_model::EpochId,
        terminal: u64,
    ) -> Result<cate_protocol::terminal_screen::Frame, cate_protocol::terminal_screen::ScreenError>
    {
        self.frame_at(epoch, terminal, 0)
    }
    /// The frame a viewer at `position` sees now.
    pub(crate) fn frame_for(
        &self,
        epoch: cate_model::EpochId,
        terminal: u64,
        position: ScrollPosition,
    ) -> Result<cate_protocol::terminal_screen::Frame, cate_protocol::terminal_screen::ScreenError>
    {
        let history = self.term.grid().history_size() as u16;
        let (scrolled_lines, _) = self.term.selection_coordinates();
        let offset = position.offset_now(scrolled_lines, self.size, history);
        self.frame_at(epoch, terminal, offset)
    }
    pub(crate) fn frame_at(
        &self,
        epoch: cate_model::EpochId,
        terminal: u64,
        requested_offset: u16,
    ) -> Result<cate_protocol::terminal_screen::Frame, cate_protocol::terminal_screen::ScreenError>
    {
        use alacritty_terminal::{
            term::cell::Hyperlink,
            vte::ansi::{Color, CursorShape},
        };
        use cate_protocol::terminal_screen as wire;
        use std::collections::HashMap;
        if self.changes.borrow().exhausted {
            return Err(wire::ScreenError::Exhausted);
        }
        if requested_offset > cate_protocol::terminal_screen::MAX_HISTORY_OFFSET {
            return Err(wire::ScreenError::Invalid);
        }
        let offset = requested_offset.min(self.term.grid().history_size() as u16);
        let native = self.snapshot_at(offset);
        let flags = |flags: alacritty_terminal::term::cell::Flags| {
            use alacritty_terminal::term::cell::Flags as N;
            [
                (N::INVERSE, wire::attributes::INVERSE),
                (N::BOLD, wire::attributes::BOLD),
                (N::ITALIC, wire::attributes::ITALIC),
                (N::UNDERLINE, wire::attributes::UNDERLINE),
                (N::WRAPLINE, wire::attributes::WRAPLINE),
                (N::WIDE_CHAR, wire::attributes::WIDE_CHAR),
                (N::WIDE_CHAR_SPACER, wire::attributes::WIDE_CHAR_SPACER),
                (N::DIM, wire::attributes::DIM),
                (N::HIDDEN, wire::attributes::HIDDEN),
                (N::STRIKEOUT, wire::attributes::STRIKEOUT),
                (
                    N::LEADING_WIDE_CHAR_SPACER,
                    wire::attributes::LEADING_WIDE_CHAR_SPACER,
                ),
                (N::DOUBLE_UNDERLINE, wire::attributes::DOUBLE_UNDERLINE),
                (N::UNDERCURL, wire::attributes::UNDERCURL),
                (N::DOTTED_UNDERLINE, wire::attributes::DOTTED_UNDERLINE),
                (N::DASHED_UNDERLINE, wire::attributes::DASHED_UNDERLINE),
            ]
            .into_iter()
            .filter(|(native, _)| flags.contains(*native))
            .fold(0, |all, (_, bit)| all | bit)
        };
        let mut mode_bits = [
            (TermMode::SHOW_CURSOR, wire::modes::SHOW_CURSOR),
            (TermMode::APP_CURSOR, wire::modes::APP_CURSOR),
            (TermMode::APP_KEYPAD, wire::modes::APP_KEYPAD),
            (
                TermMode::MOUSE_REPORT_CLICK,
                wire::modes::MOUSE_REPORT_CLICK,
            ),
            (TermMode::BRACKETED_PASTE, wire::modes::BRACKETED_PASTE),
            (TermMode::SGR_MOUSE, wire::modes::SGR_MOUSE),
            (TermMode::MOUSE_MOTION, wire::modes::MOUSE_MOTION),
            (TermMode::LINE_WRAP, wire::modes::LINE_WRAP),
            (
                TermMode::LINE_FEED_NEW_LINE,
                wire::modes::LINE_FEED_NEW_LINE,
            ),
            (TermMode::ORIGIN, wire::modes::ORIGIN),
            (TermMode::INSERT, wire::modes::INSERT),
            (TermMode::FOCUS_IN_OUT, wire::modes::FOCUS_IN_OUT),
            (TermMode::ALT_SCREEN, wire::modes::ALT_SCREEN),
            (TermMode::MOUSE_DRAG, wire::modes::MOUSE_DRAG),
            (TermMode::UTF8_MOUSE, wire::modes::UTF8_MOUSE),
            (TermMode::ALTERNATE_SCROLL, wire::modes::ALTERNATE_SCROLL),
            (TermMode::VI, wire::modes::VI),
            (TermMode::URGENCY_HINTS, wire::modes::URGENCY_HINTS),
            (
                TermMode::DISAMBIGUATE_ESC_CODES,
                wire::modes::DISAMBIGUATE_ESC_CODES,
            ),
            (
                TermMode::REPORT_EVENT_TYPES,
                wire::modes::REPORT_EVENT_TYPES,
            ),
            (
                TermMode::REPORT_ALTERNATE_KEYS,
                wire::modes::REPORT_ALTERNATE_KEYS,
            ),
            (
                TermMode::REPORT_ALL_KEYS_AS_ESC,
                wire::modes::REPORT_ALL_KEYS_AS_ESC,
            ),
            (
                TermMode::REPORT_ASSOCIATED_TEXT,
                wire::modes::REPORT_ASSOCIATED_TEXT,
            ),
        ]
        .into_iter()
        .filter(|(mode, _)| native.modes.contains(*mode))
        .fold(0, |all, (_, bit)| all | bit);

        let convert = |color: Color| match color {
            Color::Named(name) => wire::Color::Named(name as u16),
            Color::Indexed(index) => wire::Color::Indexed(index),
            Color::Spec(rgb) => wire::Color::Rgb([rgb.r, rgb.g, rgb.b]),
        };
        let mut links = Vec::new();
        let mut indices: HashMap<Hyperlink, u16> = HashMap::new();
        let mut cells = Vec::with_capacity(native.cells.len());
        for cell in &native.cells {
            let link = if let Some(link) = cell.hyperlink() {
                if let Some(index) = indices.get(&link) {
                    Some(*index)
                } else {
                    if links.len() >= wire::MAX_LINKS {
                        return Err(wire::ScreenError::Limit);
                    }
                    let index = links.len() as u16;
                    links.push(wire::Link {
                        id: link.id().to_owned(),
                        uri: link.uri().to_owned(),
                    });
                    indices.insert(link, index);
                    Some(index)
                }
            } else {
                None
            };
            let mut text = cell.c.to_string();
            text.extend(cell.zerowidth().unwrap_or_default());
            cells.push(wire::Cell {
                text,
                foreground: convert(cell.fg),
                background: convert(cell.bg),
                underline: cell.underline_color().map(convert),
                flags: flags(cell.flags),
                link,
            });
        }
        let point = native.cursor.point;
        let row = u16::try_from(point.line.0).map_err(|_| wire::ScreenError::Invalid)?;
        let col = u16::try_from(point.column.0).map_err(|_| wire::ScreenError::Invalid)?;
        let shape = match native.cursor.shape {
            CursorShape::Block => wire::Shape::Block,
            CursorShape::Underline => wire::Shape::Underline,
            CursorShape::Beam => wire::Shape::Beam,
            CursorShape::HollowBlock => wire::Shape::HollowBlock,
            CursorShape::Hidden => wire::Shape::Hidden,
        };
        if native.modes.contains(TermMode::MOUSE_X10)
            && !native.modes.intersects(TermMode::MOUSE_MODE)
        {
            mode_bits |= wire::modes::MOUSE_X10;
        }
        let (scrolled_lines, selection_generation) = self.term.selection_coordinates();
        let frame = wire::Frame {
            cursor: wire::Cursor {
                viewport: offset,
                epoch,
                terminal,
                revision: native.revision,
            },
            size: wire::Size {
                rows: native.size.rows,
                cols: native.size.cols,
                pixel_width: native.size.pixel_width,
                pixel_height: native.size.pixel_height,
            },
            metadata: wire::Metadata {
                caret: wire::Caret {
                    row,
                    col,
                    shape,
                    blinking: native.cursor_blinking,
                },
                modes: mode_bits,
                palette: (0..color::COUNT)
                    .map(|i| {
                        let c = self.color(i);
                        [c.r, c.g, c.b]
                    })
                    .collect(),
                links,
                title: native.title,
                history_lines: u16::try_from(native.history_lines)
                    .map_err(|_| wire::ScreenError::Limit)?,
                scrolled_lines,
                selection_generation,
                blocked: native.blocked,
                clipboard_requests_denied: native.clipboard_requests_denied,
            },
            cells,
        };
        if !frame.valid() {
            return Err(wire::ScreenError::Invalid);
        }
        Ok(frame)
    }
    pub(crate) fn block(&mut self) {
        if !self.blocked {
            let exhausted = self.revision == u64::MAX;
            self.revision = self.revision.saturating_add(1);
            self.changes.send_replace(ScreenRevision {
                revision: self.revision,
                exhausted,
            });
        }
        self.blocked = true;
        self.replies.clear();
        self.reply_offset = 0;
    }
    pub(crate) fn validate(size: NativePtySize, history: usize) -> Result<(), TerminalScreenError> {
        let size = cate_protocol::terminal_screen::Size {
            rows: size.rows,
            cols: size.cols,
            pixel_width: size.pixel_width,
            pixel_height: size.pixel_height,
        };
        if size.cells().is_none() || history > MAX_HISTORY_LINES {
            return Err(TerminalScreenError::InvalidSize);
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn new(
        size: NativePtySize,
        options: TerminalOptions,
    ) -> Result<Self, TerminalScreenError> {
        Self::with_history_limit(size, options, HistoryLimit::Explicit)
    }

    pub(crate) fn new_with_workspace_history(
        size: NativePtySize,
        options: TerminalOptions,
        preference: Option<u16>,
    ) -> Result<Self, TerminalScreenError> {
        Self::with_history_limit(size, options, HistoryLimit::Workspace(preference))
    }

    fn with_history_limit(
        size: NativePtySize,
        options: TerminalOptions,
        history_limit: HistoryLimit,
    ) -> Result<Self, TerminalScreenError> {
        Self::validate(size, options.history_lines)?;
        let effective_history = Self::history_lines(options.history_lines, history_limit);
        let events = Listener(Arc::new(Mutex::new(Events::default())));
        // OSC52 stores are kept for clients to copy and other requests are
        // counted as denied. The listener never touches an OS clipboard.
        let term = Term::new(
            Self::parser_config(effective_history),
            &Size {
                rows: usize::from(size.rows),
                cols: usize::from(size.cols),
            },
            events.clone(),
        );
        Ok(Self {
            changes: tokio::sync::watch::channel(ScreenRevision {
                revision: 0,
                exhausted: false,
            })
            .0,
            term,
            parser: Processor::new(),
            events,
            options,
            history_limit,
            effective_history,
            history_extras: HistoryExtras::default(),
            size,
            revision: 0,
            title: String::new(),
            blocked: false,
            replies: Vec::new(),
            reply_offset: 0,
        })
    }

    fn parser_config(history: usize) -> Config {
        Config {
            scrolling_history: history,
            osc52: Osc52::CopyPaste,
            kitty_keyboard: true,
            ..Config::default()
        }
    }

    /// The history a terminal keeps, at any size.
    fn history_lines(explicit: usize, limit: HistoryLimit) -> usize {
        match limit {
            #[cfg(test)]
            HistoryLimit::Explicit => explicit,
            HistoryLimit::Workspace(preference) => preference
                .map_or(explicit, usize::from)
                .min(MAX_HISTORY_LINES),
        }
    }

    pub(crate) fn set_workspace_history(
        &mut self,
        preference: Option<u16>,
    ) -> Result<(), TerminalScreenError> {
        if self.blocked {
            return Err(TerminalScreenError::Blocked);
        }
        let limit = HistoryLimit::Workspace(preference);
        let history = Self::history_lines(self.options.history_lines, limit);
        self.history_limit = limit;
        if history == self.effective_history {
            return Ok(());
        }
        self.apply_history(history);
        self.finish()
    }

    fn apply_history(&mut self, history: usize) {
        if history != self.effective_history {
            self.term.set_options(Self::parser_config(history));
            self.effective_history = history;
        }
    }

    pub(crate) fn check_resize(&self, size: NativePtySize) -> Result<(), TerminalScreenError> {
        Self::validate(size, self.options.history_lines)
    }
    pub(crate) fn resize(&mut self, size: NativePtySize) -> Result<(), TerminalScreenError> {
        self.check_resize(size)?;
        if self.blocked {
            return Err(TerminalScreenError::Blocked);
        }
        self.term.resize(Size {
            rows: usize::from(size.rows),
            cols: usize::from(size.cols),
        });
        self.size = size;
        self.finish()
    }
    /// Theme colors for later OSC color queries; program overrides stay.
    pub(crate) fn set_palette(
        &mut self,
        palette: TerminalPalette,
    ) -> Result<(), TerminalScreenError> {
        if self.blocked {
            return Err(TerminalScreenError::Blocked);
        }
        if self.options.palette != palette {
            self.options.palette = palette;
            self.finished();
        }
        Ok(())
    }
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<(), TerminalScreenError> {
        if self.blocked {
            return Err(TerminalScreenError::Blocked);
        }
        if bytes.len() > 16 * 1024 {
            return self.fail(TerminalScreenError::Limit);
        }
        self.parser.advance(&mut self.term, bytes);
        self.finish()
    }
    pub(crate) fn flush_expired(&mut self) -> Result<(), TerminalScreenError> {
        if self.blocked {
            return Err(TerminalScreenError::Blocked);
        }
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|t| t <= std::time::Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
            self.finish()?;
        }
        Ok(())
    }
    pub(crate) fn close_output(&mut self) -> Result<(), TerminalScreenError> {
        if self.blocked {
            return Ok(());
        }
        if self.parser.sync_timeout().sync_timeout().is_some() {
            self.parser.stop_sync(&mut self.term);
            self.finish()?;
        }
        // A closed slave cannot consume generated replies. Preserve the final
        // screen, including a synchronized update which ended with process exit.
        self.replies.clear();
        self.reply_offset = 0;
        Ok(())
    }
    fn fail<T>(&mut self, error: TerminalScreenError) -> Result<T, TerminalScreenError> {
        self.block();
        Err(error)
    }
    fn finish(&mut self) -> Result<(), TerminalScreenError> {
        if self.parser.osc_overflowed() {
            return self.fail(TerminalScreenError::Limit);
        }
        if let Err(error) = self.bound_extras() {
            return self.fail(error);
        }
        let (pending, failed) = {
            let mut e = self.events.0.lock().unwrap_or_else(|p| p.into_inner());
            (std::mem::take(&mut e.pending), e.failed)
        };
        if failed {
            return self.fail(TerminalScreenError::Limit);
        }
        for event in pending {
            let reply = match event {
                Event::Title(title) => {
                    self.title = title;
                    continue;
                }
                Event::ResetTitle => {
                    self.title.clear();
                    continue;
                }
                Event::PtyWrite(bytes) => bytes,
                Event::ColorRequest(index, format) => format(self.color(index)),
                Event::TextAreaSizeRequest(format) => format(WindowSize {
                    num_lines: self.size.rows,
                    num_cols: self.size.cols,
                    cell_width: self.size.pixel_width / self.size.cols,
                    cell_height: self.size.pixel_height / self.size.rows,
                }),
                _ => continue,
            };
            if self.replies.len() - self.reply_offset + reply.len() > MAX_TERMINAL_REPLY_BYTES {
                return self.fail(TerminalScreenError::Limit);
            }
            if self.reply_offset > 0 {
                self.replies.drain(..self.reply_offset);
                self.reply_offset = 0;
            }
            self.replies.extend(reply.as_bytes());
        }
        self.revision = match self.revision.checked_add(1) {
            Some(next) => next,
            None => return self.fail(TerminalScreenError::Exhausted),
        };
        self.changes.send_replace(ScreenRevision {
            revision: self.revision,
            exhausted: false,
        });
        Ok(())
    }
    /// Bounds zero-width and link storage after each bounded input chunk. The
    /// inactive screen was checked before it became inactive. A history that
    /// holds too much loses its oldest lines.
    fn bound_extras(&mut self) -> Result<(), TerminalScreenError> {
        let mut visible = 0;
        for row in 0..i32::from(self.size.rows) {
            visible += self.line_extra(row)?;
            if visible > MAX_CELL_EXTRA_BYTES {
                return Err(TerminalScreenError::Limit);
            }
        }
        let (scrolled_lines, generation) = self.term.history_coordinates();
        let history = self.term.grid().history_size();
        let mut extras = std::mem::take(&mut self.history_extras);
        let entered = usize::try_from(scrolled_lines - extras.scrolled_lines)
            .unwrap_or(usize::MAX)
            .min(history);
        let entered = if generation == extras.generation && extras.lines.len() + entered >= history
        {
            entered
        } else {
            extras = HistoryExtras::default();
            history
        };
        for line in (1..=entered as i32).rev() {
            extras.push(self.line_extra(-line)?);
        }
        while extras.lines.len() > history {
            extras.drop_oldest();
        }
        (extras.scrolled_lines, extras.generation) = (scrolled_lines, generation);
        if extras.total > MAX_CELL_EXTRA_BYTES {
            while extras.total > MAX_CELL_EXTRA_BYTES {
                extras.drop_oldest();
            }
            for kept in [extras.lines.len(), self.effective_history] {
                self.term.set_options(Self::parser_config(kept));
            }
        }
        self.history_extras = extras;
        Ok(())
    }
    /// Cells next to each other share their link's storage.
    fn line_extra(&self, line: i32) -> Result<usize, TerminalScreenError> {
        let row = &self.term.grid()[alacritty_terminal::index::Line(line)];
        let mut bytes = 0;
        let mut previous = None;
        for cell in row {
            if cell.extra.is_none() {
                previous = None;
                continue;
            }
            let marks = cell.zerowidth().map_or(0, <[char]>::len);
            let link = cell.hyperlink();
            if marks > 64 {
                return Err(TerminalScreenError::Limit);
            }
            bytes += marks * 4;
            if let Some(link) = link
                .as_ref()
                .filter(|link| previous.as_ref() != Some(*link))
            {
                if link.id().len() > 256 || link.uri().len() > 4096 {
                    return Err(TerminalScreenError::Limit);
                }
                bytes += link.id().len() + link.uri().len();
            }
            previous = link;
        }
        Ok(bytes)
    }
    fn color(&self, index: usize) -> Rgb {
        if index < color::COUNT
            && let Some(rgb) = self.term.renderable_content().colors[index]
        {
            return rgb;
        }
        let p = &self.options.palette;
        let [r, g, b] = match index {
            0..16 => p.ansi[index],
            16..232 => {
                let n = index - 16;
                let level = |n: usize| if n == 0 { 0 } else { 55 + n as u8 * 40 };
                [level(n / 36), level((n / 6) % 6), level(n % 6)]
            }
            232..256 => [8 + (index as u8 - 232) * 10; 3],
            256 => p.foreground,
            257 => p.background,
            258 => p.cursor,
            259..267 => {
                let Rgb { r, g, b } = self.color(index - 259);
                [r / 2, g / 2, b / 2]
            }
            267 => return self.color(256),
            268 => {
                let Rgb { r, g, b } = self.color(256);
                [r / 2, g / 2, b / 2]
            }
            _ => p.foreground,
        };
        Rgb { r, g, b }
    }
    pub(crate) fn pending_reply(&self) -> &[u8] {
        &self.replies[self.reply_offset..]
    }
    pub(crate) fn consume_reply(&mut self, count: usize) {
        self.reply_offset += count;
        if self.reply_offset == self.replies.len() {
            self.replies.clear();
            self.reply_offset = 0;
        }
    }
    pub(crate) fn snapshot(&self) -> TerminalSnapshot {
        self.snapshot_at(0)
    }
    fn snapshot_at(&self, offset: u16) -> TerminalSnapshot {
        let render = self.term.renderable_content();
        let cells = if offset == 0 {
            render.display_iter.map(|c| c.cell.clone()).collect()
        } else {
            use alacritty_terminal::index::{Column, Line};
            (0..usize::from(self.size.rows))
                .flat_map(|row| {
                    (0..usize::from(self.size.cols)).map(move |col| {
                        self.term.grid()
                            [Point::new(Line(row as i32 - i32::from(offset)), Column(col))]
                        .clone()
                    })
                })
                .collect()
        };
        let mut modes = render.mode;
        if offset != 0 {
            modes.remove(TermMode::SHOW_CURSOR);
        }
        TerminalSnapshot {
            revision: self.revision,
            size: self.size,
            cells,
            cursor: render.cursor,
            cursor_blinking: self.term.cursor_style().blinking,
            modes,
            colors: (0..color::COUNT).map(|i| render.colors[i]).collect(),
            palette: self.options.palette.clone(),
            history_lines: self.term.grid().history_size(),
            title: self.title.clone(),
            clipboard_requests_denied: self
                .events
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clipboard_denied,
            blocked: self.blocked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(history_lines: usize) -> TerminalOptions {
        TerminalOptions {
            history_lines,
            palette: TerminalPalette {
                ansi: [[10, 20, 30]; 16],
                foreground: [40, 50, 60],
                background: [1, 2, 3],
                cursor: [70, 80, 90],
            },
        }
    }
    fn size() -> NativePtySize {
        NativePtySize {
            rows: 4,
            cols: 20,
            pixel_width: 160,
            pixel_height: 64,
        }
    }
    fn screen() -> TerminalScreen {
        TerminalScreen::new(size(), options(10)).unwrap()
    }
    #[test]
    fn chunk_boundaries_preserve_unicode_attributes_links_modes_and_alternate_screen() {
        let bytes="\x1b[31mA\x1b[0me\u{301}界\x1b]8;id=one;https://example.invalid/\x1b\\L\x1b]8;;\x1b\\\x1b]2;bounded title\x07\x1b[?2004h\x1b[?1049hOTHER\x1b[?1049l".as_bytes();
        let mut expected = screen();
        expected.feed(bytes).unwrap();
        let expected = expected.snapshot();
        assert_eq!(expected.cells[0].c, 'A');
        assert_eq!(expected.cells[1].zerowidth(), Some(&['\u{301}'][..]));
        assert!(
            expected.cells[2]
                .flags
                .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR)
        );
        assert_eq!(
            expected.cells[4].hyperlink().unwrap().uri(),
            "https://example.invalid/"
        );
        assert_eq!(expected.title, "bounded title");
        assert!(expected.modes.contains(TermMode::BRACKETED_PASTE));
        for count in [1, 2, 3, 7, 31] {
            let mut actual = screen();
            for part in bytes.chunks(count) {
                actual.feed(part).unwrap();
            }
            let actual = actual.snapshot();
            assert_eq!(actual.cells, expected.cells);
            assert!(actual.cursor == expected.cursor);
            assert_eq!(actual.modes, expected.modes);
            assert_eq!(actual.title, expected.title);
        }
    }
    #[test]
    fn kitty_negotiation_queries_and_alternate_screen_stacks_are_engine_owned() {
        let mut s = screen();
        s.feed(b"\x1b[>3u\x1b[?u").unwrap();
        assert_eq!(s.pending_reply(), b"\x1b[?3u");
        assert!(
            s.snapshot()
                .modes
                .contains(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES)
        );
        s.consume_reply(s.pending_reply().len());
        s.feed(b"\x1b[?1049h\x1b[>31u\x1b[?u").unwrap();
        assert_eq!(s.pending_reply(), b"\x1b[?31u");
        s.consume_reply(s.pending_reply().len());
        s.feed(b"\x1b[?1049l\x1b[?u").unwrap();
        assert_eq!(s.pending_reply(), b"\x1b[?3u");
        s.consume_reply(s.pending_reply().len());
        s.feed(b"\x1b[<u\x1b[?u").unwrap();
        assert_eq!(s.pending_reply(), b"\x1b[?0u");
        assert!(
            !s.snapshot()
                .modes
                .intersects(TermMode::KITTY_KEYBOARD_PROTOCOL)
        );
    }
    #[test]
    fn mouse_tracking_and_encodings_project_mutually_exclusive_native_modes() {
        use cate_protocol::terminal_screen::modes as m;
        let mut screen = screen();
        let epoch = cate_model::EpochId::new("mouse-mode").unwrap();
        for (bytes, tracking, encoding) in [
            (&b"\x1b[?1000h"[..], m::MOUSE_REPORT_CLICK, 0),
            (&b"\x1b[?1002h\x1b[?1005h"[..], m::MOUSE_DRAG, m::UTF8_MOUSE),
            (
                &b"\x1b[?1003h\x1b[?1006h"[..],
                m::MOUSE_MOTION,
                m::SGR_MOUSE,
            ),
        ] {
            screen.feed(bytes).unwrap();
            let frame = screen.frame(epoch.clone(), 1).unwrap();
            assert_eq!(
                frame.metadata.modes & (m::MOUSE_REPORT_CLICK | m::MOUSE_DRAG | m::MOUSE_MOTION),
                tracking
            );
            assert_eq!(
                frame.metadata.modes & (m::SGR_MOUSE | m::UTF8_MOUSE),
                encoding
            );
        }
        screen.feed(b"\x1b[?1006$p").unwrap();
        assert_eq!(screen.pending_reply(), b"\x1b[?1006;1$y");
        screen.feed(b"\x1b[?1003l\x1b[?1006l").unwrap();
        let frame = screen.frame(epoch, 1).unwrap();
        assert_eq!(
            frame.metadata.modes
                & (m::MOUSE_REPORT_CLICK
                    | m::MOUSE_DRAG
                    | m::MOUSE_MOTION
                    | m::SGR_MOUSE
                    | m::UTF8_MOUSE),
            0
        );
    }

    #[test]
    fn x10_is_used_only_without_another_mouse_tracking_mode() {
        use cate_protocol::terminal_screen::modes as m;
        let mut screen = screen();
        let epoch = cate_model::EpochId::new("x10").unwrap();
        for (command, tracking) in [
            (&b"\x1b[?9h\x1b[?9$p"[..], m::MOUSE_X10),
            (&b"\x1b[?1002h"[..], m::MOUSE_DRAG),
            (&b"\x1b[?1002l"[..], m::MOUSE_X10),
            (&b"\x1b[?9l"[..], 0),
        ] {
            screen.feed(command).unwrap();
            let frame = screen.frame(epoch.clone(), 1).unwrap();
            assert_eq!(frame.metadata.modes & m::MOUSE_TRACKING, tracking);
        }
        assert_eq!(screen.pending_reply(), b"\x1b[?9;1$y");
    }

    #[test]
    fn viewer_attaching_midway_through_mouse_disable_receives_the_mode_change() {
        use cate_client::{
            ScreenProjection, TerminalInputEvent, TerminalMouseAction, TerminalMouseEvent,
            encode_terminal_input,
        };
        use cate_protocol::terminal_screen::{Packet, ScreenEncoding, modes};

        let mut screen = TerminalScreen::new(
            NativePtySize {
                rows: 40,
                cols: 80,
                ..size()
            },
            options(10),
        )
        .unwrap();
        let epoch = cate_model::EpochId::new("split-mouse-disable").unwrap();
        let motion = TerminalMouseEvent {
            row: 36,
            col: 37,
            modifiers: 0,
            action: TerminalMouseAction::Motion { held: None },
        };
        screen.feed(b"\x1b[?1003h").unwrap();
        screen.feed(b"\x1b[?100").unwrap();

        let encoding = ScreenEncoding::Binary;
        let mut publisher = crate::ScreenPublisher::with_encoding(encoding);
        let mut view = ScreenProjection::default();
        let attachment = view.attach(epoch.clone(), 1).unwrap();
        let snapshot = publisher
            .prepare(screen.frame(epoch.clone(), 1).unwrap())
            .unwrap()
            .unwrap();
        assert!(matches!(snapshot, Packet::Snapshot(_)));
        view.install(
            attachment,
            encoding
                .decode(&encoding.encode(snapshot).unwrap())
                .unwrap(),
        )
        .unwrap();
        let attached = view.frame().unwrap();
        assert_ne!(attached.metadata.modes & modes::MOUSE_MOTION, 0);
        assert_eq!(
            encode_terminal_input(attached.metadata.modes, TerminalInputEvent::Mouse(motion))
                .unwrap(),
            b"\x1b[MCFE"
        );
        publisher.acknowledge(&attached.cursor).unwrap();

        screen.feed(b"3l").unwrap();
        let expected = screen.frame(epoch, 1).unwrap();
        let delta = publisher.prepare(expected.clone()).unwrap().unwrap();
        assert!(matches!(delta, Packet::Delta(_)));
        view.install(
            attachment,
            encoding.decode(&encoding.encode(delta).unwrap()).unwrap(),
        )
        .unwrap();
        let updated = view.frame().unwrap();
        assert_eq!(updated, &expected);
        assert_eq!(updated.metadata.modes & modes::MOUSE_MOTION, 0);
        assert!(
            encode_terminal_input(updated.metadata.modes, TerminalInputEvent::Mouse(motion))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn history_projection_reads_bounded_rows_without_changing_live_grid_or_cursor() {
        let mut s = screen();
        for n in 0..15 {
            s.feed(format!("row-{n:02}\r\n").as_bytes()).unwrap();
        }
        let epoch = cate_model::EpochId::new("history").unwrap();
        let live = s.frame(epoch.clone(), 1).unwrap();
        let text = |f: &cate_protocol::terminal_screen::Frame| {
            f.cells.iter().map(|c| c.text.as_str()).collect::<String>()
        };
        assert!(text(&live).starts_with("row-12"));
        let oldest = s.frame_at(epoch.clone(), 1, 4096).unwrap();
        assert_eq!(oldest.cursor.viewport, 10);
        assert!(text(&oldest).starts_with("row-02"));
        assert_eq!(oldest.cursor.revision, live.cursor.revision);
        assert_eq!(
            oldest.metadata.modes & cate_protocol::terminal_screen::modes::SHOW_CURSOR,
            0
        );
        assert_eq!(s.frame(epoch.clone(), 1).unwrap(), live);
        let mut publisher = crate::ScreenPublisher::with_encoding(
            cate_protocol::terminal_screen::ScreenEncoding::Binary,
        );
        publisher.prepare(live.clone()).unwrap();
        publisher.acknowledge(&live.cursor).unwrap();
        assert!(matches!(
            publisher.prepare(oldest.clone()).unwrap(),
            Some(cate_protocol::terminal_screen::Packet::Snapshot(_))
        ));
        assert!(!publisher.acknowledge(&live.cursor).unwrap());
        assert!(publisher.pending().is_some());
        publisher.acknowledge(&oldest.cursor).unwrap();
        assert!(matches!(
            publisher.prepare(live.clone()).unwrap(),
            Some(cate_protocol::terminal_screen::Packet::Snapshot(_))
        ));
        s.feed(b"\x1b[?1049hALT").unwrap();
        let alt = s.frame_at(epoch.clone(), 1, 4096).unwrap();
        assert_eq!(alt.cursor.viewport, 0);
        assert_eq!(alt.metadata.history_lines, 0);
        s.feed(b"\x1b[?1049l").unwrap();
        assert_eq!(s.frame_at(epoch, 1, 4096).unwrap().cells, oldest.cells);
    }
    fn search_request(
        s: &TerminalScreen,
        query: &str,
    ) -> cate_protocol::terminal_rpc::TerminalSearchRequest {
        use cate_protocol::{terminal_rpc::*, terminal_screen::Cursor};
        TerminalSearchRequest {
            search: 1,
            cursor: Cursor {
                epoch: cate_model::EpochId::new("search").unwrap(),
                terminal: 1,
                revision: s.revision,
                viewport: 0,
            },
            query: query.into(),
            case_sensitive: false,
            direction: TerminalSearchDirection::Next,
            origin: None,
        }
    }
    #[test]
    fn retained_search_maps_unicode_wraps_and_directions_without_changing_the_grid() {
        use cate_protocol::terminal_rpc::{TerminalSearchDirection as D, TerminalTextPoint as P};
        let mut narrow = size();
        narrow.cols = 5;
        let mut s = TerminalScreen::new(narrow, options(10)).unwrap();
        s.feed("ab界e\u{301}FG ab界e\u{301}FG".as_bytes()).unwrap();
        let before = s
            .frame(cate_model::EpochId::new("search").unwrap(), 1)
            .unwrap();
        let mut request = search_request(&s, "界e\u{301}FG");
        let first = s.search_text(request.clone()).unwrap();
        let found = first.found.unwrap();
        assert_eq!(found.start, P { line: 0, col: 2 });
        assert!(found.end.line > found.start.line);
        request.origin = Some(found.start);
        let next = s.search_text(request.clone()).unwrap();
        assert!(!next.wrapped);
        assert!(next.found.as_ref().unwrap().start > found.start);
        request.origin = Some(next.found.as_ref().unwrap().start);
        let wrapped = s.search_text(request.clone()).unwrap();
        assert!(wrapped.wrapped);
        assert_eq!(wrapped.found.as_ref().unwrap(), &found);
        request.direction = D::Previous;
        request.origin = Some(found.start);
        let previous = s.search_text(request).unwrap();
        assert!(previous.wrapped);
        assert_eq!(previous.found, next.found);
        assert_eq!(s.frame(before.cursor.epoch.clone(), 1).unwrap(), before);
        let mut s = screen();
        s.feed("İßΣ e\u{301}".as_bytes()).unwrap();
        assert!(
            s.search_text(search_request(&s, "i\u{307}"))
                .unwrap()
                .found
                .is_some()
        );
        assert!(
            s.search_text(search_request(&s, "E\u{301}"))
                .unwrap()
                .found
                .is_some()
        );
        let mut sensitive = search_request(&s, "E\u{301}");
        sensitive.case_sensitive = true;
        assert!(s.search_text(sensitive).unwrap().found.is_none());
    }
    #[test]
    fn retained_search_masks_hidden_cells_and_combining_text_at_their_visible_width() {
        let mut s = screen();
        s.feed("open\x1b[8mK界e\u{301}\x1b[28mclose".as_bytes())
            .unwrap();
        for query in ["K界", "e\u{301}", "\u{301}"] {
            assert!(
                s.search_text(search_request(&s, query))
                    .unwrap()
                    .found
                    .is_none()
            );
        }
        let found = s
            .search_text(search_request(&s, "open    close"))
            .unwrap()
            .found
            .unwrap();
        assert_eq!(found.start.col, 0);
        assert_eq!(found.end.col, 12);
    }
    #[test]
    fn retained_search_handles_overlap_eviction_stale_bounds_and_alternate_screens() {
        use cate_protocol::{
            RpcErrorCode as E,
            terminal_rpc::{TerminalSearchDirection as D, TerminalTextPoint as P},
        };
        let mut s = screen();
        s.feed(b"ababa").unwrap();
        let mut request = search_request(&s, "aba");
        assert_eq!(
            s.search_text(request.clone())
                .unwrap()
                .found
                .unwrap()
                .start
                .col,
            0
        );
        request.origin = Some(P { line: 0, col: 0 });
        assert_eq!(s.search_text(request).unwrap().found.unwrap().start.col, 2);
        let mut literal = screen();
        literal.feed(b"prefix .* suffix").unwrap();
        let found = literal
            .search_text(search_request(&literal, ".*"))
            .unwrap()
            .found
            .unwrap();
        assert_eq!(found.start.col, 7);
        assert_eq!(found.end.col, 8);
        let mut s = screen();
        s.feed(b"abc\r\ndef").unwrap();
        assert!(
            s.search_text(search_request(&s, "cdef"))
                .unwrap()
                .found
                .is_none()
        );
        for n in 0..15 {
            s.feed(format!("row-{n:02}\r\n").as_bytes()).unwrap();
        }
        let mut request = search_request(&s, "row-02");
        assert_eq!(
            s.search_text(request.clone())
                .unwrap()
                .found
                .unwrap()
                .start
                .line,
            -10
        );
        request.origin = Some(P { line: -11, col: 0 });
        assert!(matches!(s.search_text(request), Err(E::InvalidRequest)));
        let stale = search_request(&s, "row-14");
        s.feed(b"\x1b[?1049hALT").unwrap();
        assert!(matches!(s.search_text(stale), Err(E::Conflict)));
        assert!(
            s.search_text(search_request(&s, "row-14"))
                .unwrap()
                .found
                .is_none()
        );
        let mut alt = search_request(&s, "ALT");
        alt.direction = D::Previous;
        assert!(s.search_text(alt).unwrap().found.is_some());
        s.feed(b"\x1b[?1049l").unwrap();
        assert!(
            s.search_text(search_request(&s, "row-00"))
                .unwrap()
                .found
                .is_none()
        );
        for cols in 1..=6 {
            let mut size = size();
            size.cols = cols;
            let mut narrow = TerminalScreen::new(size, options(10)).unwrap();
            narrow.feed("a界e\u{301}FG".as_bytes()).unwrap();
            let result = narrow
                .search_text(search_request(&narrow, "界e\u{301}FG"))
                .unwrap();
            assert!(result.matches(&result.request));
            assert!(result.found.is_some());
        }
    }
    fn text_request(
        s: &TerminalScreen,
        start: (i16, u16),
        end: (i16, u16),
        kind: cate_protocol::terminal_rpc::TerminalSelectionKind,
    ) -> cate_protocol::terminal_rpc::TerminalTextRequest {
        use cate_protocol::{terminal_rpc::*, terminal_screen::Cursor};
        TerminalTextRequest {
            read: 1,
            target: TerminalTextTarget::Observed {
                cursor: Cursor {
                    epoch: cate_model::EpochId::new("copy").unwrap(),
                    terminal: 1,
                    revision: s.revision,
                    viewport: 0,
                },
                selection: TerminalSelection {
                    start: TerminalTextPoint {
                        line: start.0,
                        col: start.1,
                    },
                    end: TerminalTextPoint {
                        line: end.0,
                        col: end.1,
                    },
                    kind,
                },
            },
        }
    }
    #[test]
    fn copied_visible_viewport_masks_concealed_cells_and_keeps_exact_history_bounds() {
        use cate_protocol::{
            RpcErrorCode as E,
            terminal_rpc::{TerminalSelectionKind as K, TerminalTextTarget},
        };
        let mut s = screen();
        s.feed(" A\tB\x1b[8m界e\u{301}\x1b[28mZ\r\nsecond\r\nthird\r\nfourth\r\nlive".as_bytes())
            .unwrap();
        let mut request = text_request(&s, (-1, 0), (2, 19), K::Visible);
        if let TerminalTextTarget::Observed { cursor, .. } = &mut request.target {
            cursor.viewport = 1;
        }
        assert_eq!(
            s.selected_text(&request).unwrap(),
            b" A\tB   Z\nsecond\nthird\nfourth"
        );
        let mut forged = request.clone();
        if let TerminalTextTarget::Observed { selection, .. } = &mut forged.target {
            selection.end.line += 1;
        }
        assert_eq!(s.selected_text(&forged), Err(E::InvalidRequest));
        s.feed(b"!").unwrap();
        assert_eq!(s.selected_text(&request), Err(E::Conflict));
    }

    #[test]
    fn legacy_headless_screen_read_joins_only_soft_wrapped_rows() {
        let mut size = size();
        size.cols = 10;
        size.rows = 5;
        let mut screen = TerminalScreen::new(size, options(100)).unwrap();
        screen.feed(b"abcde fghij klmno\r\nnext\r\n").unwrap();
        assert_eq!(screen.read_text(None).text, "abcde fghij klmno\nnext");
    }

    #[test]
    fn legacy_headless_screen_copy_bounds_the_requested_history() {
        use cate_protocol::terminal_rpc::TerminalSelectionKind as K;
        let mut size = size();
        size.cols = 10;
        size.rows = 2;
        let mut screen = TerminalScreen::new(size, options(100)).unwrap();
        let output = (0..20)
            .map(|index| format!("line{index}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        screen.feed(output.as_bytes()).unwrap();

        let full = text_request(&screen, (-18, 0), (1, 5), K::Linear);
        assert_eq!(
            screen.selected_text(&full).unwrap(),
            output.replace("\r\n", "\n").as_bytes()
        );
        let capped = text_request(&screen, (-3, 0), (1, 5), K::Linear);
        assert_eq!(
            screen.selected_text(&capped).unwrap(),
            b"line15\nline16\nline17\nline18\nline19"
        );
    }

    #[test]
    fn legacy_terminal_links_text_joins_a_wide_glyph_wrapped_before_the_margin() {
        use cate_protocol::terminal_rpc::TerminalSelectionKind as K;
        let mut size = size();
        size.cols = 9;
        let mut screen = TerminalScreen::new(size, options(100)).unwrap();
        let output = "src/a.ts日/b.ts";
        screen.feed(output.as_bytes()).unwrap();
        let request = text_request(&screen, (0, 0), (1, 6), K::Linear);
        assert_eq!(screen.selected_text(&request).unwrap(), output.as_bytes());
    }

    #[test]
    fn copied_text_preserves_wide_combining_tab_wrap_and_selection_shapes() {
        use cate_protocol::terminal_rpc::TerminalSelectionKind as K;
        let mut s = screen();
        s.feed("Ae\u{301}界\tZ".as_bytes()).unwrap();
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 1), (0, 1), K::Linear))
                .unwrap(),
            "e\u{301}".as_bytes()
        );
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 3), (0, 8), K::Linear))
                .unwrap(),
            "界\tZ".as_bytes()
        );
        let mut s = screen();
        s.feed(b"abcd\r\nefgh").unwrap();
        assert_eq!(
            s.selected_text(&text_request(&s, (1, 3), (0, 1), K::Block))
                .unwrap(),
            b"bcd\nfgh"
        );
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 3), (1, 1), K::Lines))
                .unwrap(),
            b"abcd\nefgh\n"
        );
        let mut small = size();
        small.cols = 5;
        let mut s = TerminalScreen::new(small, options(10)).unwrap();
        s.feed(b"abcdeFG").unwrap();
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 0), (1, 1), K::Linear))
                .unwrap(),
            b"abcdeFG"
        );
        assert_eq!(
            s.selected_text(&text_request(&s, (1, 1), (0, 0), K::Linear))
                .unwrap(),
            b"abcdeFG"
        );
    }
    #[test]
    fn copied_wrapped_wide_padding_never_reads_outside_selected_rows() {
        use cate_protocol::terminal_rpc::TerminalSelectionKind as K;
        let mut small = size();
        small.cols = 5;
        let mut s = TerminalScreen::new(small, options(10)).unwrap();
        s.feed("abcd界FG".as_bytes()).unwrap();
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 4), (0, 4), K::Linear))
                .unwrap(),
            "界".as_bytes()
        );
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 0), (0, 4), K::Lines))
                .unwrap(),
            "abcd界FG\n".as_bytes()
        );
        assert_eq!(
            s.selected_text(&text_request(&s, (0, 4), (1, 4), K::Block))
                .unwrap(),
            b"\n"
        );
        let mut narrow = size();
        narrow.cols = 1;
        let mut one = TerminalScreen::new(narrow, options(10)).unwrap();
        one.feed("界".as_bytes()).unwrap();
        assert_eq!(
            one.selected_text(&text_request(&one, (0, 0), (0, 0), K::Linear))
                .unwrap(),
            "界".as_bytes()
        );
        let frame = one
            .frame(cate_model::EpochId::new("one-column").unwrap(), 1)
            .unwrap();
        assert!(frame.valid());
        assert_eq!(frame.size.cols, 1);
        assert_eq!(frame.cells[0].text, "界");
        let mut resized = screen();
        resized.feed("ab界e\u{301}FG".as_bytes()).unwrap();
        let mut narrow = size();
        narrow.cols = 1;
        resized.resize(narrow).unwrap();
        let oldest = -(resized.term.grid().history_size() as i16);
        let last = resized.size.rows as i16 - 1;
        let copied = resized
            .selected_text(&text_request(&resized, (oldest, 0), (last, 0), K::Linear))
            .unwrap();
        assert!(
            String::from_utf8(copied)
                .unwrap()
                .contains("ab界e\u{301}FG")
        );
        assert!(
            resized
                .frame(cate_model::EpochId::new("resized-one-column").unwrap(), 1)
                .unwrap()
                .valid()
        );
        resized.feed("界".as_bytes()).unwrap();
        resized.resize(size()).unwrap();
        assert!(
            resized
                .frame(cate_model::EpochId::new("grown").unwrap(), 1)
                .unwrap()
                .valid()
        );
        for cols in 1..=6 {
            for input in ["界", "a界", "abcd界FG", "e\u{301}界", "界界界"] {
                let mut size = size();
                size.cols = cols;
                let mut s = TerminalScreen::new(size, options(10)).unwrap();
                s.feed(input.as_bytes()).unwrap();
                for row in 0..4 {
                    for col in 0..cols {
                        for kind in [K::Linear, K::Block, K::Lines] {
                            assert!(
                                s.selected_text(&text_request(&s, (row, col), (row, col), kind))
                                    .is_ok(),
                                "copyable cell: cols={cols},row={row},col={col}"
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn copied_history_requires_current_revision_and_real_retained_grid_bounds() {
        use cate_protocol::{
            RpcErrorCode as E,
            terminal_rpc::{TerminalSelectionKind as K, TerminalTextTarget},
        };
        let mut s = screen();
        for n in 0..15 {
            s.feed(format!("row-{n:02}\r\n").as_bytes()).unwrap();
        }
        let request = text_request(&s, (-10, 0), (-10, 5), K::Linear);
        assert_eq!(s.selected_text(&request).unwrap(), b"row-02");
        let mut bad = request.clone();
        if let TerminalTextTarget::Observed { selection, .. } = &mut bad.target {
            selection.start.line = -11;
        }
        assert_eq!(s.selected_text(&bad), Err(E::InvalidRequest));
        bad = request.clone();
        if let TerminalTextTarget::Observed { selection, .. } = &mut bad.target {
            selection.start.col = 20;
        }
        assert_eq!(s.selected_text(&bad), Err(E::InvalidRequest));
        s.feed(b"changed").unwrap();
        assert_eq!(s.selected_text(&request), Err(E::Conflict));
        s.feed(b"\x1b[?1049hALT").unwrap();
        let request = text_request(&s, (-1, 0), (0, 1), K::Linear);
        assert_eq!(s.selected_text(&request), Err(E::InvalidRequest));
    }

    fn anchored_row_zero(
        screen: &TerminalScreen,
    ) -> cate_protocol::terminal_rpc::TerminalTextRequest {
        use cate_protocol::terminal_rpc::*;
        let (scrolled_lines, generation) = screen.term.selection_coordinates();
        TerminalTextRequest {
            read: 1,
            target: TerminalTextTarget::Anchored {
                epoch: cate_model::EpochId::new("anchored-copy").unwrap(),
                terminal: 1,
                selection: TerminalAnchoredSelection {
                    generation,
                    start: TerminalAbsolutePoint {
                        line: scrolled_lines,
                        col: 0,
                    },
                    end: TerminalAbsolutePoint {
                        line: scrolled_lines,
                        col: 4,
                    },
                    kind: TerminalSelectionKind::Linear,
                },
            },
        }
    }

    #[test]
    fn anchored_copy_follows_the_original_row_until_it_is_evicted() {
        let mut dimensions = size();
        dimensions.rows = 2;
        let mut screen = TerminalScreen::new(dimensions, options(2)).unwrap();
        screen.feed(b"first\r\nsecond").unwrap();
        let capture = anchored_row_zero(&screen);
        assert_eq!(screen.selected_text(&capture).unwrap(), b"first");
        screen.feed(b"\r\nthird\r\nfourth").unwrap();
        let frame = screen.frame(capture.target.epoch().clone(), 1).unwrap();
        assert_eq!(frame.metadata.history_lines, 2);
        assert_eq!(frame.metadata.scrolled_lines, 2);
        assert_eq!(screen.selected_text(&capture).unwrap(), b"first");
        screen.feed(b"\r\nfifth").unwrap();
        let frame = screen.frame(capture.target.epoch().clone(), 1).unwrap();
        assert_eq!(frame.metadata.history_lines, 2);
        assert_eq!(frame.metadata.scrolled_lines, 3);
        assert_eq!(
            screen.selected_text(&capture),
            Err(cate_protocol::RpcErrorCode::Gone)
        );
    }

    #[test]
    fn resize_and_history_clear_retire_anchored_copies_even_of_live_rows() {
        let mut screen = screen();
        screen.feed(b"first").unwrap();
        let capture = anchored_row_zero(&screen);
        assert_eq!(screen.selected_text(&capture).unwrap(), b"first");
        screen.feed(b"\x1b[3J").unwrap();
        assert_eq!(
            screen.selected_text(&capture),
            Err(cate_protocol::RpcErrorCode::Gone)
        );

        let capture = anchored_row_zero(&screen);
        assert_eq!(screen.selected_text(&capture).unwrap(), b"first");
        let mut dimensions = size();
        dimensions.cols += 1;
        screen.resize(dimensions).unwrap();
        assert_eq!(
            screen.selected_text(&capture),
            Err(cate_protocol::RpcErrorCode::Gone)
        );
    }
    #[test]
    fn legacy_terminal_parts_decode_osc52_utf8_and_the_default_clipboard_selection() {
        let mut screen = screen();
        let epoch = cate_model::EpochId::new("clipboard").unwrap();
        for (command, expected, sequence) in [
            (
                &b"\x1b]52;c;cmVtb3RlIGNvcHkg7ZWc6riA\x07"[..],
                "remote copy 한글",
                1,
            ),
            (&b"\x1b]52;;ZW1wdHkgdGFyZ2V0\x07"[..], "empty target", 2),
        ] {
            screen.feed(command).unwrap();
            let clipboard = screen.info(epoch.clone(), 1).clipboard.unwrap();
            assert_eq!(
                (clipboard.sequence, clipboard.text.as_str()),
                (sequence, expected)
            );
        }
        screen
            .feed(b"\x1b]52;p;cHJpbWFyeQ==\x07\x1b]52;c;?\x07")
            .unwrap();
        let clipboard = screen.info(epoch, 1).clipboard.unwrap();
        assert_eq!(
            (clipboard.sequence, clipboard.text.as_str()),
            (2, "empty target")
        );
        assert!(screen.pending_reply().is_empty());
        assert_eq!(screen.snapshot().clipboard_requests_denied, 2);
    }

    /// The text of the rows a viewer at `position` sees, and its next position.
    fn view(screen: &TerminalScreen, position: ScrollPosition) -> (Vec<String>, ScrollPosition) {
        let epoch = cate_model::EpochId::new("scroll-position").unwrap();
        let frame = screen.frame_for(epoch, 1, position).unwrap();
        let rows = frame
            .cells
            .chunks(usize::from(frame.size.cols))
            .map(|row| {
                let text: String = row.iter().map(|cell| cell.text.as_str()).collect();
                text.trim_end().to_owned()
            })
            .collect();
        (rows, position.shown(&frame))
    }
    fn lines(range: std::ops::Range<u32>) -> Vec<u8> {
        range
            .flat_map(|n| format!("line-{n}\r\n").into_bytes())
            .collect()
    }

    #[test]
    fn scrolled_back_lines_stay_put_while_output_arrives_until_they_are_dropped() {
        let mut screen = screen();
        screen.feed(&lines(0..10)).unwrap();
        // Seven lines left the live screen; three up shows 4 to 7.
        let (seen, position) = view(&screen, ScrollPosition::new(3, Some(7)));
        assert_eq!(seen, ["line-4", "line-5", "line-6", "line-7"]);
        screen.feed(&lines(10..13)).unwrap();
        let (moved, position) = view(&screen, position);
        assert_eq!(moved, seen);
        // Output between the frame a person scrolled on and the first read.
        assert_eq!(view(&screen, ScrollPosition::new(3, Some(7))).0, seen);

        // The screen keeps ten lines of history: 4 to 7 fall out one by one.
        screen.feed(&lines(13..18)).unwrap();
        let (oldest, position) = view(&screen, position);
        assert_eq!(oldest, ["line-5", "line-6", "line-7", "line-8"]);
        screen.feed(&lines(18..40)).unwrap();
        let (oldest, position) = view(&screen, position);
        assert_eq!(oldest, ["line-27", "line-28", "line-29", "line-30"]);

        // One that asked for the oldest lines before there were any finds them.
        let empty = self::screen();
        let (_, early) = view(&empty, ScrollPosition::new(10, None));
        assert_eq!(view(&screen, early).0, oldest);

        // A viewer of the live screen follows it.
        let (live, followed) = view(&screen, ScrollPosition::new(0, None));
        assert_eq!(live, ["line-37", "line-38", "line-39", ""]);
        screen.feed(b"last").unwrap();
        assert_eq!(view(&screen, followed).0[3], "last");

        // Clearing the history leaves nothing to hold.
        screen.feed(b"\x1b[3J").unwrap();
        let (_, position) = view(&screen, position);
        assert_eq!(position, ScrollPosition::new(0, None));
    }

    #[test]
    fn scrolled_back_lines_survive_the_alternate_screen_and_a_new_height() {
        let mut screen = screen();
        screen.feed(&lines(0..10)).unwrap();
        let (seen, position) = view(&screen, ScrollPosition::new(3, None));
        screen.feed(b"\x1b[?1049h").unwrap();
        let (_, position) = view(&screen, position);
        screen.feed(&lines(50..60)).unwrap();
        let (_, position) = view(&screen, position);
        screen.feed(b"\x1b[?1049l").unwrap();
        let (back, position) = view(&screen, position);
        assert_eq!(back, seen);
        screen.resize(NativePtySize { rows: 2, ..size() }).unwrap();
        assert_eq!(view(&screen, position).0, seen[..2]);
    }

    #[test]
    fn queries_use_engine_palette_and_size_and_only_clipboard_stores_are_kept() {
        let mut screen = screen();
        screen
            .feed(b"A\x1b[6n\x1b[18t\x1b]10;?\x07\x1b]52;c;aGVsbG8=\x07\x1b]52;c;?\x07\x1b]52;s;eA==\x07")
            .unwrap();
        let replies = std::str::from_utf8(screen.pending_reply()).unwrap();
        assert!(replies.contains("\x1b[1;2R"));
        assert!(replies.contains("\x1b[8;4;20t"));
        assert!(replies.contains("2828/3232/3c3c"));
        assert_eq!(screen.snapshot().clipboard_requests_denied, 2);
        let epoch = cate_model::EpochId::new("clipboard").unwrap();
        let stored = screen.info(epoch.clone(), 1).clipboard.unwrap();
        assert_eq!((stored.sequence, stored.text.as_str()), (1, "hello"));
        screen.feed(b"\x1b]52;c;d29ybGQ=\x07").unwrap();
        let stored = screen.info(epoch, 1).clipboard.unwrap();
        assert_eq!((stored.sequence, stored.text.as_str()), (2, "world"));
        assert_eq!(
            screen.color(268),
            Rgb {
                r: 20,
                g: 25,
                b: 30
            }
        );
        screen.feed(b"\x1b[5 q").unwrap();
        assert!(screen.snapshot().cursor_blinking);
        let count = screen.pending_reply().len();
        screen.consume_reply(count);
        assert!(screen.pending_reply().is_empty());
    }
    #[test]
    fn a_new_palette_answers_later_queries_but_keeps_program_overrides() {
        let mut screen = screen();
        let revision = screen.snapshot().revision;
        let mut palette = options(0).palette;
        palette.background = [0x12, 0x34, 0x56];
        palette.foreground = [0xab, 0xcd, 0xef];
        screen.set_palette(palette.clone()).unwrap();
        assert!(screen.snapshot().revision > revision);
        let revision = screen.snapshot().revision;
        screen.set_palette(palette).unwrap();
        assert_eq!(screen.snapshot().revision, revision);
        screen
            .feed(b"\x1b]11;?\x07\x1b]10;rgb:01/02/03\x07\x1b]10;?\x07")
            .unwrap();
        let replies = std::str::from_utf8(screen.pending_reply()).unwrap();
        assert!(replies.contains("]11;rgb:1212/3434/5656"), "{replies}");
        assert!(replies.contains("]10;rgb:0101/0202/0303"), "{replies}");
        screen.block();
        assert_eq!(
            screen.set_palette(options(0).palette),
            Err(TerminalScreenError::Blocked)
        );
    }

    #[test]
    fn program_osc_colors_reach_the_screen_palette_and_reset_to_the_theme() {
        let mut screen = screen();
        let epoch = cate_model::EpochId::new("program-colors").unwrap();
        let frame = screen.frame(epoch.clone(), 1).unwrap();
        let palette = frame.metadata.palette;
        screen
            .feed(b"\x1b]4;1;#c8283c\x07\x1b]10;#0a141e\x07\x1b]11;#f0f0f0\x07")
            .unwrap();
        let frame = screen.frame(epoch.clone(), 1).unwrap();
        assert_eq!(frame.metadata.palette[1], [200, 40, 60]);
        assert_eq!(frame.metadata.palette[256], [10, 20, 30]);
        assert_eq!(frame.metadata.palette[257], [240, 240, 240]);
        assert_eq!(frame.metadata.palette[260], [100, 20, 30]);
        assert_eq!(frame.metadata.palette[267], [10, 20, 30]);
        assert_eq!(frame.metadata.palette[268], [5, 10, 15]);
        assert_eq!(frame.metadata.palette[100], palette[100]);

        screen
            .feed(b"\x1b]104;1\x07\x1b]110\x07\x1b]111\x07")
            .unwrap();
        assert_eq!(screen.frame(epoch, 1).unwrap().metadata.palette, palette);
    }

    #[test]
    fn osc_combining_mark_and_event_limits_block_without_truncated_command_dispatch() {
        let mut screen = screen();
        screen.feed(b"\x1b]2;").unwrap();
        let mut error = None;
        for _ in 0..5 {
            if let Err(e) = screen.feed(&vec![b'a'; 16 * 1024]) {
                error = Some(e);
                break;
            }
        }
        assert_eq!(error, Some(TerminalScreenError::Limit));
        assert!(screen.snapshot().blocked);
        assert_eq!(screen.snapshot().title, "");
        assert_eq!(screen.feed(b"\x07safe"), Err(TerminalScreenError::Blocked));
        let mut combining = super::tests::screen();
        assert_eq!(
            combining.feed(format!("e{}", "\u{301}".repeat(65)).as_bytes()),
            Err(TerminalScreenError::Limit)
        );
        let mut events = super::tests::screen();
        assert_eq!(
            events.feed(b"\x1b[6n".repeat(65).as_slice()),
            Err(TerminalScreenError::Limit)
        );
    }
    #[test]
    fn history_is_bounded_resize_is_explicit_and_sync_updates_expire() {
        let mut screen = screen();
        for _ in 0..100 {
            screen.feed(b"line\r\n").unwrap();
        }
        assert_eq!(screen.snapshot().history_lines, 10);
        let before = screen.snapshot();
        let mut invalid = size();
        invalid.cols = 0;
        assert_eq!(
            screen.resize(invalid),
            Err(TerminalScreenError::InvalidSize)
        );
        assert_eq!(screen.snapshot().size, before.size);
        let mut resized = size();
        resized.cols = 30;
        screen.resize(resized).unwrap();
        assert_eq!(screen.snapshot().cells.len(), 120);
        screen.feed(b"\x1b[2J\x1b[H\x1b[?2026hX").unwrap();
        assert_eq!(screen.snapshot().cells[0].c, ' ');
        std::thread::sleep(std::time::Duration::from_millis(170));
        screen.flush_expired().unwrap();
        assert_eq!(screen.snapshot().cells[0].c, 'X');
        screen.revision = u64::MAX;
        assert_eq!(screen.feed(b"Y"), Err(TerminalScreenError::Exhausted));
        assert!(screen.snapshot().blocked);
        assert_eq!(screen.snapshot().revision, u64::MAX);
    }

    #[test]
    fn workspace_history_shrinks_and_grows_without_replaying_or_changing_live_cells() {
        let mut screen = screen();
        screen.feed(b"\x1b]2;live title\x07\x1b[?2004h").unwrap();
        for row in 0..20 {
            screen.feed(format!("row-{row:02}\r\n").as_bytes()).unwrap();
        }
        let epoch = cate_model::EpochId::new("workspace-history").unwrap();
        let before = screen.frame(epoch.clone(), 1).unwrap();
        let mut changes = screen.changes.subscribe();
        screen.set_workspace_history(Some(3)).unwrap();
        let trimmed = screen.frame(epoch.clone(), 1).unwrap();
        assert_eq!(trimmed.metadata.history_lines, 3);
        assert_eq!(trimmed.cells, before.cells);
        assert_eq!(trimmed.metadata.caret, before.metadata.caret);
        assert_eq!(trimmed.metadata.modes, before.metadata.modes);
        assert_eq!(trimmed.metadata.title, before.metadata.title);
        assert!(changes.has_changed().unwrap());
        assert_eq!(
            changes.borrow_and_update().revision,
            trimmed.cursor.revision
        );
        let oldest = screen.frame_at(epoch.clone(), 1, 4096).unwrap();
        assert_eq!(oldest.cursor.viewport, 3);
        let text = |frame: &cate_protocol::terminal_screen::Frame| {
            frame
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
        };
        assert!(text(&oldest).starts_with("row-14"));

        screen.set_workspace_history(Some(8)).unwrap();
        assert_eq!(screen.snapshot().history_lines, 3);
        let unchanged = screen.frame_at(epoch.clone(), 1, 4096).unwrap();
        assert_eq!(unchanged.cells, oldest.cells);
        for row in 20..24 {
            screen.feed(format!("row-{row:02}\r\n").as_bytes()).unwrap();
        }
        let grown = screen.frame_at(epoch.clone(), 1, 4096).unwrap();
        assert_eq!(grown.cursor.viewport, 7);
        assert!(text(&grown).starts_with("row-14"));

        screen.set_workspace_history(None).unwrap();
        assert_eq!(screen.effective_history, 10);
        assert_eq!(screen.snapshot().history_lines, 7);
        let revision = screen.snapshot().revision;
        screen.set_workspace_history(None).unwrap();
        assert_eq!(screen.snapshot().revision, revision);
    }

    #[test]
    fn workspace_history_keeps_the_set_lines_at_any_size() {
        let narrow = NativePtySize { cols: 15, ..size() };
        let wide = NativePtySize {
            cols: 512,
            ..size()
        };
        let mut screen =
            TerminalScreen::new_with_workspace_history(narrow, options(256), Some(10_000)).unwrap();
        for row in 0..10_100 {
            screen.feed(format!("row-{row:05}\r\n").as_bytes()).unwrap();
        }
        let epoch = cate_model::EpochId::new("workspace-resize").unwrap();
        let oldest = |screen: &TerminalScreen| {
            let frame = screen
                .frame_at(epoch.clone(), 1, MAX_HISTORY_LINES as u16)
                .unwrap();
            let text: String = frame.cells[..9]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect();
            (frame.metadata.history_lines, text)
        };
        // The cursor's empty row ends the screen of four rows.
        assert_eq!(oldest(&screen), (10_000, "row-00097".into()));
        screen.resize(wide).unwrap();
        assert_eq!(oldest(&screen), (10_000, "row-00097".into()));
        // A taller screen takes rows from the history and gives them back.
        screen.resize(NativePtySize { rows: 8, ..wide }).unwrap();
        assert_eq!(oldest(&screen), (9_996, "row-00097".into()));
        screen.resize(narrow).unwrap();
        assert_eq!(oldest(&screen), (10_000, "row-00097".into()));
        screen.set_workspace_history(None).unwrap();
        assert_eq!(screen.effective_history, 256);
        assert_eq!(screen.continuation_options().history_lines, 256);
    }

    #[test]
    fn links_in_a_long_history_drop_its_oldest_lines_instead_of_stopping_the_terminal() {
        let wide = NativePtySize {
            cols: 100,
            ..size()
        };
        let mut screen =
            TerminalScreen::new_with_workspace_history(wide, options(256), Some(10_000)).unwrap();
        let target = "a".repeat(1000);
        for row in 0..6_000 {
            let line = format!("\x1b]8;;file:///{target}{row}\x1b\\row-{row:04}\x1b]8;;\x1b\\\r\n");
            screen.feed(line.as_bytes()).unwrap();
            // Counted line by line, the total equals a fresh count.
            if row % 1000 == 999 {
                let counted = (
                    screen.history_extras.total,
                    screen.history_extras.lines.len(),
                );
                assert_eq!(counted.1, screen.term.grid().history_size());
                screen.history_extras = HistoryExtras::default();
                screen.bound_extras().unwrap();
                let fresh = (
                    screen.history_extras.total,
                    screen.history_extras.lines.len(),
                );
                assert_eq!(counted, fresh);
            }
        }
        let kept = screen.history_extras.lines.len();
        assert!((3_500..5_000).contains(&kept), "{kept}");
        // New lines without links fill the history and the screen.
        for _ in 0..10_000 + 4 {
            screen.feed(b"plain\r\n").unwrap();
        }
        assert_eq!(screen.history_extras.lines.len(), 10_000);
        assert_eq!(screen.history_extras.total, 0);
    }

    #[test]
    fn history_extras_follow_the_alternate_screen_a_cleared_history_and_a_resize() {
        let mut screen = screen();
        let linked = b"\x1b]8;;https://cate.example\x1b\\link\x1b]8;;\x1b\\\r\n";
        let check = |screen: &TerminalScreen, lines: usize| {
            assert_eq!(screen.history_extras.lines.len(), lines);
            let link = screen.history_extras.lines.iter().max().copied();
            assert_eq!(
                screen.history_extras.total,
                lines * link.unwrap_or_default() as usize
            );
        };
        for _ in 0..8 {
            screen.feed(linked).unwrap();
        }
        check(&screen, 5);
        screen.feed(b"\x1b[?1049h\n\n\n\n\n\n\n").unwrap();
        check(&screen, 0);
        // There and back within one chunk, with lines scrolled on the way.
        screen
            .feed(b"\x1b[?1049l\x1b[?1049h\n\n\n\n\n\x1b[?1049l")
            .unwrap();
        check(&screen, 5);
        screen.resize(NativePtySize { rows: 6, ..size() }).unwrap();
        check(&screen, 3);
        screen.feed(b"\x1b[3J").unwrap();
        check(&screen, 0);
    }

    #[test]
    fn workspace_history_trims_the_primary_history_while_the_alternate_screen_is_active() {
        let mut screen = screen();
        for row in 0..20 {
            screen.feed(format!("row-{row:02}\r\n").as_bytes()).unwrap();
        }
        let epoch = cate_model::EpochId::new("workspace-alternate").unwrap();
        let primary = screen.frame(epoch.clone(), 1).unwrap();
        screen.feed(b"\x1b[?1049hALT").unwrap();
        let alternate = screen.frame(epoch.clone(), 1).unwrap();
        screen.set_workspace_history(Some(3)).unwrap();
        let updated = screen.frame(epoch.clone(), 1).unwrap();
        assert_eq!(updated.cells, alternate.cells);
        assert_eq!(updated.metadata.modes, alternate.metadata.modes);
        assert_eq!(updated.metadata.caret, alternate.metadata.caret);
        assert_eq!(updated.metadata.history_lines, 0);

        screen.feed(b"\x1b[?1049l").unwrap();
        let restored = screen.frame(epoch, 1).unwrap();
        assert_eq!(restored.cells, primary.cells);
        assert_eq!(restored.metadata.history_lines, 3);
    }

    #[test]
    fn screen_delta_measurements_cover_redraw_echo_and_scroll_without_byte_replay() {
        use crate::ScreenPublisher;
        use cate_client::ScreenProjection;
        use cate_protocol::terminal_screen::{Packet, ScreenEncoding};
        let mut results = Vec::new();
        for encoding in [ScreenEncoding::Json, ScreenEncoding::Binary] {
            for workload in ["redraw", "echo", "scroll"] {
                let dimensions = NativePtySize {
                    rows: 24,
                    cols: 80,
                    pixel_width: 640,
                    pixel_height: 384,
                };
                let mut terminal = TerminalScreen::new(dimensions, options(256)).unwrap();
                let redraw = |step: usize| {
                    let mut bytes = Vec::new();
                    for row in 0..24 {
                        bytes.extend(format!("\x1b[{};1H", row + 1).bytes());
                        let mut line = vec![b'A' + row as u8; 80];
                        if row == 23 {
                            line[20] = b'a' + (step % 26) as u8;
                        }
                        bytes.extend(line);
                    }
                    bytes
                };
                terminal.feed(&redraw(0)).unwrap();
                if workload == "echo" {
                    terminal.feed(b"\x1b[2J\x1b[H").unwrap();
                }
                let epoch = cate_model::EpochId::new("measurement").unwrap();
                let initial = terminal.frame(epoch.clone(), 1).unwrap();
                let mut publisher = ScreenPublisher::with_encoding(encoding);
                let mut client = ScreenProjection::default();
                let attachment = client.attach(epoch.clone(), 1).unwrap();
                let bytes = encoding
                    .encode(publisher.prepare(initial.clone()).unwrap().unwrap())
                    .unwrap();
                client
                    .install(attachment, encoding.decode(&bytes).unwrap())
                    .unwrap();
                publisher.acknowledge(&initial.cursor).unwrap();
                let mut replay_bytes = 0usize;
                let mut structured_bytes = 0usize;
                let mut snapshots = 0usize;
                let mut deltas = 0usize;
                let mut scrolls = 0usize;
                let started = std::time::Instant::now();
                for step in 1..=100 {
                    let output = match workload {
                        "redraw" => redraw(step),
                        "echo" => vec![b'x'],
                        _ => format!("\r\nrow{step:03}").into_bytes(),
                    };
                    replay_bytes += output.len();
                    terminal.feed(&output).unwrap();
                    let frame = terminal.frame(epoch.clone(), 1).unwrap();
                    let full = encoding
                        .encode(&Packet::Snapshot(frame.snapshot()))
                        .unwrap()
                        .len();
                    let packet = publisher.prepare(frame.clone()).unwrap().unwrap();
                    match packet {
                        Packet::Snapshot(_) => snapshots += 1,
                        Packet::Delta(d) => {
                            deltas += 1;
                            if d.scroll != 0 {
                                scrolls += 1;
                            }
                        }
                    }
                    let encoded = encoding.encode(packet).unwrap();
                    assert!(encoded.len() <= full);
                    structured_bytes += encoded.len();
                    client
                        .install(attachment, encoding.decode(&encoded).unwrap())
                        .unwrap();
                    assert_eq!(client.frame(), Some(&frame));
                    publisher.acknowledge(&frame.cursor).unwrap();
                }
                assert!(publisher.pending().is_none());
                if workload == "redraw" {
                    assert!(structured_bytes < replay_bytes);
                }
                let measured = serde_json::json!({
                    "workload": workload,
                    "encoding": match encoding {
                        ScreenEncoding::Json => "json",
                        ScreenEncoding::Binary => "binary",
                    },
                    "frames": 100,
                    "pty_payload_bytes": replay_bytes,
                    "screen_payload_bytes": structured_bytes,
                    "snapshots": snapshots,
                    "deltas": deltas,
                    "scroll_operations": scrolls,
                    "elapsed_ns": started.elapsed().as_nanos(),
                    "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
                    "scope": "parser, frame conversion, publisher, codec, client projection",
                });
                results.push(measured);
            }
        }
        for workload in ["redraw", "echo", "scroll"] {
            let json = results
                .iter()
                .find(|v| v["workload"] == workload && v["encoding"] == "json")
                .unwrap()["screen_payload_bytes"]
                .as_u64()
                .unwrap();
            let binary = results
                .iter()
                .find(|v| v["workload"] == workload && v["encoding"] == "binary")
                .unwrap()["screen_payload_bytes"]
                .as_u64()
                .unwrap();
            assert!(binary < json / 2, "binary regression for {workload}");
        }
        println!(
            "SCREEN_MEASUREMENTS={}",
            serde_json::to_string(&results).unwrap()
        );
    }
}
