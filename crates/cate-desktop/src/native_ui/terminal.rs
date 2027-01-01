use super::{
    design::{self, ActiveCateTheme},
    terminal_fit,
    terminal_pointer::Grid,
    terminal_settings,
};
use cate_protocol::terminal_rpc::{LaunchPalette, TerminalSelection};
use cate_protocol::terminal_screen::{
    Cell, Color, Frame, Shape, Size,
    attributes::{
        BOLD, DIM, HIDDEN, INVERSE, ITALIC, LEADING_WIDE_CHAR_SPACER, STRIKEOUT, UNDERCURL,
        UNDERLINE, WIDE_CHAR, WIDE_CHAR_SPACER,
    },
    modes::SHOW_CURSOR,
};
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, Empty, FocusHandle, Font, FontStyle, FontWeight,
    Global, Hsla, IntoElement, LineLayout, Pixels, Point, Render, StrikethroughStyle, Styled,
    TextRun, UnderlineStyle, Window, canvas, fill, font, point, px, rgb, size, underline_y_offset,
};
use std::{
    cell::{Cell as LocalCell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::Arc,
};

const FOREGROUND: u16 = 256;
const BACKGROUND: usize = 257;
const CURSOR: usize = 258;
/// Legacy draws the grid against the edges of its box.
const PADDING: f32 = 0.0;

/// One terminal's screen, painted again only when it is notified: its canvas
/// is painted again without it, and repeats what it painted last.
#[derive(Default)]
pub(super) struct ScreenView(Option<Box<dyn FnOnce() -> AnyElement>>);

impl ScreenView {
    /// What to paint should this view be painted in the frame being built.
    pub(super) fn set(&mut self, draw: impl FnOnce() -> AnyElement + 'static) {
        self.0 = Some(Box::new(draw));
    }
}

impl Render for ScreenView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0
            .take()
            .map_or_else(|| Empty.into_any_element(), |draw| draw())
    }
}

/// Render a frame from the client's validated terminal screen projection.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is an independent input of the GPUI canvas element"
)]
pub(super) fn screen(
    frame: Arc<Frame>,
    highlight: Option<TerminalSelection>,
    selection: Option<TerminalSelection>,
    link_hover: Option<Range<usize>>,
    geometry: Rc<LocalCell<Option<Grid>>>,
    // The painted space of the screen with the agent status line.
    area: Rc<LocalCell<Bounds<Pixels>>>,
    fitted: impl Fn(Size, &mut App) + 'static,
    // How much of it to draw, none while it is not to be shown; told whether
    // its grid is the panel's.
    reveal: impl Fn(bool, &mut Window, &mut App) -> Option<f32> + 'static,
    // The columns and rows the panel's size gives it on a canvas.
    panel_grid: Option<(u16, u16)>,
    // The canvas focus while this is its focused terminal.
    focus: Option<FocusHandle>,
    install_input: impl FnOnce(Bounds<Pixels>, &mut Window, &App) + 'static,
) -> impl IntoElement {
    let program_blinks = frame.metadata.caret.blinking;
    canvas(
        move |_, window, cx| {
            let mut glyphs = glyphs(window, cx);
            // Like xterm, an unfocused terminal shows a steady outline caret.
            glyphs.focused = focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window) && window.is_window_active());
            let blinking = glyphs.focused && program_blinks;
            glyphs.caret_on = !blinking || terminal_settings::blink_phase(window, cx);
            glyphs
        },
        move |bounds, mut glyphs, window, cx| {
            let fit = terminal_fit::fit_size(
                area.get().size,
                glyphs.advance,
                px(glyphs.row_height),
                px(PADDING),
                window.layout_scale_factor(),
            );
            // A canvas panel's grid follows from its size, whatever the
            // letters here measure.
            let fit = fit.map(|fit| match panel_grid {
                Some((cols, rows)) => {
                    let size = Size { cols, rows, ..fit };
                    if size.cells().is_some() { size } else { fit }
                }
                None => fit,
            });
            let shown = reveal(
                fit.is_none_or(|fit| (fit.cols, fit.rows) == (frame.size.cols, frame.size.rows)),
                window,
                cx,
            );
            if let Some(fit) = fit {
                fitted(fit, cx);
            }
            let Some(shown) = shown else {
                window.paint_quad(gpui_kit::fill(
                    bounds,
                    color(frame.metadata.palette[BACKGROUND]),
                ));
                geometry.set(None);
                // Typing and composing reach it already.
                install_input(
                    Bounds::new(bounds.origin, size(glyphs.advance, px(glyphs.row_height))),
                    window,
                    cx,
                );
                return;
            };
            // A grid larger than the panel (another client's size) shrinks to
            // fit it, as the legacy view did.
            let (across, down) = panel_scale(
                panel_grid.is_some(),
                (bounds.size.width.as_f32(), bounds.size.height.as_f32()),
                (usize::from(frame.size.cols), usize::from(frame.size.rows)),
                (glyphs.advance.as_f32(), glyphs.row_height),
                fit.is_some_and(|fit| (fit.cols, fit.rows) == (frame.size.cols, frame.size.rows)),
            );
            glyphs.advance *= across;
            glyphs.row_height *= down;
            glyphs.font_size *= down;
            let (advance, row_height) = (glyphs.advance, glyphs.row_height);
            let background = color(frame.metadata.palette[BACKGROUND]);
            paint(
                &frame,
                (highlight.as_ref(), selection.as_ref()),
                link_hover.as_ref(),
                glyphs,
                bounds,
                &geometry,
                window,
                cx,
            );
            // Fading in from its background.
            if shown < 1.0 {
                window.paint_quad(fill(bounds, background.opacity(1.0 - shown)));
            }
            if geometry.get().is_some() {
                let caret = &frame.metadata.caret;
                let origin = bounds.origin
                    + point(
                        px(PADDING) + advance * f32::from(caret.col),
                        px(PADDING + row_height * f32::from(caret.row)),
                    );
                install_input(
                    Bounds::new(origin, size(advance, px(row_height))),
                    window,
                    cx,
                );
            }
        },
    )
    .size_full()
}

/// The frame at `scale` of its size, for a terminal another screen holds: cut
/// off where it does not fit, with its last written row kept in view.
pub(super) fn preview(frame: Arc<Frame>, scale: f32) -> impl IntoElement {
    canvas(
        |_, window, cx| {
            let mut glyphs = glyphs(window, cx);
            glyphs.caret_on = true;
            glyphs
        },
        move |bounds, mut glyphs, window, cx| {
            glyphs.advance *= scale;
            glyphs.row_height *= scale;
            glyphs.font_size *= scale;
            let cols = usize::from(frame.size.cols).max(1);
            let written = frame
                .cells
                .chunks(cols)
                .rposition(|row| row.iter().any(has_glyph))
                .unwrap_or(0)
                .max(usize::from(frame.metadata.caret.row));
            let row_height = glyphs.row_height;
            let up = (px((written + 1) as f32 * row_height) - bounds.size.height).max(px(0.0));
            let width = px(PADDING * 2.0) + glyphs.advance * cols as f32;
            let height = px(PADDING * 2.0 + row_height * f32::from(frame.size.rows));
            let whole = Bounds::new(
                bounds.origin - point(px(PADDING), px(PADDING) + up),
                size(width, height),
            );
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(
                    &frame,
                    (None, None),
                    None,
                    glyphs,
                    whole,
                    &LocalCell::new(None),
                    window,
                    cx,
                );
            });
        },
    )
    .size_full()
}

/// What this device's settings and the app theme draw terminals with.
fn glyphs(window: &mut Window, cx: &mut App) -> Glyphs {
    let font = font(terminal_settings::CODE_FONT_FAMILY);
    // The device UI scale sizes the font and so the cell metrics.
    let font_size = terminal_settings::CODE_FONT_SIZE * design::ui_scale(cx);
    let sample = window.text_system().shape_line(
        "M".into(),
        px(font_size),
        &[TextRun {
            len: 1,
            font: font.clone(),
            ..Default::default()
        }],
        None,
    );
    Glyphs {
        selection: cx.cate().terminal.selection,
        font,
        advance: sample.width(),
        font_size,
        row_height: terminal_settings::row_height(font_size),
        contrast: terminal_settings::MINIMUM_CONTRAST,
        caret_on: true,
        focused: false,
    }
}

/// How this device's terminal settings and the app theme draw a frame.
struct Glyphs {
    selection: Hsla,
    font: Font,
    advance: Pixels,
    font_size: f32,
    row_height: f32,
    contrast: f32,
    /// False while a blinking caret is in its hidden phase.
    caret_on: bool,
    focused: bool,
}

#[expect(
    clippy::too_many_arguments,
    reason = "paint state forwarded from the canvas closure of screen"
)]
fn paint(
    frame: &Frame,
    (highlight, selection): (Option<&TerminalSelection>, Option<&TerminalSelection>),
    link_hover: Option<&Range<usize>>,
    glyphs: Glyphs,
    bounds: Bounds<Pixels>,
    geometry: &LocalCell<Option<Grid>>,
    window: &mut Window,
    cx: &mut App,
) {
    let Glyphs {
        selection: selection_color,
        font,
        advance,
        font_size,
        row_height,
        contrast,
        caret_on,
        focused,
    } = glyphs;
    let caret_shape = match frame.metadata.caret.shape {
        Shape::Block if !focused => Shape::HollowBlock,
        shape => shape,
    };
    geometry.set(None);
    let cols = usize::from(frame.size.cols);
    if cols == 0 || advance <= px(0.0) {
        return;
    }
    let clipped = window.content_mask().bounds.intersect(&bounds);
    if clipped.size.width <= px(0.0) || clipped.size.height <= px(0.0) {
        return;
    }
    let grid = bounds.origin + point(px(PADDING), px(PADDING));
    geometry.set(Some(Grid::new(
        grid,
        clipped,
        advance,
        px(row_height),
        frame.size,
    )));
    let rows = intersecting_cells(
        (clipped.origin.y - grid.y).as_f32(),
        (clipped.bottom() - grid.y).as_f32(),
        row_height,
        usize::from(frame.size.rows),
    );
    let columns = intersecting_cells(
        (clipped.origin.x - grid.x).as_f32(),
        (clipped.right() - grid.x).as_f32(),
        advance.as_f32(),
        cols,
    );

    let shapes = Rc::clone(&cx.default_global::<CellShapes>().0);
    let palette = &frame.metadata.palette;
    let background = palette[BACKGROUND];
    let caret = frame.metadata.caret;
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, color(background)));
        if columns.is_empty() {
            return;
        }
        for row in rows {
            let Some(cells) = frame.cells.get(row * cols..(row + 1) * cols) else {
                break;
            };
            let y = grid.y + px(row as f32 * row_height);
            let at = |column: usize| point(grid.x + advance * column as f32, y);
            let mut start = columns.start;
            while start < columns.end {
                let fill_color = cell_colors(&cells[start], palette).1;
                let mut end = start + 1;
                while end < columns.end && cell_colors(&cells[end], palette).1 == fill_color {
                    end += 1;
                }
                if fill_color != background {
                    let bounds = Bounds::new(
                        at(start),
                        size(advance * (end - start) as f32, px(row_height)),
                    );
                    window.paint_quad(fill(bounds, color(fill_color)));
                }
                start = end;
            }
            let matched = highlight.and_then(|selection| match_columns(selection, row, frame));
            let selected = selection.and_then(|selection| match_columns(selection, row, frame));
            for (range, background) in [
                (&matched, Hsla::from(rgb(0xffc857))),
                (&selected, selection_color),
            ] {
                if let Some(range) = range {
                    let bounds = Bounds::new(
                        at(range.start),
                        size(advance * range.len() as f32, px(row_height)),
                    );
                    window.paint_quad(fill(bounds, background));
                }
            }
            let caret_column = if caret_on
                && frame.cursor.viewport == 0
                && frame.metadata.modes & SHOW_CURSOR != 0
                && caret.shape != Shape::Hidden
                && usize::from(caret.row) == row
            {
                let column = usize::from(caret.col);
                let column = if cells[column].flags & WIDE_CHAR_SPACER != 0 && column > 0 {
                    column - 1
                } else {
                    column
                };
                let width = cell_span(cells, column);
                let rect = Bounds::new(at(column), size(advance * width as f32, px(row_height)));
                paint_caret(rect, caret_shape, color(palette[CURSOR]), window);
                Some(column)
            } else {
                None
            };
            // The glyphs of a row share one layer; each is still clipped to
            // its own cell.
            let row_bounds = Bounds::new(at(0), size(advance * cols as f32, px(row_height)));
            window.paint_layer(row_bounds, |window| {
                // Neighbours mostly share their colors, and contrast is costly.
                let mut contrasted: Option<(CellColors, Hsla)> = None;
                for column in columns.start.saturating_sub(1)..columns.end {
                    let cell = &cells[column];
                    let span = cell_span(cells, column);
                    if column + span <= columns.start || !has_glyph(cell) {
                        continue;
                    }
                    let colors = cell_colors(cell, palette);
                    let foreground = if caret_shape == Shape::Block && caret_column == Some(column)
                    {
                        color(colors.1)
                    } else if matched
                        .as_ref()
                        .is_some_and(|range| range.contains(&column))
                    {
                        color([24, 17, 0])
                    } else if let Some((_, known)) = contrasted.filter(|(pair, _)| *pair == colors)
                    {
                        known
                    } else {
                        let value =
                            color(terminal_settings::contrasted(colors.0, colors.1, contrast));
                        contrasted = Some((colors, value));
                        value
                    };
                    let hovered =
                        link_hover.is_some_and(|cells| cells.contains(&(row * cols + column)));
                    let underline =
                        (hovered || cell.flags & (UNDERLINE | UNDERCURL) != 0).then(|| {
                            UnderlineStyle {
                                thickness: px(1.0),
                                color: Some(
                                    cell.underline
                                        .filter(|_| !hovered)
                                        .map_or(foreground, |value| color(resolve(value, palette))),
                                ),
                                wavy: !hovered && cell.flags & UNDERCURL != 0,
                            }
                        });
                    let strikethrough = (cell.flags & STRIKEOUT != 0).then(|| StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(foreground),
                    });
                    let style = usize::from(cell.flags & BOLD != 0)
                        | usize::from(cell.flags & ITALIC != 0) << 1;
                    let line = shapes.borrow_mut().get(&cell.text, font_size, style, || {
                        let mut font = font.clone();
                        if style & 1 != 0 {
                            font.weight = FontWeight::BOLD;
                        }
                        if style & 2 != 0 {
                            font.style = FontStyle::Italic;
                        }
                        window.text_system().layout_line(
                            &cell.text,
                            px(font_size),
                            &[TextRun {
                                len: cell.text.len(),
                                font,
                                ..Default::default()
                            }],
                            None,
                        )
                    });
                    let origin = at(column);
                    let bounds = Bounds::new(origin, size(advance * span as f32, px(row_height)));
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        paint_cell(
                            &line,
                            origin,
                            px(row_height),
                            foreground,
                            underline,
                            strikethrough,
                            window,
                        );
                    });
                }
            });
        }
    });
}

/// What one cell's glyphs and lines look like, placed as a shaped line of
/// its own paints them.
fn paint_cell(
    line: &LineLayout,
    origin: Point<Pixels>,
    row_height: Pixels,
    color: Hsla,
    underline: Option<UnderlineStyle>,
    strikethrough: Option<StrikethroughStyle>,
    window: &mut Window,
) {
    let baseline = (row_height - line.ascent - line.descent) / 2. + line.ascent;
    let mut first = None;
    for run in &line.runs {
        for glyph in &run.glyphs {
            let x = origin.x + glyph.position.x;
            first.get_or_insert(x);
            let at = point(x, origin.y + baseline + glyph.position.y);
            let _ = if glyph.is_emoji {
                window.paint_emoji(at, run.font_id, glyph.id, line.font_size)
            } else {
                window.paint_glyph(at, run.font_id, glyph.id, line.font_size, color)
            };
        }
    }
    let Some(x) = first else {
        return;
    };
    if let Some(style) = underline {
        let y = origin.y + underline_y_offset(row_height, line.ascent, line.descent);
        window.paint_underline(point(x, y), line.width, &style);
    }
    if let Some(style) = strikethrough {
        let y = origin.y + (line.ascent * 0.5 + baseline) * 0.5;
        window.paint_strikethrough(point(x, y), line.width, &style);
    }
}

/// A cell's text and background color.
type CellColors = ([u8; 3], [u8; 3]);

/// The most shaped cells kept before starting over.
const MAX_SHAPES: usize = 8192;

/// Each text a cell has shown, shaped once for its size, weight and slant.
/// Terminals repeat few of them, so a new frame shapes next to nothing.
struct Shapes<T> {
    sizes: HashMap<u32, [HashMap<String, T>; 4]>,
    count: usize,
}

impl<T> Default for Shapes<T> {
    fn default() -> Self {
        Self {
            sizes: HashMap::new(),
            count: 0,
        }
    }
}

impl<T: Clone> Shapes<T> {
    fn get(&mut self, text: &str, font_size: f32, style: usize, shape: impl FnOnce() -> T) -> T {
        if let Some(shaped) = self
            .sizes
            .get(&font_size.to_bits())
            .and_then(|styles| styles[style].get(text))
        {
            return shaped.clone();
        }
        if self.count >= MAX_SHAPES {
            *self = Self::default();
        }
        self.count += 1;
        let shaped = shape();
        self.sizes.entry(font_size.to_bits()).or_default()[style]
            .insert(text.into(), shaped.clone());
        shaped
    }
}

#[derive(Default)]
struct CellShapes(Rc<RefCell<Shapes<Arc<LineLayout>>>>);
impl Global for CellShapes {}

fn match_columns(selection: &TerminalSelection, row: usize, frame: &Frame) -> Option<Range<usize>> {
    let line = row as i32 - i32::from(frame.cursor.viewport);
    let start_line = i32::from(selection.start.line);
    let end_line = i32::from(selection.end.line);
    if line < start_line || line > end_line {
        return None;
    }
    let cols = usize::from(frame.size.cols);
    let start = if line == start_line {
        usize::from(selection.start.col)
    } else {
        0
    };
    let end = if line == end_line {
        let column = usize::from(selection.end.col);
        let row = frame.cells.get(row * cols..(row + 1) * cols)?;
        row.get(column)?;
        column + cell_span(row, column)
    } else {
        cols
    };
    Some(start..end)
}

fn paint_caret(bounds: Bounds<Pixels>, shape: Shape, color: Hsla, window: &mut Window) {
    let Point { x, y } = bounds.origin;
    let line = px(1.0);
    let horizontal = size(bounds.size.width, line);
    let vertical = size(line, bounds.size.height);
    match shape {
        Shape::Block => window.paint_quad(fill(bounds, color)),
        Shape::Beam => window.paint_quad(fill(Bounds::new(point(x, y), vertical), color)),
        Shape::Underline => window.paint_quad(fill(
            Bounds::new(point(x, bounds.bottom() - line), horizontal),
            color,
        )),
        Shape::HollowBlock => {
            for edge in [
                Bounds::new(point(x, y), horizontal),
                Bounds::new(point(x, bounds.bottom() - line), horizontal),
                Bounds::new(point(x, y), vertical),
                Bounds::new(point(bounds.right() - line, y), vertical),
            ] {
                window.paint_quad(fill(edge, color));
            }
        }
        Shape::Hidden => {}
    }
}

#[cfg(test)]
mod phase2_desktop_panels_grid;

/// How far a canvas panel's grid is stretched to meet its edges.
const MAX_STRETCH: f32 = 0.15;

/// `grid_scale`, but a canvas panel's grid meets the panel's edges when it is
/// close to them.
fn panel_scale(
    on_canvas: bool,
    (width, height): (f32, f32),
    (columns, rows): (usize, usize),
    (advance, row_height): (f32, f32),
    fitted: bool,
) -> (f32, f32) {
    let natural = (columns as f32 * advance, rows as f32 * row_height);
    let across = (width - 2.0 * PADDING) / natural.0;
    let down = (height - 2.0 * PADDING) / natural.1;
    if on_canvas && (across - 1.0).abs() <= MAX_STRETCH && (down - 1.0).abs() <= MAX_STRETCH {
        return (across, down);
    }
    grid_scale(
        (width, height),
        (columns, rows),
        (advance, row_height),
        fitted,
    )
}

/// The factors that fit a `columns` by `rows` grid of `advance` by
/// `row_height` cells inside `panel` (with its padding), never enlarged.
/// They are equal, except that an agent status line only takes height from a
/// grid `fitted` to this panel.
fn grid_scale(
    (width, height): (f32, f32),
    (columns, rows): (usize, usize),
    (advance, row_height): (f32, f32),
    fitted: bool,
) -> (f32, f32) {
    let natural = (columns as f32 * advance, rows as f32 * row_height);
    let room = (width - 2.0 * PADDING, height - 2.0 * PADDING);
    if natural.0 <= 0.0 || natural.1 <= 0.0 || room.0 <= 0.0 || room.1 <= 0.0 {
        return (1.0, 1.0);
    }
    let across = (room.0 / natural.0).min(1.0);
    let down = (room.1 / natural.1).min(across);
    (if fitted { across } else { down }, down)
}

fn intersecting_cells(start: f32, end: f32, step: f32, count: usize) -> Range<usize> {
    let start = ((start / step).floor() as usize).min(count);
    let end = ((end / step).ceil() as usize).min(count);
    start..end
}

fn cell_span(row: &[Cell], column: usize) -> usize {
    if row[column].flags & WIDE_CHAR != 0
        && row
            .get(column + 1)
            .is_some_and(|cell| cell.flags & WIDE_CHAR_SPACER != 0)
    {
        2
    } else {
        1
    }
}

fn has_glyph(cell: &Cell) -> bool {
    cell.flags & (HIDDEN | WIDE_CHAR_SPACER | LEADING_WIDE_CHAR_SPACER) == 0
        && cell.text != "\t"
        && (cell.text != " " || cell.flags & (UNDERLINE | UNDERCURL | STRIKEOUT) != 0)
}

fn resolve(value: Color, palette: &[[u8; 3]]) -> [u8; 3] {
    match value {
        Color::Named(index) => palette[usize::from(index)],
        Color::Indexed(index) => palette[usize::from(index)],
        Color::Rgb(value) => value,
    }
}

fn cell_colors(cell: &Cell, palette: &[[u8; 3]]) -> ([u8; 3], [u8; 3]) {
    let mut foreground = match cell.foreground {
        Color::Named(index @ 0..=7) if cell.flags & DIM != 0 => palette[259 + usize::from(index)],
        Color::Named(FOREGROUND) if cell.flags & DIM != 0 => palette[268],
        value => resolve(value, palette),
    };
    let mut background = resolve(cell.background, palette);
    if cell.flags & INVERSE != 0 {
        std::mem::swap(&mut foreground, &mut background);
    }
    (foreground, background)
}

/// The app theme's terminal colors for a new shell, so its OSC 4/10/11/12
/// queries answer them (legacy xterm.js answered from its theme).
pub(super) fn launch_palette(cx: &App) -> LaunchPalette {
    let theme = &cx.cate().terminal;
    LaunchPalette {
        ansi: theme.ansi.map(opaque),
        foreground: opaque(theme.foreground),
        background: opaque(theme.background),
        cursor: opaque(theme.cursor),
    }
}

/// A theme color's RGB channels; terminal cells are opaque.
fn opaque(color: Hsla) -> [u8; 3] {
    let rgba = color.to_rgb();
    [rgba.r, rgba.g, rgba.b].map(|value| (value * 255.0).round() as u8)
}

fn color([red, green, blue]: [u8; 3]) -> Hsla {
    rgb(u32::from_be_bytes([0, red, green, blue])).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_match_highlight_uses_the_selected_viewport_revision_and_wide_cells() {
        use super::super::terminal_session::TerminalFindState;
        use cate_model::EpochId;
        use cate_protocol::{
            terminal_rpc::{TerminalSelectionKind, TerminalTextPoint},
            terminal_screen::{Caret, Cursor, Metadata},
        };

        let source = Cursor {
            epoch: EpochId::new("test").unwrap(),
            terminal: 1,
            revision: 7,
            viewport: 0,
        };
        let mut frame = Frame {
            cursor: source.clone(),
            size: Size {
                rows: 3,
                cols: 4,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Hidden,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: vec![],
                title: String::new(),
                history_lines: 4,
                scrolled_lines: 4,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Cell::default(); 12],
        };
        frame.cells[5].flags = WIDE_CHAR;
        frame.cells[6].flags = WIDE_CHAR_SPACER;
        let state = TerminalFindState::Found {
            source,
            selection: TerminalSelection {
                start: TerminalTextPoint { line: -3, col: 2 },
                end: TerminalTextPoint { line: -2, col: 1 },
                kind: TerminalSelectionKind::Linear,
            },
            offset: 3,
            wrapped: true,
        };
        assert!(state.highlight(&frame).is_none());
        frame.cursor.viewport = 3;
        let selection = state.highlight(&frame).unwrap();
        assert_eq!(match_columns(selection, 0, &frame), Some(2..4));
        assert_eq!(match_columns(selection, 1, &frame), Some(0..3));
        assert_eq!(match_columns(selection, 2, &frame), None);
        frame.cursor.revision += 1;
        assert!(state.highlight(&frame).is_none());
    }

    #[test]
    fn terminal_culls_rows_and_columns_at_cell_boundaries() {
        assert_eq!(intersecting_cells(-4.0, 0.0, 5.0, 4), 0..0);
        assert_eq!(intersecting_cells(5.0, 10.0, 5.0, 4), 1..2);
        assert_eq!(intersecting_cells(6.0, 11.0, 5.0, 4), 1..3);
        assert_eq!(intersecting_cells(15.0, 50.0, 5.0, 4), 3..4);
        assert_eq!(intersecting_cells(25.0, 50.0, 5.0, 4), 4..4);
    }

    #[test]
    fn a_cell_text_is_shaped_once_for_its_size_weight_and_slant() {
        let mut shapes = Shapes::default();
        let shaped = LocalCell::new(0);
        let mut show = |text: &str, size: f32, style: usize| {
            shapes.get(text, size, style, || {
                shaped.set(shaped.get() + 1);
                format!("{text} {size} {style}")
            })
        };
        for _frame in 0..3 {
            for _cell in 0..200 {
                assert_eq!(show("a", 12.0, 0), "a 12 0");
            }
        }
        assert_eq!(shaped.get(), 1);
        assert_eq!(show("a", 12.0, 1), "a 12 1");
        assert_eq!(show("a", 9.0, 0), "a 9 0");
        assert_eq!(show("e\u{301}", 12.0, 0), "e\u{301} 12 0");
        assert_eq!(shaped.get(), 4);
        for index in 0..MAX_SHAPES {
            show(&index.to_string(), 12.0, 0);
        }
        assert!(shapes.count <= MAX_SHAPES);
    }

    #[test]
    fn wide_glyphs_occupy_recorded_cells_and_spacers_emit_no_text() {
        let wide = Cell {
            text: "界".into(),
            flags: WIDE_CHAR,
            ..Default::default()
        };
        let spacer = Cell {
            flags: WIDE_CHAR_SPACER,
            ..Default::default()
        };
        let tab = Cell {
            text: "\t".into(),
            ..Default::default()
        };
        assert!(has_glyph(&wide));
        assert!(!has_glyph(&spacer));
        assert!(!has_glyph(&tab));
        assert_eq!(cell_span(std::slice::from_ref(&wide), 0), 1);
        assert_eq!(cell_span(&[wide, spacer], 0), 2);
    }

    #[test]
    fn screen_palette_and_rgb_are_used_for_inverse_cells() {
        let mut palette = [[0; 3]; 269];
        palette[10] = [30, 150, 90];
        let cell = Cell {
            foreground: Color::Indexed(10),
            background: Color::Rgb([1, 2, 3]),
            flags: INVERSE,
            ..Default::default()
        };
        assert_eq!(cell_colors(&cell, &palette), ([1, 2, 3], [30, 150, 90]));
    }

    #[test]
    fn named_and_dim_cells_use_the_screen_palette() {
        let mut palette = [[0; 3]; 269];
        palette[1] = [200, 40, 60];
        palette[260] = [100, 20, 30];
        palette[BACKGROUND] = [10, 20, 30];
        let red = Cell {
            foreground: Color::Named(1),
            background: Color::Named(BACKGROUND as u16),
            ..Default::default()
        };
        let dim_red = Cell {
            flags: DIM,
            ..red.clone()
        };
        assert_eq!(cell_colors(&red, &palette), ([200, 40, 60], [10, 20, 30]));
        assert_eq!(
            cell_colors(&dim_red, &palette),
            ([100, 20, 30], [10, 20, 30])
        );
    }
}
