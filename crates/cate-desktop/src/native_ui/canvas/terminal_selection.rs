use super::{TerminalSurface, WorkspaceCanvas};
use crate::native_ui::{
    terminal_pointer::Grid,
    terminal_session::{TerminalCopyResult, TerminalCopyScope, TerminalScroll},
    worker::Request,
};
use cate_model::PanelId;
use cate_protocol::{
    terminal_rpc::{
        MAX_INPUT_BYTES, TerminalAbsolutePoint, TerminalAnchoredSelection, TerminalSelection,
        TerminalSelectionKind,
    },
    terminal_screen::{
        Cursor, Frame,
        attributes::{HIDDEN, LEADING_WIDE_CHAR_SPACER, WIDE_CHAR, WIDE_CHAR_SPACER, WRAPLINE},
        modes,
    },
};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, DispatchPhase, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Task, canvas, prelude::*,
};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// xterm.js `ALT_CLICK_MOVE_CURSOR_TIME`: a longer press is not a click.
const ALT_CLICK_TIME: Duration = Duration::from_millis(500);

/// xterm.js `DRAG_SCROLL_INTERVAL`.
const DRAG_SCROLL_INTERVAL: Duration = Duration::from_millis(50);

type CellPoint = (u16, u16);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Granularity {
    Cell,
    Word,
    Line,
}

impl Granularity {
    fn bounds(self, frame: &Frame, cell: CellPoint) -> Option<(CellPoint, CellPoint)> {
        match self {
            Self::Cell => Some((cell, cell)),
            Self::Word => word_bounds(frame, cell),
            Self::Line => line_bounds(frame, cell.0),
        }
    }
}

pub(super) struct Selection {
    panel: PanelId,
    cursor: Cursor,
    start_position: Point<Pixels>,
    /// Where a drag last was, and how far it scrolls from there.
    pointer: Point<Pixels>,
    drag_scroll: i16,
    scroller: Option<Task<()>>,
    origin: (TerminalAbsolutePoint, TerminalAbsolutePoint),
    anchors: TerminalAnchoredSelection,
    granularity: Granularity,
    held: bool,
    selected: bool,
    /// Option held at the press, when it was a plain click on the live,
    /// writable screen: a quick release moves the caret there.
    alt_click: Option<Instant>,
}

impl Selection {
    fn new(
        panel: PanelId,
        frame: &Frame,
        grid: Grid,
        position: Point<Pixels>,
        click_count: usize,
    ) -> Option<Self> {
        let cell = selection_cell(frame, grid, position)?;
        let granularity = match click_count {
            0 | 1 => Granularity::Cell,
            2 => Granularity::Word,
            _ => Granularity::Line,
        };
        let (first, last) = granularity.bounds(frame, cell)?;
        let start = absolute_point(frame, first)?;
        let end = absolute_point(frame, last)?;
        Some(Self {
            panel,
            cursor: frame.cursor.clone(),
            start_position: position,
            pointer: position,
            drag_scroll: 0,
            scroller: None,
            origin: (start, end),
            anchors: TerminalAnchoredSelection {
                generation: frame.metadata.selection_generation,
                start,
                end,
                kind: if granularity == Granularity::Line {
                    TerminalSelectionKind::Lines
                } else {
                    TerminalSelectionKind::Linear
                },
            },
            granularity,
            held: true,
            selected: granularity != Granularity::Cell,
            alt_click: None,
        })
    }

    /// Everything the terminal holds, as xterm.js's `selectAll`.
    fn all(panel: PanelId, frame: &Frame) -> Option<Self> {
        let last_row = frame.size.rows.checked_sub(1)?;
        let start = TerminalAbsolutePoint {
            line: frame
                .metadata
                .scrolled_lines
                .checked_sub(u64::from(frame.metadata.history_lines))?,
            col: 0,
        };
        let end = TerminalAbsolutePoint {
            line: frame.metadata.scrolled_lines + u64::from(last_row),
            col: frame.size.cols.checked_sub(1)?,
        };
        Some(Self {
            panel,
            cursor: frame.cursor.clone(),
            start_position: Point::default(),
            pointer: Point::default(),
            drag_scroll: 0,
            scroller: None,
            origin: (start, end),
            anchors: TerminalAnchoredSelection {
                generation: frame.metadata.selection_generation,
                start,
                end,
                kind: TerminalSelectionKind::Linear,
            },
            granularity: Granularity::Cell,
            held: false,
            selected: true,
            alt_click: None,
        })
    }

    pub(super) fn matches(&self, panel: &PanelId, frame: &Frame) -> bool {
        self.panel == *panel
            && !frame.metadata.blocked
            && self.cursor.epoch == frame.cursor.epoch
            && self.cursor.terminal == frame.cursor.terminal
            && self.resolve(frame).is_some()
    }

    fn resolve(&self, frame: &Frame) -> Option<TerminalSelection> {
        self.anchors.resolve(
            frame.metadata.selection_generation,
            frame.metadata.scrolled_lines,
            frame.metadata.history_lines,
            frame.size,
        )
    }

    fn range(&self, frame: &Frame) -> Option<TerminalSelection> {
        self.selected.then(|| self.resolve(frame)).flatten()
    }

    pub(super) fn panel(&self) -> &PanelId {
        &self.panel
    }

    fn extend(&mut self, frame: &Frame, grid: Grid, position: Point<Pixels>) -> bool {
        self.extend_by(self.granularity, frame, grid, position)
    }

    fn extend_by(
        &mut self,
        granularity: Granularity,
        frame: &Frame,
        grid: Grid,
        position: Point<Pixels>,
    ) -> bool {
        let Some(cell) = glyph_cell(frame, grid.nearest_cell(position)) else {
            return false;
        };
        let Some((first, last)) = granularity.bounds(frame, cell) else {
            return false;
        };
        let (Some(first), Some(last)) = (absolute_point(frame, first), absolute_point(frame, last))
        else {
            return false;
        };
        let start = self.origin.0.min(first);
        let end = self.origin.1.max(last);
        let moved = position - self.start_position;
        let selected = self.selected
            || start != end
            || moved.x.as_f32().abs().max(moved.y.as_f32().abs()) >= 3.0;
        let changed =
            selected != self.selected || start != self.anchors.start || end != self.anchors.end;
        self.selected = selected;
        self.anchors.start = start;
        self.anchors.end = end;
        changed
    }
}

fn absolute_point(frame: &Frame, (row, col): CellPoint) -> Option<TerminalAbsolutePoint> {
    let line = frame
        .metadata
        .scrolled_lines
        .checked_sub(u64::from(frame.cursor.viewport))?
        .checked_add(u64::from(row))?;
    Some(TerminalAbsolutePoint { line, col })
}

fn selection_cell(frame: &Frame, grid: Grid, position: Point<Pixels>) -> Option<CellPoint> {
    glyph_cell(frame, grid.cell_indices(position)?)
}

fn glyph_cell(frame: &Frame, (row, mut col): CellPoint) -> Option<CellPoint> {
    let columns = usize::from(frame.size.cols);
    let cell = frame
        .cells
        .get(usize::from(row) * columns + usize::from(col))?;
    if cell.flags & LEADING_WIDE_CHAR_SPACER != 0 {
        // Copy expands a wrap pad to its glyph. Highlight that glyph in the
        // same observed frame rather than selecting only the empty pad.
        let next_row = row.checked_add(1).filter(|next| *next < frame.size.rows)?;
        let wrapped = frame.cells.get(usize::from(next_row) * columns)?;
        return (wrapped.flags & WIDE_CHAR != 0).then_some((next_row, 0));
    }
    if cell.flags & WIDE_CHAR_SPACER != 0 {
        col = col.saturating_sub(1);
    }
    Some((row, col))
}

fn line_bounds(frame: &Frame, row: u16) -> Option<(CellPoint, CellPoint)> {
    let last_column = frame.size.cols.checked_sub(1)?;
    let wraps = |row: u16| {
        frame
            .cells
            .get(usize::from(row) * usize::from(frame.size.cols) + usize::from(last_column))
            .is_some_and(|cell| cell.flags & WRAPLINE != 0)
    };
    let mut first = row;
    while first > 0 && wraps(first - 1) {
        first -= 1;
    }
    let mut last = row;
    while last + 1 < frame.size.rows && wraps(last) {
        last += 1;
    }
    Some(((first, 0), (last, last_column)))
}

fn word_bounds(frame: &Frame, (row, col): CellPoint) -> Option<(CellPoint, CellPoint)> {
    let columns = usize::from(frame.size.cols);
    if columns == 0 {
        return None;
    }
    let index = usize::from(row) * columns + usize::from(col);
    let at = |index: usize| ((index / columns) as u16, (index % columns) as u16);
    // Follow the pinned terminal parser's default semantic word separators.
    let part_of_word = |index: usize| {
        let Some((row, col)) = glyph_cell(frame, at(index)) else {
            return false;
        };
        let glyph = &frame.cells[usize::from(row) * columns + usize::from(col)];
        glyph.flags & HIDDEN == 0
            && glyph
                .text
                .chars()
                .next()
                .is_some_and(|ch| !ch.is_whitespace() && !",│`|:\"'()[]{}<>".contains(ch))
    };
    let connected_to_next = |index: usize| {
        !(index + 1).is_multiple_of(columns) || frame.cells[index].flags & WRAPLINE != 0
    };
    frame.cells.get(index)?;
    if !part_of_word(index) {
        return Some((at(index), at(index)));
    }
    let mut first = index;
    while first > 0 && connected_to_next(first - 1) && part_of_word(first - 1) {
        first -= 1;
    }
    if frame.cells[first].flags & LEADING_WIDE_CHAR_SPACER != 0 {
        first += 1;
    }
    let mut last = index;
    while connected_to_next(last) && part_of_word(last + 1) {
        last += 1;
    }
    if frame.cells[last].flags & LEADING_WIDE_CHAR_SPACER != 0 {
        last -= 1;
    }
    Some((at(first), at(last)))
}

/// The arrow keys xterm.js's `moveToCellSequence` sends to move the caret
/// to `(row, col)` of the live screen. The normal screen walks the shell's
/// line horizontally across rows (a prompt's line editor wraps); the
/// alternate screen moves vertically by soft-wrapped line, then
/// horizontally along the target line, as xterm.js counts wrapped rows.
fn alt_click_cursor_move(frame: &Frame, (row, col): CellPoint) -> Option<Vec<u8>> {
    if frame.cursor.viewport != 0 || row >= frame.size.rows || col >= frame.size.cols {
        return None;
    }
    let modes = frame.metadata.modes;
    let arrow = |key: u8| {
        let prefix = if modes & modes::APP_CURSOR != 0 {
            b'O'
        } else {
            b'['
        };
        [0x1b, prefix, key]
    };
    let caret = &frame.metadata.caret;
    let cols = i64::from(frame.size.cols);
    let offset = |row: u16, col: u16| i64::from(row) * cols + i64::from(col);
    // A row continues the previous one when that row's last cell wrapped.
    let continues = |row: u16| {
        row > 0
            && frame
                .cells
                .get(usize::from(row) * usize::from(frame.size.cols) - 1)
                .is_some_and(|cell| cell.flags & WRAPLINE != 0)
    };
    let line_start = |mut row: u16| {
        while continues(row) {
            row -= 1;
        }
        row
    };
    let (from, to) = (line_start(caret.row), line_start(row));
    let mut moves = Vec::new();
    if modes & modes::ALT_SCREEN != 0 && from != to {
        // Back to the caret's column on its line's first row, one Up/Down
        // per line, then along the target line from that column.
        moves.push((
            arrow(b'D'),
            arrow(b'C'),
            offset(from, caret.col) - offset(caret.row, caret.col),
        ));
        let lines = (from.min(to)..from.max(to))
            .filter(|&row| !continues(row))
            .count();
        let lines = i64::try_from(lines).ok()?;
        moves.push((
            arrow(b'A'),
            arrow(b'B'),
            if to < from { -lines } else { lines },
        ));
        moves.push((
            arrow(b'D'),
            arrow(b'C'),
            offset(row, col) - offset(to, caret.col),
        ));
    } else {
        moves.push((
            arrow(b'D'),
            arrow(b'C'),
            offset(row, col) - offset(caret.row, caret.col),
        ));
    }
    let mut bytes = Vec::new();
    for (back, forward, delta) in moves {
        let key = if delta < 0 { back } else { forward };
        let count = usize::try_from(delta.unsigned_abs()).ok()?;
        if count > (MAX_INPUT_BYTES - bytes.len()) / key.len() {
            return None;
        }
        bytes.extend(key.repeat(count));
    }
    (!bytes.is_empty()).then_some(bytes)
}

fn permits_selection(frame: &Frame, event: &MouseDownEvent, writable: bool) -> bool {
    let tracked =
        writable && frame.cursor.viewport == 0 && frame.metadata.modes & modes::MOUSE_TRACKING != 0;
    event.button == MouseButton::Left && !event.first_mouse && (event.modifiers.shift || !tracked)
}

impl WorkspaceCanvas {
    pub(super) fn clear_terminal_selection(&mut self) {
        self.terminal_selection = None;
        self.terminal_copy_task = None;
    }

    pub(super) fn start_terminal_selection(
        &mut self,
        surface: &TerminalSurface,
        event: &MouseDownEvent,
        writable: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.button == MouseButton::Right {
            self.select_terminal_word(surface, event.position, cx);
            return false;
        }
        let permitted = permits_selection(&surface.frame, event, writable);
        if permitted
            && event.modifiers.shift
            && let Some(grid) = surface.grid.get()
            && let Some(selection) = self
                .terminal_selection
                .as_mut()
                .filter(|selection| selection.matches(&surface.panel, &surface.frame))
        {
            // Shift-click extends from where the selection, or the last
            // click, began.
            selection.extend_by(Granularity::Cell, &surface.frame, grid, event.position);
            selection.held = true;
            selection.alt_click = None;
            self.terminal_copy_task = None;
            cx.notify();
            return true;
        }
        if event.button == MouseButton::Left {
            self.clear_terminal_selection();
        }
        if !permitted {
            return false;
        }
        cx.notify();
        self.terminal_selection = surface.grid.get().and_then(|grid| {
            let mut selection = Selection::new(
                surface.panel.clone(),
                &surface.frame,
                grid,
                event.position,
                event.click_count,
            )?;
            selection.alt_click =
                (writable && event.modifiers.alt && !event.modifiers.platform).then(Instant::now);
            Some(selection)
        });
        self.terminal_selection.is_some()
    }

    pub(super) fn move_terminal_selection(
        &mut self,
        surface: &TerminalSurface,
        position: Point<Pixels>,
        dragging: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(selection) = self
            .terminal_selection
            .as_mut()
            .filter(|selection| selection.held && selection.panel == surface.panel)
        else {
            return false;
        };
        let Some(grid) = surface
            .grid
            .get()
            .filter(|_| selection.matches(&surface.panel, &surface.frame))
        else {
            self.clear_terminal_selection();
            cx.notify();
            return true;
        };
        selection.held = dragging;
        selection.pointer = position;
        selection.drag_scroll = if dragging {
            grid.drag_scroll(position)
        } else {
            0
        };
        if selection.extend(&surface.frame, grid, position) || !dragging {
            cx.notify();
        }
        if selection.drag_scroll == 0 {
            selection.scroller = None;
        } else if selection.scroller.is_none() {
            selection.scroller = Some(cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(DRAG_SCROLL_INTERVAL).await;
                    if !matches!(
                        view.update(cx, |view, cx| view.scroll_terminal_drag(cx)),
                        Ok(true)
                    ) {
                        return;
                    }
                }
            }));
        }
        if !dragging
            && !selection.selected
            && selection.cursor == surface.frame.cursor
            && selection
                .alt_click
                .is_some_and(|pressed| pressed.elapsed() < ALT_CLICK_TIME)
            && let Some(target) = grid.cell_indices(position)
            && let Some(bytes) = alt_click_cursor_move(&surface.frame, target)
        {
            // Legacy xterm `altClickMovesCursor`: Option-click sends the
            // arrow keys that walk the caret to the clicked cell.
            let _ = self.requests.try_send(Request::TerminalCursorMove {
                panel: surface.panel.clone(),
                cursor: surface.frame.cursor.clone(),
                bytes,
            });
        }
        true
    }

    /// One step of a drag held above or below the shown rows.
    fn scroll_terminal_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(selection) = self
            .terminal_selection
            .as_mut()
            .filter(|selection| selection.held && selection.drag_scroll != 0)
        else {
            return false;
        };
        let panel = selection.panel.clone();
        let Some(pane) = self.terminals.get(&panel) else {
            return false;
        };
        let grid = self
            .terminal_surfaces
            .borrow()
            .get(&panel)
            .and_then(|surface| surface.grid.get());
        let (Some(frame), Some(grid)) = (&pane.frame, grid) else {
            return false;
        };
        if selection.extend(frame, grid, selection.pointer) {
            cx.notify();
        }
        if !pane.scrolling {
            let cursor = frame.cursor.clone();
            let rows = TerminalScroll::Rows(-selection.drag_scroll);
            self.scroll_terminal(&panel, &cursor, rows);
        }
        true
    }

    /// Follows a held drag outside the terminal until the release.
    pub(super) fn terminal_drag_capture(
        &self,
        surface: &Rc<TerminalSurface>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        self.terminal_selection
            .as_ref()
            .filter(|selection| selection.held && selection.panel == surface.panel)?;
        let moved = {
            let surface = Rc::clone(surface);
            cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                let dragging = event.pressed_button == Some(MouseButton::Left);
                if view.move_terminal_selection(&surface, event.position, dragging, cx) {
                    cx.stop_propagation();
                }
            })
        };
        let released = {
            let surface = Rc::clone(surface);
            cx.listener(move |view, event: &MouseUpEvent, _, cx| {
                if view.move_terminal_selection(&surface, event.position, false, cx) {
                    cx.stop_propagation();
                }
            })
        };
        Some(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            moved(event, window, cx);
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            released(event, window, cx);
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    /// xterm.js's `rightClickSelectsWord`, on by default on macOS: a right
    /// press selects the word under it, unless it is already selected.
    fn select_terminal_word(
        &mut self,
        surface: &TerminalSurface,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let frame = &surface.frame;
        let Some(grid) = surface.grid.get() else {
            return;
        };
        let Some((row, col)) = selection_cell(frame, grid, position) else {
            return;
        };
        let blank = frame
            .cells
            .get(usize::from(row) * usize::from(frame.size.cols) + usize::from(col))
            .is_none_or(|cell| cell.text.trim().is_empty());
        let selected = absolute_point(frame, (row, col)).is_some_and(|at| {
            self.terminal_selection.as_ref().is_some_and(|selection| {
                selection.selected
                    && selection.matches(&surface.panel, frame)
                    && (selection.anchors.start..=selection.anchors.end).contains(&at)
            })
        });
        if blank || selected {
            return;
        }
        if let Some(mut selection) = Selection::new(surface.panel.clone(), frame, grid, position, 2)
        {
            selection.held = false;
            self.clear_terminal_selection();
            self.terminal_selection = Some(selection);
            cx.notify();
        }
    }

    /// Selects everything in the focused terminal.
    pub(super) fn select_all_in_terminal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(panel) = self.terminal_focus.clone() else {
            return false;
        };
        let Some(frame) = self
            .terminals
            .get(&panel)
            .filter(|pane| !pane.failed)
            .and_then(|pane| pane.frame.as_ref())
        else {
            return false;
        };
        let selection = Selection::all(panel, frame);
        self.clear_terminal_selection();
        self.terminal_selection = selection;
        cx.notify();
        true
    }

    pub(super) fn terminal_select_all_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let stroke = &event.keystroke;
        stroke.key == "a"
            && stroke.modifiers.platform
            && !stroke.modifiers.control
            && !stroke.modifiers.alt
            && !stroke.modifiers.shift
            && !stroke.modifiers.function
            && self.select_all_in_terminal(cx)
    }

    pub(super) fn selected_terminal_cells(
        &self,
        panel: &PanelId,
        frame: &Frame,
    ) -> Option<TerminalSelection> {
        self.terminal_selection
            .as_ref()
            .filter(|selection| selection.matches(panel, frame))?
            .range(frame)
    }

    fn terminal_copy_scope(&self, panel: &PanelId) -> Option<TerminalCopyScope> {
        let demand = self.canvas_demand.borrow();
        if demand.folder.as_ref() != Some(&self.folder) || !demand.terminals.contains(panel) {
            return None;
        }
        let pane = self.terminals.get(panel)?;
        if pane.scrolling || pane.failed {
            return None;
        }
        let frame = pane.frame.as_ref()?;
        let selection = self.terminal_selection.as_ref().filter(|selection| {
            !selection.held && selection.selected && selection.matches(panel, frame)
        })?;
        Some(TerminalCopyScope {
            panel: panel.clone(),
            epoch: frame.cursor.epoch.clone(),
            terminal: frame.cursor.terminal,
            selection: selection.anchors.clone(),
        })
    }

    pub(super) fn terminal_copy_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let stroke = &event.keystroke;
        if stroke.key == "c"
            && stroke.modifiers.platform
            && !stroke.modifiers.control
            && !stroke.modifiers.alt
            && !stroke.modifiers.shift
            && !stroke.modifiers.function
            && let Some(scope) = copy_source(
                self.terminal_focus.as_ref(),
                self.terminal_selection.as_ref().map(Selection::panel),
                |panel| self.terminal_copy_scope(panel),
            )
        {
            self.copy_terminal_selection(scope, cx)
        } else {
            false
        }
    }

    fn copy_terminal_selection(
        &mut self,
        scope: TerminalCopyScope,
        cx: &mut Context<Self>,
    ) -> bool {
        if !copy_scope_is_current(&scope, self.terminal_copy_scope(&scope.panel).as_ref()) {
            return false;
        }
        if self.terminal_copy_task.is_some() {
            return true;
        }
        let (reply, pending) = oneshot::channel();
        if self
            .requests
            .try_send(Request::CopyTerminal {
                folder: self.folder.clone(),
                scope: scope.clone(),
                reply,
            })
            .is_err()
        {
            return true;
        }
        self.terminal_copy_task = Some(cx.spawn(async move |view, cx| {
            let result = pending.await;
            let _ = view.update(cx, |view, cx| {
                view.terminal_copy_task = None;
                if copy_scope_is_current(&scope, view.terminal_copy_scope(&scope.panel).as_ref()) {
                    match result {
                        Ok(TerminalCopyResult::Text(text)) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                        Ok(TerminalCopyResult::Evicted) => view.clear_terminal_selection(),
                        _ => {}
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
        true
    }
}

/// The focused terminal answers Copy with its selection; when it has none
/// (focus moved by a click elsewhere, a rearrange or the keyboard), the
/// terminal holding the selection does, as legacy's xterm kept its own.
fn copy_source<S>(
    focused: Option<&PanelId>,
    selected: Option<&PanelId>,
    scope: impl Fn(&PanelId) -> Option<S>,
) -> Option<S> {
    focused.and_then(&scope).or_else(|| {
        selected
            .filter(|panel| Some(*panel) != focused)
            .and_then(scope)
    })
}

fn copy_scope_is_current(
    requested: &TerminalCopyScope,
    current: Option<&TerminalCopyScope>,
) -> bool {
    current == Some(requested)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;
    use cate_protocol::{
        terminal_rpc::TerminalTextPoint,
        terminal_screen::{Caret, Cell, Metadata, Shape, Size},
    };
    use gpui_kit::{Bounds, point, px, size};

    fn frame() -> Frame {
        Frame {
            cursor: Cursor {
                epoch: EpochId::new("selection-fixture").unwrap(),
                terminal: 1,
                revision: 3,
                viewport: 2,
            },
            size: Size {
                rows: 2,
                cols: 4,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: vec![],
                title: String::new(),
                history_lines: 3,
                scrolled_lines: 3,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Cell::default(); 8],
        }
    }

    #[test]
    fn option_click_walks_the_caret_like_xterm() {
        let mut frame = frame();
        // A scrolled-back view never moves the caret.
        assert_eq!(alt_click_cursor_move(&frame, (1, 1)), None);
        frame.cursor.viewport = 0;
        frame.metadata.caret.col = 2;
        // Normal screen: along the line, wrapping across rows.
        assert_eq!(
            alt_click_cursor_move(&frame, (1, 1)).unwrap(),
            b"\x1b[C".repeat(3)
        );
        assert_eq!(
            alt_click_cursor_move(&frame, (0, 0)).unwrap(),
            b"\x1b[D".repeat(2)
        );
        assert_eq!(alt_click_cursor_move(&frame, (0, 2)), None);
        assert_eq!(alt_click_cursor_move(&frame, (2, 0)), None);
        // Application cursor keys use SS3 arrows.
        frame.metadata.modes = modes::APP_CURSOR;
        assert_eq!(alt_click_cursor_move(&frame, (0, 3)).unwrap(), b"\x1bOC");
        // Alternate screen: rows first, then columns.
        frame.metadata.modes = modes::ALT_SCREEN;
        assert_eq!(
            alt_click_cursor_move(&frame, (1, 0)).unwrap(),
            [b"\x1b[B".as_slice(), b"\x1b[D", b"\x1b[D"].concat()
        );
    }

    #[test]
    fn option_click_on_the_alternate_screen_counts_wrapped_rows_like_xterm() {
        let mut frame = frame();
        frame.cursor.viewport = 0;
        frame.size.rows = 4;
        frame.cells = vec![Cell::default(); 16];
        frame.metadata.modes = modes::ALT_SCREEN;
        // Rows 1-2 form one soft-wrapped line; rows 0 and 3 stand alone.
        frame.cells[7].flags = WRAPLINE;
        let (up, down, left, right) = (b"\x1b[A", b"\x1b[B", b"\x1b[D", b"\x1b[C");
        // Inside one wrapped line the caret walks along it.
        frame.metadata.caret.row = 2;
        frame.metadata.caret.col = 1;
        assert_eq!(
            alt_click_cursor_move(&frame, (1, 3)).unwrap(),
            left.repeat(2)
        );
        // From the wrapped line's second row: back to its first row, one
        // line down, then along row 3.
        assert_eq!(
            alt_click_cursor_move(&frame, (3, 2)).unwrap(),
            [left.repeat(4), down.to_vec(), right.to_vec()].concat()
        );
        // Up past the wrapped line counts it once.
        frame.metadata.caret.row = 3;
        assert_eq!(alt_click_cursor_move(&frame, (0, 1)).unwrap(), up.repeat(2));
        // Into a wrapped line's second row: to its first row, then along it.
        assert_eq!(
            alt_click_cursor_move(&frame, (2, 0)).unwrap(),
            [up.to_vec(), right.repeat(3)].concat()
        );
    }

    #[test]
    fn legacy_terminal_parts_select_the_same_cells_at_unit_and_scaled_geometry() {
        let frame = frame();
        let panel = PanelId::new("selection-panel").unwrap();
        let origin = point(px(53.0), px(29.0));
        for scale in [1.0, 2.0] {
            let bounds = Bounds::new(origin, size(px(40.0 * scale), px(20.0 * scale)));
            let grid = Grid::new(
                origin,
                bounds,
                px(10.0 * scale),
                px(10.0 * scale),
                frame.size,
            );
            let press = origin + point(px(15.0 * scale), px(5.0 * scale));
            let motion = origin + point(px(35.0 * scale), px(15.0 * scale));
            assert_eq!(selection_cell(&frame, grid, press), Some((0, 1)));
            assert_eq!(selection_cell(&frame, grid, motion), Some((1, 3)));
            let mut selection = Selection::new(panel.clone(), &frame, grid, press, 1).unwrap();
            assert!(selection.range(&frame).is_none());
            assert!(selection.extend(&frame, grid, motion));
            let range = selection.range(&frame).unwrap();
            assert_eq!(range.start, TerminalTextPoint { line: -2, col: 1 });
            assert_eq!(range.end, TerminalTextPoint { line: -1, col: 3 });
        }
    }

    #[test]
    fn reverse_terminal_drag_normalizes_wide_cells_and_history_rows() {
        let panel = PanelId::new("selection-panel").unwrap();
        let mut frame = frame();
        frame.cells[1].flags = WIDE_CHAR;
        frame.cells[2].flags = WIDE_CHAR_SPACER;
        let origin = point(px(0.0), px(0.0));
        let bounds = Bounds::new(origin, size(px(40.0), px(20.0)));
        let grid = Grid::new(origin, bounds, px(10.0), px(10.0), frame.size);
        let mut selection =
            Selection::new(panel.clone(), &frame, grid, point(px(33.0), px(14.0)), 1).unwrap();
        assert!(selection.range(&frame).is_none());
        assert!(selection.extend(&frame, grid, point(px(24.0), px(5.0))));
        let result = selection.range(&frame).unwrap();
        assert_eq!(result.start, TerminalTextPoint { line: -2, col: 1 });
        assert_eq!(result.end, TerminalTextPoint { line: -1, col: 3 });
        assert!(selection_cell(&frame, grid, point(px(45.0), px(5.0))).is_none());
        frame.cursor.revision += 1;
        frame.metadata.scrolled_lines += 1;
        frame.metadata.history_lines += 1;
        assert!(selection.matches(&panel, &frame));
        assert_eq!(
            selection.range(&frame).unwrap().start,
            TerminalTextPoint { line: -3, col: 1 }
        );
        // Dropped rows leave the selection; the rest stays selected.
        frame.metadata.scrolled_lines += 2;
        let kept = selection.range(&frame).unwrap();
        assert_eq!(kept.start, TerminalTextPoint { line: -4, col: 0 });
        assert_eq!(kept.end, TerminalTextPoint { line: -4, col: 3 });
        frame.metadata.scrolled_lines += 1;
        assert!(!selection.matches(&panel, &frame));
    }

    #[test]
    fn a_drag_beyond_the_rows_selects_to_the_edge_and_scrolls_faster_further_out() {
        let panel = PanelId::new("selection-panel").unwrap();
        let mut frame = frame();
        let origin = point(px(10.0), px(100.0));
        let bounds = Bounds::new(origin, size(px(40.0), px(20.0)));
        let grid = Grid::new(origin, bounds, px(10.0), px(10.0), frame.size);
        let scroll = |y: f32| grid.drag_scroll(point(px(0.0), px(y)));
        assert_eq!([scroll(100.0), scroll(110.0), scroll(120.0)], [0, 0, 0]);
        assert_eq!([scroll(99.0), scroll(121.0)], [-1, 1]);
        assert_eq!([scroll(75.0), scroll(145.0)], [-8, 8]);
        assert_eq!([scroll(0.0), scroll(900.0)], [-15, 15]);

        let press = point(px(35.0), px(105.0));
        let mut selection = Selection::new(panel, &frame, grid, press, 1).unwrap();
        assert!(selection.extend(&frame, grid, point(px(0.0), px(300.0))));
        // The view moved on while the drag stays below: more rows join.
        frame.cursor.viewport = 0;
        assert!(selection.extend(&frame, grid, point(px(0.0), px(300.0))));
        let range = selection.range(&frame).unwrap();
        assert_eq!(range.start, TerminalTextPoint { line: -2, col: 2 });
        assert_eq!(range.end, TerminalTextPoint { line: 1, col: 3 });
        // Above, it runs back to the first shown cell.
        assert!(selection.extend(&frame, grid, point(px(45.0), px(20.0))));
        frame.cursor.viewport = 3;
        assert!(selection.extend(&frame, grid, point(px(45.0), px(20.0))));
        let range = selection.range(&frame).unwrap();
        assert_eq!(range.start, TerminalTextPoint { line: -3, col: 0 });
        assert_eq!(range.end, TerminalTextPoint { line: -2, col: 2 });
    }

    #[test]
    fn select_all_covers_the_history_and_the_whole_screen() {
        let frame = frame();
        let selection = Selection::all(PanelId::new("all").unwrap(), &frame).unwrap();
        let range = selection.range(&frame).unwrap();
        assert_eq!(range.start, TerminalTextPoint { line: -3, col: 0 });
        assert_eq!(range.end, TerminalTextPoint { line: 1, col: 3 });
    }

    #[test]
    fn wrap_pad_selection_ends_on_the_glyph_that_copy_includes() {
        let panel = PanelId::new("selection-panel").unwrap();
        let mut frame = frame();
        frame.cells[3].flags = LEADING_WIDE_CHAR_SPACER | WRAPLINE;
        frame.cells[4].text = "界".into();
        frame.cells[4].flags = WIDE_CHAR;
        frame.cells[5].flags = WIDE_CHAR_SPACER;
        let origin = point(px(0.0), px(0.0));
        let bounds = Bounds::new(origin, size(px(40.0), px(20.0)));
        let grid = Grid::new(origin, bounds, px(10.0), px(10.0), frame.size);
        let mut selection =
            Selection::new(panel, &frame, grid, point(px(25.0), px(5.0)), 1).unwrap();

        assert!(selection.extend(&frame, grid, point(px(35.0), px(5.0))));
        let range = selection.range(&frame).unwrap();
        assert_eq!(range.start, TerminalTextPoint { line: -2, col: 2 });
        assert_eq!(range.end, TerminalTextPoint { line: -1, col: 0 });
        assert!(!selection.extend(&frame, grid, point(px(15.0), px(15.0))));

        frame.cells[7].flags = LEADING_WIDE_CHAR_SPACER | WRAPLINE;
        assert!(selection_cell(&frame, grid, point(px(35.0), px(15.0))).is_none());
    }

    #[test]
    fn deliberate_terminal_drag_inside_one_cell_selects_only_that_cell() {
        let panel = PanelId::new("selection-panel").unwrap();
        let frame = frame();
        let origin = point(px(0.0), px(0.0));
        let bounds = Bounds::new(origin, size(px(40.0), px(20.0)));
        let grid = Grid::new(origin, bounds, px(10.0), px(10.0), frame.size);
        let mut selection =
            Selection::new(panel, &frame, grid, point(px(11.0), px(3.0)), 1).unwrap();
        assert!(!selection.extend(&frame, grid, point(px(12.0), px(3.0))));
        assert!(selection.range(&frame).is_none());
        assert!(selection.extend(&frame, grid, point(px(15.0), px(3.0))));
        let range = selection.range(&frame).unwrap();
        assert_eq!(range.start, TerminalTextPoint { line: -2, col: 1 });
        assert_eq!(range.start, range.end);
    }

    #[test]
    fn double_click_selects_wrapped_wide_words_and_drag_keeps_whole_words() {
        let mut frame = frame();
        for (cell, text) in frame
            .cells
            .iter_mut()
            .zip(["q", " ", "界", " ", "e\u{301}", "/", "x", ")"])
        {
            cell.text = text.into();
        }
        frame.cells[2].flags = WIDE_CHAR;
        frame.cells[3].flags = WIDE_CHAR_SPACER | WRAPLINE;
        let panel = PanelId::new("selection-panel").unwrap();
        let origin = point(px(0.0), px(0.0));
        let bounds = Bounds::new(origin, size(px(40.0), px(20.0)));
        let grid = Grid::new(origin, bounds, px(10.0), px(10.0), frame.size);
        let mut selection =
            Selection::new(panel, &frame, grid, point(px(35.0), px(5.0)), 2).unwrap();
        let word = selection.range(&frame).unwrap();
        assert_eq!(word.start, TerminalTextPoint { line: -2, col: 2 });
        assert_eq!(word.end, TerminalTextPoint { line: -1, col: 2 });
        assert!(selection.extend(&frame, grid, point(px(5.0), px(5.0))));
        let extended = selection.range(&frame).unwrap();
        assert_eq!(extended.start, TerminalTextPoint { line: -2, col: 0 });
        assert_eq!(extended.end, word.end);
        assert!(selection.extend(&frame, grid, point(px(38.0), px(5.0))));
        assert_eq!(selection.range(&frame), Some(word));

        frame.cells[3].flags &= !WRAPLINE;
        assert_eq!(word_bounds(&frame, (1, 0)), Some(((1, 0), (1, 2))));
        assert_eq!(word_bounds(&frame, (1, 3)), Some(((1, 3), (1, 3))));
    }

    #[test]
    fn double_click_stops_at_wide_separators_and_their_padding() {
        let mut same_row = frame();
        same_row.cells[0].text = "a".into();
        same_row.cells[1].text = "\u{3000}".into();
        same_row.cells[1].flags = WIDE_CHAR;
        same_row.cells[2].flags = WIDE_CHAR_SPACER;
        same_row.cells[3].text = "b".into();
        assert_eq!(word_bounds(&same_row, (0, 0)), Some(((0, 0), (0, 0))));
        assert_eq!(word_bounds(&same_row, (0, 3)), Some(((0, 3), (0, 3))));

        let mut wrapped = frame();
        wrapped.cells[2].text = "a".into();
        wrapped.cells[3].flags = LEADING_WIDE_CHAR_SPACER | WRAPLINE;
        wrapped.cells[4].text = "界".into();
        wrapped.cells[4].flags = WIDE_CHAR | HIDDEN;
        wrapped.cells[5].flags = WIDE_CHAR_SPACER;
        wrapped.cells[6].text = "b".into();
        assert_eq!(word_bounds(&wrapped, (0, 2)), Some(((0, 2), (0, 2))));
        assert_eq!(word_bounds(&wrapped, (1, 2)), Some(((1, 2), (1, 2))));
    }

    #[test]
    fn triple_click_selects_wrapped_lines_and_drag_keeps_whole_lines() {
        let mut frame = frame();
        frame.size.rows = 4;
        frame.cells.resize(16, Cell::default());
        frame.cells[3].flags = WRAPLINE;
        frame.cells[15].flags = WRAPLINE;
        let panel = PanelId::new("selection-panel").unwrap();
        let origin = point(px(0.0), px(0.0));
        let bounds = Bounds::new(origin, size(px(40.0), px(40.0)));
        let grid = Grid::new(origin, bounds, px(10.0), px(10.0), frame.size);
        let mut selection =
            Selection::new(panel.clone(), &frame, grid, point(px(15.0), px(15.0)), 3).unwrap();
        let wrapped = selection.range(&frame).unwrap();
        assert_eq!(wrapped.kind, TerminalSelectionKind::Lines);
        assert_eq!(wrapped.start, TerminalTextPoint { line: -2, col: 0 });
        assert_eq!(wrapped.end, TerminalTextPoint { line: -1, col: 3 });
        assert!(!selection.extend(&frame, grid, point(px(25.0), px(5.0))));
        assert!(selection.extend(&frame, grid, point(px(15.0), px(25.0))));
        let across_hard_break = selection.range(&frame).unwrap();
        assert_eq!(across_hard_break.start, wrapped.start);
        assert_eq!(across_hard_break.end, TerminalTextPoint { line: 0, col: 3 });

        let mut selection =
            Selection::new(panel, &frame, grid, point(px(25.0), px(25.0)), 3).unwrap();
        assert!(selection.extend(&frame, grid, point(px(25.0), px(15.0))));
        assert_eq!(selection.range(&frame), Some(across_hard_break));
        assert!(selection.extend(&frame, grid, point(px(15.0), px(35.0))));
        let clipped_wrap = selection.range(&frame).unwrap();
        assert_eq!(clipped_wrap.start, TerminalTextPoint { line: 0, col: 0 });
        assert_eq!(clipped_wrap.end, TerminalTextPoint { line: 1, col: 3 });
    }

    #[test]
    fn copy_follows_the_selection_after_focus_moves_away() {
        let left = PanelId::new("left").unwrap();
        let right = PanelId::new("right").unwrap();
        // Only the panel holding the settled selection has a copy scope.
        let holding = |selected: &PanelId| {
            let selected = selected.clone();
            move |panel: &PanelId| (*panel == selected).then(|| panel.clone())
        };
        // Selecting in the focused pane copies from it.
        assert_eq!(
            copy_source(Some(&right), Some(&right), holding(&right)),
            Some(right.clone())
        );
        // Clicking away or rearranging drops terminal focus; copy still
        // comes from the pane holding the selection.
        assert_eq!(
            copy_source(None, Some(&left), holding(&left)),
            Some(left.clone())
        );
        // Re-focusing the node lands on its other pane, which has no
        // selection: copy still answers from the selection holder.
        assert_eq!(
            copy_source(Some(&right), Some(&left), holding(&left)),
            Some(left.clone())
        );
        // A new selection replaces the old one, so the other pane's stale
        // text is never returned.
        assert_eq!(
            copy_source(Some(&right), Some(&right), holding(&right)),
            Some(right.clone())
        );
        assert_eq!(copy_source(Some(&left), None, holding(&right)), None);
    }

    #[test]
    fn terminal_copy_requires_the_displayed_selection_scope() {
        let requested = TerminalCopyScope {
            panel: PanelId::new("selection-panel").unwrap(),
            epoch: frame().cursor.epoch,
            terminal: 1,
            selection: TerminalAnchoredSelection {
                generation: 0,
                start: TerminalAbsolutePoint { line: 1, col: 1 },
                end: TerminalAbsolutePoint { line: 2, col: 3 },
                kind: TerminalSelectionKind::Linear,
            },
        };
        assert!(copy_scope_is_current(&requested, Some(&requested)));
        assert!(!copy_scope_is_current(&requested, None));
        let mut changed = requested.clone();
        changed.selection.generation += 1;
        assert!(!copy_scope_is_current(&requested, Some(&changed)));
        let mut changed = requested.clone();
        changed.terminal += 1;
        assert!(!copy_scope_is_current(&requested, Some(&changed)));
        let mut changed = requested.clone();
        changed.selection.end.col -= 1;
        assert!(!copy_scope_is_current(&requested, Some(&changed)));
    }

    #[test]
    fn terminal_selection_leaves_unmodified_mouse_tracking_to_the_terminal() {
        let mut frame = frame();
        frame.cursor.viewport = 0;
        frame.metadata.modes = modes::MOUSE_DRAG;
        let mut event = MouseDownEvent {
            button: MouseButton::Left,
            ..Default::default()
        };
        assert!(!permits_selection(&frame, &event, true));
        assert!(permits_selection(&frame, &event, false));
        event.modifiers.shift = true;
        assert!(permits_selection(&frame, &event, true));
        event.modifiers.shift = false;
        frame.cursor.viewport = 2;
        assert!(permits_selection(&frame, &event, true));
        event.first_mouse = true;
        assert!(!permits_selection(&frame, &event, true));
    }
}
