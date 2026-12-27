//! Writes the screen as output a terminal of the same size draws it from.

use alacritty_terminal::{
    Term,
    grid::{Cursor, Dimensions, Grid},
    index::{Column, Line},
    term::{
        TermMode,
        cell::{Cell, Flags, Hyperlink},
    },
    vte::ansi::{CharsetIndex, Color, CursorShape, NamedColor, StandardCharset},
};
use std::io::Write;

/// Flags a cell shows. The others say how it lies in its row.
const STYLE: Flags = Flags::from_bits_truncate(
    Flags::INVERSE.bits()
        | Flags::BOLD.bits()
        | Flags::ITALIC.bits()
        | Flags::DIM.bits()
        | Flags::HIDDEN.bits()
        | Flags::STRIKEOUT.bits()
        | Flags::ALL_UNDERLINES.bits(),
);

#[derive(Clone, Copy, PartialEq)]
struct Style {
    foreground: Color,
    background: Color,
    underline: Option<Color>,
    flags: Flags,
}

impl Style {
    const PLAIN: Self = Self {
        foreground: Color::Named(NamedColor::Foreground),
        background: Color::Named(NamedColor::Background),
        underline: None,
        flags: Flags::empty(),
    };

    fn of(cell: &Cell) -> Self {
        Self {
            foreground: cell.fg,
            background: cell.bg,
            underline: cell.underline_color(),
            flags: cell.flags & STYLE,
        }
    }
}

struct Writer {
    out: Vec<u8>,
    style: Style,
    link: Option<Hyperlink>,
}

impl Writer {
    fn text(&mut self, text: &str) {
        self.out.extend_from_slice(text.as_bytes());
    }

    fn to(&mut self, line: usize, column: usize) {
        let _ = write!(self.out, "\x1b[{};{}H", line + 1, column + 1);
    }

    fn style(&mut self, style: Style) {
        if self.style == style {
            return;
        }
        self.style = style;
        self.text("\x1b[0");
        for (flag, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::UNDERLINE, "4"),
            (Flags::DOUBLE_UNDERLINE, "4:2"),
            (Flags::UNDERCURL, "4:3"),
            (Flags::DOTTED_UNDERLINE, "4:4"),
            (Flags::DASHED_UNDERLINE, "4:5"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKEOUT, "9"),
        ] {
            if style.flags.contains(flag) {
                let _ = write!(self.out, ";{code}");
            }
        }
        self.color(style.foreground, 30);
        self.color(style.background, 40);
        match style.underline {
            Some(Color::Indexed(index)) => {
                let _ = write!(self.out, ";58;5;{index}");
            }
            Some(Color::Spec(rgb)) => {
                let _ = write!(self.out, ";58;2;{};{};{}", rgb.r, rgb.g, rgb.b);
            }
            _ => {}
        }
        self.text("m");
    }

    /// `base` is 30 for the foreground and 40 for the background.
    fn color(&mut self, color: Color, base: usize) {
        let _ = match color {
            Color::Named(named) => match named as usize {
                index @ 0..8 => write!(self.out, ";{}", base + index),
                index @ 8..16 => write!(self.out, ";{}", base + 60 + index - 8),
                // The dim colors are the plain ones, drawn dim.
                index @ 259..267 => write!(self.out, ";{}", base + index - 259),
                _ => Ok(()),
            },
            Color::Indexed(index) => write!(self.out, ";{};5;{index}", base + 8),
            Color::Spec(rgb) => {
                write!(self.out, ";{};2;{};{};{}", base + 8, rgb.r, rgb.g, rgb.b)
            }
        };
    }

    fn link(&mut self, link: Option<Hyperlink>) {
        if self.link == link {
            return;
        }
        match &link {
            Some(link) => {
                let clean = |text: &str| {
                    text.chars()
                        .filter(|character| !character.is_control())
                        .collect::<String>()
                };
                let id = clean(link.id()).replace([';', ':'], "");
                // The parser numbers links that came without an id.
                let id = if id.ends_with("_alacritty") {
                    String::new()
                } else {
                    format!("id={id}")
                };
                let uri = clean(link.uri());
                let _ = write!(self.out, "\x1b]8;{id};{uri}\x1b\\");
            }
            None => self.text("\x1b]8;;\x1b\\"),
        }
        self.link = link;
    }

    fn cell(&mut self, cell: &Cell) {
        self.style(Style::of(cell));
        self.link(cell.hyperlink());
        let character = if cell.c.is_control() { ' ' } else { cell.c };
        let mut bytes = [0; 4];
        self.text(character.encode_utf8(&mut bytes));
        for mark in cell.zerowidth().into_iter().flatten() {
            if !mark.is_control() {
                self.text(mark.encode_utf8(&mut bytes));
            }
        }
    }

    /// The cells of one row, up to the last that shows something, or all of
    /// a row that goes on in the next one.
    fn row(&mut self, grid: &Grid<Cell>, line: i32, at_least: usize) {
        let row = &grid[Line(line)];
        let columns = grid.columns();
        let wraps = row[Column(columns - 1)].flags.contains(Flags::WRAPLINE);
        let mut end = columns;
        if !wraps {
            while end > at_least {
                let cell = &row[Column(end - 1)];
                let blank =
                    cell.c == ' ' && Style::of(cell) == Style::PLAIN && cell.hyperlink().is_none();
                if !blank {
                    break;
                }
                end -= 1;
            }
        }
        let mut column = 0;
        while column < end {
            let cell = &row[Column(column)];
            // Editing inside a row can part the two halves of a wide
            // character; a half alone is written as a blank, which keeps the
            // cells after it in their columns.
            let paired = cell.flags.contains(Flags::WIDE_CHAR)
                && column + 1 < columns
                && row[Column(column + 1)]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER);
            if paired {
                self.cell(cell);
                column += 2;
                continue;
            }
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
            {
                let mut half = cell.clone();
                half.c = ' ';
                self.cell(&half);
            } else {
                self.cell(cell);
            }
            column += 1;
        }
        // Wrapping into a row filled it with the pen of its first cell.
        if at_least > 0 && end < columns {
            self.link(None);
            self.style(Style::PLAIN);
            self.text("\x1b[K");
        }
    }

    fn pen(&mut self, cursor: &Cursor<Cell>) {
        self.style(Style::of(&cursor.template));
        self.link(cursor.template.hyperlink());
    }

    /// Leaves the cursor where it is in `grid`, also past the last column,
    /// where only writing that column again puts it.
    fn cursor(&mut self, grid: &Grid<Cell>, cursor: &Cursor<Cell>, top: i32) {
        // A saved cursor may lie outside a grid that shrank since.
        let line = cursor.point.line.0.min(grid.screen_lines() as i32 - 1);
        let mut column = cursor.point.column.0.min(grid.columns() - 1);
        let row = (line - top).max(0) as usize;
        if !cursor.input_needs_wrap {
            self.to(row, column);
            return;
        }
        let cells = &grid[Line(line)];
        if column > 0
            && cells[Column(column)]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        {
            column -= 1;
        }
        self.to(row, column);
        self.cell(&cells[Column(column)]);
    }

    fn keyboard(&mut self, stack: &[alacritty_terminal::vte::ansi::KeyboardModes]) {
        for modes in stack {
            let _ = write!(self.out, "\x1b[>{}u", modes.bits());
        }
    }
}

pub(super) fn serialize<T>(term: &Term<T>, scrollback: u16) -> Vec<u8> {
    let mode = *term.mode();
    let state = term.replay_state();
    let alternate = mode.contains(TermMode::ALT_SCREEN);
    let primary = if alternate {
        state.inactive_grid
    } else {
        term.grid()
    };
    let mut writer = Writer {
        out: Vec::new(),
        style: Style::PLAIN,
        link: None,
    };
    let rows = primary.screen_lines() as i32;
    let history = primary.history_size().min(usize::from(scrollback)) as i32;
    let mut wrapped = false;
    for line in -history..rows {
        if line > -history && !wrapped {
            // A new line takes the pen's background.
            writer.link(None);
            writer.style(Style::PLAIN);
            writer.text("\r\n");
        }
        writer.row(primary, line, usize::from(wrapped));
        wrapped = primary[Line(line)][Column(primary.columns() - 1)]
            .flags
            .contains(Flags::WRAPLINE);
    }
    writer.link(None);
    writer.style(Style::PLAIN);
    if alternate {
        // Entering keeps this cursor and pen, which leaving restores.
        writer.keyboard(state.inactive_keyboard_modes);
        writer.cursor(primary, &primary.cursor, 0);
        writer.pen(&primary.cursor);
        writer.text("\x1b[?1049h");
        writer.link(None);
        writer.style(Style::PLAIN);
        // Entering cleared the screen with the pen's background.
        writer.text("\x1b[2J");
        for line in 0..rows {
            writer.to(line as usize, 0);
            writer.row(term.grid(), line, 0);
            writer.link(None);
            writer.style(Style::PLAIN);
        }
    }
    let grid = term.grid();
    let region = state.scroll_region;
    if region.start.0 != 0 || region.end.0 != rows {
        // A region below the screen is empty, and set by naming rows past it.
        let (top, bottom) = (region.start.0 + 1, region.end.0);
        let _ = write!(writer.out, "\x1b[{top};{}r", bottom.max(top + 1));
    }
    let columns = grid.columns();
    if state.tabstops != (0..columns).step_by(8).collect::<Vec<_>>() {
        writer.text("\x1b[3g");
        for column in state.tabstops {
            writer.to(0, column);
            writer.text("\x1bH");
        }
    }
    let saved = &grid.saved_cursor;
    if saved.point != Default::default() || Style::of(&saved.template) != Style::PLAIN {
        writer.cursor(grid, saved, 0);
        writer.pen(saved);
        writer.text("\x1b7");
    }
    writer.keyboard(state.keyboard_modes);
    let colors = term.colors();
    for index in 0..259 {
        if let Some(rgb) = colors[index] {
            let spec = format!("rgb:{:02x}/{:02x}/{:02x}", rgb.r, rgb.g, rgb.b);
            let _ = match index {
                0..256 => write!(writer.out, "\x1b]4;{index};{spec}\x1b\\"),
                _ => write!(writer.out, "\x1b]{};{spec}\x1b\\", index - 246),
            };
        }
    }
    let top = if mode.contains(TermMode::ORIGIN) {
        writer.text("\x1b[?6h");
        region.start.0
    } else {
        0
    };
    writer.cursor(grid, &grid.cursor, top);
    writer.pen(&grid.cursor);
    for (flag, sequence) in [
        (TermMode::APP_CURSOR, "\x1b[?1h"),
        (TermMode::APP_KEYPAD, "\x1b="),
        (TermMode::MOUSE_X10, "\x1b[?9h"),
        (TermMode::MOUSE_REPORT_CLICK, "\x1b[?1000h"),
        (TermMode::MOUSE_DRAG, "\x1b[?1002h"),
        (TermMode::MOUSE_MOTION, "\x1b[?1003h"),
        (TermMode::UTF8_MOUSE, "\x1b[?1005h"),
        (TermMode::SGR_MOUSE, "\x1b[?1006h"),
        (TermMode::BRACKETED_PASTE, "\x1b[?2004h"),
        (TermMode::LINE_FEED_NEW_LINE, "\x1b[20h"),
        (TermMode::INSERT, "\x1b[4h"),
    ] {
        if mode.contains(flag) {
            writer.text(sequence);
        }
    }
    for (flag, sequence) in [
        (TermMode::LINE_WRAP, "\x1b[?7l"),
        (TermMode::ALTERNATE_SCROLL, "\x1b[?1007l"),
        (TermMode::SHOW_CURSOR, "\x1b[?25l"),
    ] {
        if !mode.contains(flag) {
            writer.text(sequence);
        }
    }
    if let Some(style) = state.cursor_style {
        let shape = match style.shape {
            CursorShape::Underline => 3,
            CursorShape::Beam => 5,
            _ => 1,
        };
        let _ = write!(
            writer.out,
            "\x1b[{} q",
            shape + usize::from(!style.blinking)
        );
    }
    let charsets = grid.cursor.charsets;
    for (index, introducer) in [
        (CharsetIndex::G0, "("),
        (CharsetIndex::G1, ")"),
        (CharsetIndex::G2, "*"),
        (CharsetIndex::G3, "+"),
    ] {
        if charsets[index] == StandardCharset::SpecialCharacterAndLineDrawing {
            let _ = write!(writer.out, "\x1b{introducer}0");
        }
    }
    if state.active_charset == CharsetIndex::G1 {
        writer.text("\x0e");
    }
    writer.out
}
