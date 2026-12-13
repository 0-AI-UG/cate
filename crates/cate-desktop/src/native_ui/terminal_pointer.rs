use cate_client::{
    TerminalMouseAction, TerminalMouseButton, TerminalMouseEvent, TerminalWheelDirection,
    terminal_modifiers,
};
use cate_protocol::terminal_screen::{Size, modes};
use gpui_kit::{
    Bounds, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollDelta, ScrollEvent, TouchPhase, point, px,
};

const TRACKING: u32 = modes::MOUSE_TRACKING;
const POINTER_MODES: u32 =
    TRACKING | modes::SGR_MOUSE | modes::UTF8_MOUSE | modes::ALT_SCREEN | modes::ALTERNATE_SCROLL;
const MAX_WHEEL_STEPS: i8 = 4;
const MAX_HISTORY_WHEEL_STEPS: i8 = 32;

/// Geometry from the painted live frame, expressed in window coordinates.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Grid {
    origin: Point<Pixels>,
    clip: Bounds<Pixels>,
    advance: Pixels,
    row_height: Pixels,
    size: Size,
}

impl Grid {
    pub(super) fn new(
        origin: Point<Pixels>,
        clip: Bounds<Pixels>,
        advance: Pixels,
        row_height: Pixels,
        size: Size,
    ) -> Self {
        Self {
            origin,
            clip,
            advance,
            row_height,
            size,
        }
    }

    fn cell(self, position: Point<Pixels>) -> Option<CellPosition> {
        if !self.clip.contains(&position) || self.advance <= px(0.0) || self.row_height <= px(0.0) {
            return None;
        }
        let x = (position.x - self.origin.x).as_f32() / self.advance.as_f32();
        let y = (position.y - self.origin.y).as_f32() / self.row_height.as_f32();
        if !(0.0..f32::from(self.size.cols)).contains(&x)
            || !(0.0..f32::from(self.size.rows)).contains(&y)
        {
            return None;
        }
        Some(CellPosition {
            row: y as u16,
            col: x as u16,
        })
    }

    /// The cell next to `position`, also from outside the grid: above it the
    /// first one, below it the last.
    pub(super) fn nearest_cell(self, position: Point<Pixels>) -> (u16, u16) {
        let x = (position.x - self.origin.x).as_f32() / self.advance.as_f32();
        let y = (position.y - self.origin.y).as_f32() / self.row_height.as_f32();
        let (rows, cols) = (self.size.rows.max(1), self.size.cols.max(1));
        if y < 0.0 {
            return (0, 0);
        }
        if y >= f32::from(rows) {
            return (rows - 1, cols - 1);
        }
        (y as u16, (x.max(0.0) as u16).min(cols - 1))
    }

    /// Lines a drag at `position` scrolls at a time, as xterm.js: none inside
    /// the shown rows, more the further outside, negative above them.
    pub(super) fn drag_scroll(self, position: Point<Pixels>) -> i16 {
        const FURTHEST: f32 = 50.0;
        const FASTEST: f32 = 15.0;
        let top = self.origin.y.max(self.clip.top()).as_f32();
        let bottom = (self.origin.y.as_f32()
            + f32::from(self.size.rows) * self.row_height.as_f32())
        .min(self.clip.bottom().as_f32());
        let y = position.y.as_f32();
        let outside = if y < top {
            y - top
        } else if y > bottom {
            y - bottom
        } else {
            return 0;
        };
        let part = outside.clamp(-FURTHEST, FURTHEST) / FURTHEST;
        (part.signum() + (part * (FASTEST - 1.0)).round()) as i16
    }

    pub(super) fn cell_indices(self, position: Point<Pixels>) -> Option<(u16, u16)> {
        self.cell(position).map(|cell| (cell.row, cell.col))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellPosition {
    row: u16,
    col: u16,
}

impl CellPosition {
    fn event(self, modifiers: u8, action: TerminalMouseAction) -> TerminalMouseEvent {
        TerminalMouseEvent {
            row: self.row,
            col: self.col,
            modifiers,
            action,
        }
    }
}

#[derive(Default)]
pub(super) struct Pointer {
    modes: u32,
    pressed: u8,
    last: Option<CellPosition>,
    drag: Option<(Grid, CellPosition)>,
    scroll_grid: Option<Grid>,
    wheel_fraction: Point<f32>,
    wheel_modifiers: u8,
    history_fraction: f32,
}

impl Pointer {
    pub(super) fn retire_reports(&mut self) {
        *self = Self {
            modes: self.modes,
            scroll_grid: self.scroll_grid,
            history_fraction: self.history_fraction,
            ..Self::default()
        };
    }

    pub(super) fn observe_modes(&mut self, modes: u32) {
        let modes = modes & POINTER_MODES;
        if self.modes != modes {
            *self = Self {
                modes,
                ..Self::default()
            };
        }
    }

    fn observe_grid(&mut self, grid: Option<Grid>) {
        if self
            .drag
            .is_some_and(|(captured, _)| Some(captured) != grid)
        {
            self.pressed = 0;
            self.last = None;
            self.drag = None;
        }
    }

    fn observe_scroll_grid(&mut self, grid: Grid) {
        if self.scroll_grid != Some(grid) {
            self.scroll_grid = Some(grid);
            self.wheel_fraction = Point::default();
            self.history_fraction = 0.0;
        }
    }

    pub(super) fn press(
        &mut self,
        grid: Grid,
        modes: u32,
        event: &MouseDownEvent,
    ) -> Option<TerminalMouseEvent> {
        self.observe_modes(modes);
        self.observe_grid(Some(grid));
        if modes & TRACKING == 0 || event.first_mouse {
            return None;
        }
        let modifiers = modifiers(event.modifiers)?;
        let (button, bit) = button(event.button)?;
        let cell = grid.cell(event.position)?;
        self.pressed |= bit;
        self.last = Some(cell);
        self.drag = Some((grid, cell));
        Some(cell.event(modifiers, TerminalMouseAction::Press(button)))
    }

    pub(super) fn release(
        &mut self,
        grid: Option<Grid>,
        modes: u32,
        event: &MouseUpEvent,
    ) -> Option<TerminalMouseEvent> {
        self.observe_modes(modes);
        self.observe_grid(grid);
        let (button, bit) = button(event.button)?;
        if self.pressed & bit == 0 {
            return None;
        }
        // Always retire the button, including a release outside the pane.
        self.pressed &= !bit;
        self.last = None;
        let captured = self.drag;
        if self.pressed == 0 {
            self.drag = None;
        }
        // Preserve the last in-grid position of a captured gesture. This is
        // only available when the original live geometry still matches.
        let cell = grid?
            .cell(event.position)
            .or(captured.map(|(_, cell)| cell))?;
        // Command or Fn can change while the PTY already owns the press.
        Some(cell.event(
            terminal_modifier_bits(event.modifiers),
            TerminalMouseAction::Release(button),
        ))
    }

    pub(super) fn motion(
        &mut self,
        grid: Option<Grid>,
        modes: u32,
        event: &MouseMoveEvent,
    ) -> Option<TerminalMouseEvent> {
        self.observe_modes(modes);
        self.observe_grid(grid);
        let cell = grid.and_then(|grid| grid.cell(event.position));
        let held = if let Some(physical) = event.pressed_button {
            let (button, bit) = button(physical)?;
            if self.pressed & bit == 0 {
                return None;
            }
            Some(button)
        } else {
            self.pressed = 0;
            self.drag = None;
            None
        };
        let modifiers = modifiers(event.modifiers)?;
        if let Some((_, latest)) = &mut self.drag
            && let Some(cell) = cell
        {
            *latest = cell;
        }
        if modes & modes::MOUSE_MOTION == 0 && (modes & modes::MOUSE_DRAG == 0 || held.is_none()) {
            return None;
        }
        let previous = std::mem::replace(&mut self.last, cell);
        let cell = cell.filter(|cell| Some(*cell) != previous)?;
        Some(cell.event(modifiers, TerminalMouseAction::Motion { held }))
    }

    pub(super) fn scroll(
        &mut self,
        grid: Grid,
        modes: u32,
        event: &ScrollEvent,
    ) -> Option<WheelBatch> {
        self.observe_modes(modes);
        self.observe_scroll_grid(grid);
        let modifiers = modifiers(event.modifiers);
        let cell = grid.cell(event.position);
        // X10 tracking reports presses only, not the wheel.
        let tracking = modes & (TRACKING & !modes::MOUSE_X10) != 0;
        let alternate = modes & (modes::ALT_SCREEN | modes::ALTERNATE_SCROLL)
            == modes::ALT_SCREEN | modes::ALTERNATE_SCROLL
            && !event.modifiers.shift;
        if (!tracking && !alternate) || modifiers.is_none() || cell.is_none() {
            self.wheel_fraction = Point::default();
            return None;
        }
        self.history_fraction = 0.0;
        let modifiers = modifiers?;
        let mut lines = match event.delta {
            ScrollDelta::Lines(lines) => lines,
            ScrollDelta::Pixels(pixels) => point(
                pixels.x.as_f32() / grid.row_height.as_f32(),
                pixels.y.as_f32() / grid.row_height.as_f32(),
            ),
        };
        if !tracking {
            lines.x = 0.0;
        }
        if modifiers != self.wheel_modifiers
            || matches!(
                event.touch_phase,
                TouchPhase::Started | TouchPhase::Cancelled
            )
        {
            self.wheel_fraction = Point::default();
            self.wheel_modifiers = modifiers;
        }
        if event.touch_phase == TouchPhase::Cancelled
            || !lines.x.is_finite()
            || !lines.y.is_finite()
            || (lines.x == 0.0 && lines.y == 0.0)
        {
            if event.touch_phase == TouchPhase::Ended {
                self.wheel_fraction = Point::default();
            }
            return None;
        }

        let vertical = wheel_steps(lines.y, &mut self.wheel_fraction.y, MAX_WHEEL_STEPS);
        let horizontal = wheel_steps(
            lines.x,
            &mut self.wheel_fraction.x,
            MAX_WHEEL_STEPS - vertical.abs(),
        );
        if event.touch_phase == TouchPhase::Ended {
            self.wheel_fraction = Point::default();
        }
        Some(WheelBatch {
            cell: cell?,
            modifiers,
            vertical,
            horizontal,
        })
    }

    pub(super) fn scroll_history(
        &mut self,
        grid: Grid,
        modes: u32,
        event: &ScrollEvent,
    ) -> Option<i16> {
        self.observe_modes(modes);
        self.observe_scroll_grid(grid);
        if modes & modes::ALT_SCREEN != 0
            || modifiers(event.modifiers).is_none()
            || grid.cell(event.position).is_none()
            || matches!(event.touch_phase, TouchPhase::Cancelled)
        {
            self.history_fraction = 0.0;
            return None;
        }
        if event.touch_phase == TouchPhase::Started {
            self.history_fraction = 0.0;
        }
        let rows = match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y.as_f32() / grid.row_height.as_f32(),
        };
        let steps = (rows.is_finite() && rows != 0.0)
            .then(|| wheel_steps(rows, &mut self.history_fraction, MAX_HISTORY_WHEEL_STEPS));
        if event.touch_phase == TouchPhase::Ended {
            self.history_fraction = 0.0;
        }
        steps.map(i16::from)
    }
}

fn wheel_steps(delta: f32, fraction: &mut f32, limit: i8) -> i8 {
    let total = delta + *fraction;
    *fraction = total.fract();
    total.trunc().clamp(-f32::from(limit), f32::from(limit)) as i8
}

pub(super) struct WheelBatch {
    cell: CellPosition,
    modifiers: u8,
    vertical: i8,
    horizontal: i8,
}

impl WheelBatch {
    pub(super) fn events(self) -> impl Iterator<Item = TerminalMouseEvent> {
        [
            (
                self.vertical,
                TerminalWheelDirection::Up,
                TerminalWheelDirection::Down,
            ),
            (
                self.horizontal,
                TerminalWheelDirection::Left,
                TerminalWheelDirection::Right,
            ),
        ]
        .into_iter()
        .flat_map(move |(count, positive, negative)| {
            let direction = if count >= 0 { positive } else { negative };
            let event = self
                .cell
                .event(self.modifiers, TerminalMouseAction::Wheel(direction));
            (0..count.unsigned_abs()).map(move |_| event)
        })
    }
}

fn button(button: MouseButton) -> Option<(TerminalMouseButton, u8)> {
    Some(match button {
        MouseButton::Left => (TerminalMouseButton::Left, 1),
        MouseButton::Middle => (TerminalMouseButton::Middle, 2),
        MouseButton::Right => (TerminalMouseButton::Right, 4),
        MouseButton::Navigate(_) => return None,
    })
}

fn modifiers(modifiers: Modifiers) -> Option<u8> {
    (!modifiers.platform && !modifiers.function).then_some(terminal_modifier_bits(modifiers))
}

fn terminal_modifier_bits(modifiers: Modifiers) -> u8 {
    (u8::from(modifiers.shift) * terminal_modifiers::SHIFT)
        | (u8::from(modifiers.alt) * terminal_modifiers::ALT)
        | (u8::from(modifiers.control) * terminal_modifiers::CONTROL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::{TerminalInputEvent, encode_terminal_input};
    use gpui_kit::size;

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn grid() -> Grid {
        Grid::new(
            at(26.0, 36.0),
            Bounds::new(at(20.0, 30.0), size(px(26.0), px(39.0))),
            px(8.0),
            px(17.0),
            Size {
                rows: 3,
                cols: 4,
                pixel_width: 0,
                pixel_height: 0,
            },
        )
    }

    #[test]
    fn grid_uses_painted_cell_edges_and_parent_clipping() {
        let grid = grid();
        for position in [
            at(25.9, 36.0),
            at(26.0, 35.9),
            at(46.0, 38.0),
            at(30.0, 69.0),
        ] {
            assert!(grid.cell(position).is_none());
        }
        let cell = grid.cell(at(34.0, 53.0)).unwrap();
        assert_eq!((cell.row, cell.col), (1, 1));
        let cell = grid.cell(at(45.9, 68.9)).unwrap();
        assert_eq!((cell.row, cell.col), (1, 2));

        let unclipped = Grid {
            clip: Bounds::new(at(20.0, 30.0), size(px(100.0), px(100.0))),
            ..grid
        };
        assert!(unclipped.cell(at(58.0, 36.0)).is_none());
        assert!(unclipped.cell(at(26.0, 87.0)).is_none());
    }

    #[test]
    fn drag_uses_only_distinct_cells_and_finishes_at_its_last_verified_position() {
        let grid = grid();
        let mut pointer = Pointer::default();
        let modes = modes::MOUSE_DRAG | modes::SGR_MOUSE;
        let down = MouseDownEvent {
            button: MouseButton::Right,
            position: at(27.0, 38.0),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let moved = |position| MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Right),
            ..Default::default()
        };
        let encoded =
            |event| encode_terminal_input(modes, TerminalInputEvent::Mouse(event)).unwrap();
        assert!(
            pointer
                .motion(Some(grid), modes, &moved(at(35.0, 54.0)))
                .is_none()
        );
        assert_eq!(
            encoded(pointer.press(grid, modes, &down).unwrap()),
            b"\x1b[<6;1;1M"
        );
        assert!(
            pointer
                .motion(Some(grid), modes, &moved(at(28.0, 39.0)))
                .is_none()
        );
        let motion = pointer
            .motion(Some(grid), modes, &moved(at(36.0, 54.0)))
            .unwrap();
        assert_eq!(encoded(motion), b"\x1b[<34;2;2M");
        assert!(
            pointer
                .motion(Some(grid), modes, &moved(at(90.0, 90.0)))
                .is_none()
        );
        let up = MouseUpEvent {
            button: MouseButton::Right,
            position: at(90.0, 90.0),
            ..Default::default()
        };
        assert_eq!(
            encoded(pointer.release(Some(grid), modes, &up).unwrap()),
            b"\x1b[<2;2;2m"
        );
        assert!(pointer.release(Some(grid), modes, &up).is_none());
    }

    #[test]
    fn changed_modes_and_geometry_retire_held_buttons() {
        let grid = grid();
        let mut pointer = Pointer::default();
        let down = MouseDownEvent {
            position: at(27.0, 38.0),
            ..Default::default()
        };
        let up = MouseUpEvent {
            position: down.position,
            ..Default::default()
        };
        assert!(pointer.press(grid, modes::MOUSE_DRAG, &down).is_some());
        let with_paste = modes::MOUSE_DRAG | modes::BRACKETED_PASTE;
        pointer.observe_modes(with_paste);
        assert!(pointer.release(Some(grid), with_paste, &up).is_some());
        assert!(
            pointer
                .press(grid, modes::MOUSE_REPORT_CLICK, &down)
                .is_some()
        );
        assert!(
            pointer
                .release(Some(grid), modes::MOUSE_DRAG, &up)
                .is_none()
        );
        assert!(pointer.press(grid, modes::MOUSE_DRAG, &down).is_some());
        let resized = Grid {
            advance: px(9.0),
            ..grid
        };
        assert!(
            pointer
                .release(Some(resized), modes::MOUSE_DRAG, &up)
                .is_none()
        );
        let native_shortcut = MouseDownEvent {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            ..down
        };
        assert!(
            pointer
                .press(grid, modes::MOUSE_DRAG, &native_shortcut)
                .is_none()
        );
    }

    #[test]
    fn native_modifier_added_during_tracking_does_not_drop_the_release() {
        let grid = grid();
        let modes = modes::MOUSE_REPORT_CLICK | modes::SGR_MOUSE;
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: at(27.0, 38.0),
            ..Default::default()
        };
        let encoded =
            |event| encode_terminal_input(modes, TerminalInputEvent::Mouse(event)).unwrap();
        for (platform, function) in [(true, false), (false, true)] {
            let mut pointer = Pointer::default();
            assert_eq!(
                encoded(pointer.press(grid, modes, &down).unwrap()),
                b"\x1b[<0;1;1M"
            );
            let up = MouseUpEvent {
                button: down.button,
                position: at(90.0, 90.0),
                modifiers: Modifiers {
                    control: true,
                    platform,
                    function,
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                encoded(pointer.release(Some(grid), modes, &up).unwrap()),
                b"\x1b[<16;1;1m"
            );
            assert!(pointer.release(Some(grid), modes, &up).is_none());
        }
    }

    #[test]
    fn scroll_accumulates_pixels_with_a_bounded_batch_and_keeps_local_scroll_unclaimed() {
        let grid = grid();
        let mut pointer = Pointer::default();
        let tracking = modes::MOUSE_REPORT_CLICK | modes::SGR_MOUSE;
        let wheel = |delta| ScrollEvent {
            position: at(35.0, 54.0),
            delta,
            ..Default::default()
        };
        let fraction = wheel(ScrollDelta::Pixels(at(0.0, -9.0)));
        assert!(pointer.scroll(grid, 0, &fraction).is_none());
        assert_eq!(
            pointer
                .scroll(grid, tracking, &fraction)
                .unwrap()
                .events()
                .count(),
            0
        );
        let event = pointer
            .scroll(grid, tracking, &fraction)
            .unwrap()
            .events()
            .next()
            .unwrap();
        assert_eq!((event.row, event.col), (1, 1));
        assert_eq!(
            event.action,
            TerminalMouseAction::Wheel(TerminalWheelDirection::Down)
        );
        let batch = pointer
            .scroll(
                grid,
                tracking,
                &wheel(ScrollDelta::Lines(point(100.0, 100.0))),
            )
            .unwrap();
        assert_eq!(batch.events().count(), 4);

        let alt = modes::ALT_SCREEN | modes::ALTERNATE_SCROLL;
        assert!(
            pointer
                .scroll(grid, alt, &wheel(ScrollDelta::Lines(point(4.0, 0.0))))
                .is_none()
        );
        let event = pointer
            .scroll(grid, alt, &wheel(ScrollDelta::Lines(point(4.0, 1.0))))
            .unwrap()
            .events()
            .next()
            .unwrap();
        assert_eq!(
            encode_terminal_input(alt, TerminalInputEvent::Mouse(event)).unwrap(),
            b"\x1b[A"
        );
    }

    #[test]
    fn x10_tracking_reports_presses_and_leaves_the_wheel_to_the_screen() {
        let grid = grid();
        let mut pointer = Pointer::default();
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: at(27.0, 38.0),
            ..Default::default()
        };
        let press = pointer.press(grid, modes::MOUSE_X10, &down).unwrap();
        assert_eq!(
            encode_terminal_input(modes::MOUSE_X10, TerminalInputEvent::Mouse(press)).unwrap(),
            b"\x1b[M !!"
        );
        let wheel = ScrollEvent {
            position: at(35.0, 54.0),
            delta: ScrollDelta::Lines(point(0.0, 1.0)),
            ..Default::default()
        };
        assert!(pointer.scroll(grid, modes::MOUSE_X10, &wheel).is_none());
        assert_eq!(
            pointer.scroll_history(grid, modes::MOUSE_X10, &wheel),
            Some(1)
        );
        let pager = modes::MOUSE_X10 | modes::ALT_SCREEN | modes::ALTERNATE_SCROLL;
        let event = pointer
            .scroll(grid, pager, &wheel)
            .unwrap()
            .events()
            .next()
            .unwrap();
        assert_eq!(
            encode_terminal_input(pager, TerminalInputEvent::Mouse(event)).unwrap(),
            b"\x1b[A"
        );
    }

    #[test]
    fn wheel_fractions_do_not_cross_painted_grids() {
        let grid = grid();
        let resized = Grid {
            row_height: px(8.5),
            ..grid
        };
        let wheel = |dy| ScrollEvent {
            position: at(35.0, 42.0),
            delta: ScrollDelta::Pixels(at(0.0, dy)),
            ..Default::default()
        };
        let tracking = modes::MOUSE_REPORT_CLICK | modes::SGR_MOUSE;
        let mut pointer = Pointer::default();
        for (grid, delta) in [(grid, 8.5), (resized, 4.25)] {
            assert_eq!(
                pointer
                    .scroll(grid, tracking, &wheel(delta))
                    .unwrap()
                    .events()
                    .count(),
                0
            );
        }
        let event = pointer
            .scroll(resized, tracking, &wheel(4.25))
            .unwrap()
            .events()
            .next()
            .unwrap();
        assert_eq!(
            encode_terminal_input(tracking, TerminalInputEvent::Mouse(event)).unwrap(),
            b"\x1b[<64;2;1M"
        );

        let mut pointer = Pointer::default();
        assert_eq!(pointer.scroll_history(grid, 0, &wheel(8.5)), Some(0));
        pointer.retire_reports();
        assert_eq!(pointer.scroll_history(resized, 0, &wheel(4.25)), Some(0));
        assert_eq!(pointer.scroll_history(resized, 0, &wheel(4.25)), Some(1));
    }

    #[test]
    fn history_wheel_claims_fractional_vertical_motion_only_in_the_normal_grid() {
        let grid = grid();
        let mut pointer = Pointer::default();
        let event = |position, delta| ScrollEvent {
            position,
            delta,
            ..Default::default()
        };
        let vertical = event(at(35.0, 54.0), ScrollDelta::Pixels(at(0.0, 9.0)));
        assert_eq!(pointer.scroll_history(grid, 0, &vertical), Some(0));
        pointer.retire_reports(); // A replacement viewport can arrive mid-gesture.
        assert_eq!(pointer.scroll_history(grid, 0, &vertical), Some(1));
        assert_eq!(
            pointer.scroll_history(grid, modes::ALT_SCREEN, &vertical),
            None
        );
        let horizontal = event(at(35.0, 54.0), ScrollDelta::Lines(point(2.0, 0.0)));
        assert_eq!(pointer.scroll_history(grid, 0, &horizontal), None);
        let outside = event(at(1.0, 1.0), ScrollDelta::Lines(point(0.0, 1.0)));
        assert_eq!(pointer.scroll_history(grid, 0, &outside), None);
        let huge = event(at(35.0, 54.0), ScrollDelta::Lines(point(0.0, -999.0)));
        assert_eq!(pointer.scroll_history(grid, 0, &huge), Some(-32));
    }
}
