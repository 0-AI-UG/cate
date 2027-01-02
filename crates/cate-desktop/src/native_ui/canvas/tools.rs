//! The Select and Hand tools of the canvas toolbar. Under Select a left drag
//! on empty canvas draws a marquee that selects the nodes it overlaps (Shift
//! adds to the selection); under Hand a left drag anywhere on the canvas pans
//! it and the panels ignore the pointer. The same pointer capture carries a
//! new-panel button dragged onto the canvas and the minimap card dragged to
//! another corner. Ported from the legacy useCanvasInteraction marquee and
//! hand-tool pan, CanvasToolbar's SpawnButton and the minimap handle.

use super::{WorkspaceCanvas, camera::center_of, node_dock::NODE_RADIUS, worktree_menu::RowKey};
use crate::native_ui::design::ui_scale;
use crate::native_ui::design::{
    ActiveCateTheme,
    metrics::{TEXT_MD, TEXT_XS},
    ui_px,
};
use cate_desktop::snap_node_origin;
use cate_model::{Canvas, CanvasItem, CanvasThings, Point, Rect};
use gpui_kit::{
    AnyElement, App, Context, CursorStyle, DispatchPhase, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role, Subscription, Window, canvas,
    component::ActiveTheme, div, prelude::*, px,
};

const DRAG_THRESHOLD: f64 = 4.0;
/// A toolbar button moves this far before it drags instead of clicking.
const SPAWN_THRESHOLD: f64 = 5.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum CanvasTool {
    #[default]
    Select,
    Hand,
}

impl CanvasTool {
    /// The other tool (Space and Control-Space).
    pub(super) fn toggled(self) -> Self {
        match self {
            Self::Select => Self::Hand,
            Self::Hand => Self::Select,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum MinimapCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl MinimapCorner {
    /// The corner of a `width` x `height` area a point falls in.
    pub(super) fn at(point: Point, width: f64, height: f64) -> Self {
        match (point.y > height / 2.0, point.x > width / 2.0) {
            (false, false) => Self::TopLeft,
            (false, true) => Self::TopRight,
            (true, false) => Self::BottomLeft,
            (true, true) => Self::BottomRight,
        }
    }
    pub(super) fn bottom(self) -> bool {
        matches!(self, Self::BottomLeft | Self::BottomRight)
    }
    pub(super) fn right(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }
}

/// A toolbar button that creates a panel, and can be dragged onto the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpawnKind {
    Files,
    Terminal,
    Review,
    Browser,
}

impl SpawnKind {
    pub(super) fn definition(self) -> &'static cate_model::PanelDefinition {
        match self {
            Self::Files => &cate_model::EDITOR_DEFINITION,
            Self::Terminal => &cate_model::TERMINAL_DEFINITION,
            Self::Review => &cate_model::REVIEW_DEFINITION,
            Self::Browser => &cate_model::BROWSER_DEFINITION,
        }
    }
}

pub(super) enum BackgroundDrag {
    /// The minimap toggle, dragged to re-dock its card in another corner.
    Corner {
        press: gpui_kit::Point<Pixels>,
        moved: bool,
    },
    /// A new-panel button on its way to the canvas.
    Spawn {
        kind: SpawnKind,
        /// The checkout it works in, when the button names one.
        worktree: Option<RowKey>,
        press: gpui_kit::Point<Pixels>,
        /// Set once the pointer moved.
        ghost: Option<Ghost>,
        /// Escape took it back; the button is still down.
        ended: bool,
        _escape: Subscription,
    },
    /// A Hand-tool left drag, or a right or middle drag anywhere on the
    /// canvas (legacy). A right press that never moves opens the canvas menu
    /// at `menu` on release.
    Pan {
        start: gpui_kit::Point<Pixels>,
        origin: Point,
        button: MouseButton,
        moved: bool,
        menu: Option<Point>,
    },
    Marquee {
        /// Corners in canvas coordinates.
        start: Point,
        current: Option<Point>,
        press: gpui_kit::Point<Pixels>,
        /// The selection a Shift drag adds to.
        base: CanvasThings,
    },
}

/// What is being dragged onto the canvas, held by its middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ghost {
    /// Where it is drawn, in canvas coordinates.
    rect: Rect,
    /// A release leaves it there.
    lands: bool,
}

/// Up to this height a ghost is all title.
const GHOST_LABEL: f64 = 48.0;

/// The rectangle two corners span.
fn span(a: Point, b: Point) -> Rect {
    Rect {
        x: a.x.min(b.x),
        y: a.y.min(b.y),
        width: (a.x - b.x).abs(),
        height: (a.y - b.y).abs(),
    }
}

/// What a marquee selects: all it touches, but an area only when it holds it
/// whole, since a marquee is often drawn inside one.
fn marquee_hits(canvas: &Canvas, marquee: Rect) -> CanvasThings {
    let nodes = canvas.nodes.iter();
    let nodes = nodes.filter(|(_, node)| marquee.overlaps(node.rect));
    let items = canvas.items().filter(|item| match item {
        CanvasItem::Area { area, .. } => marquee.contains(area.rect),
        _ => marquee.overlaps(item.rect()),
    });
    CanvasThings {
        nodes: nodes.map(|(id, _)| id.clone()).collect(),
        items: items.map(|item| item.id()).collect(),
    }
}

fn point_of_pixels(point: gpui_kit::Point<Pixels>) -> Point {
    Point {
        x: f64::from(point.x.as_f32()),
        y: f64::from(point.y.as_f32()),
    }
}

fn distance(a: gpui_kit::Point<Pixels>, b: gpui_kit::Point<Pixels>) -> f64 {
    let d = a - b;
    f64::from(d.x.as_f32()).hypot(f64::from(d.y.as_f32()))
}

impl WorkspaceCanvas {
    pub(super) fn set_tool(&mut self, tool: CanvasTool, cx: &mut Context<Self>) {
        if self.dock_state.tool != tool {
            self.dock_state.tool = tool;
            cx.notify();
        }
    }

    /// Whether a window point lies on a node.
    pub(super) fn on_node(&self, at: gpui_kit::Point<gpui_kit::Pixels>, window: &Window) -> bool {
        let at = self.scene_point(at);
        let (width, height) = self.scene_dimensions(window);
        let Some((viewport, canvas)) = self.viewport(window).zip(self.canvas()) else {
            return false;
        };
        viewport
            .projected_node_rects(canvas, |_| None)
            .filter_map(|(_, _, layout)| super::scene_rect(viewport, layout, width, height))
            .any(|rect| {
                at.x >= rect.x
                    && at.y >= rect.y
                    && at.x <= rect.x + rect.width
                    && at.y <= rect.y + rect.height
            })
    }

    /// A left press on the canvas: a pan under Hand, a marquee on empty
    /// canvas under Select.
    pub(super) fn begin_background_drag(
        &mut self,
        event: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() {
            return;
        }
        // A press takes the camera from a running move or inertia.
        self.stop_camera();
        let Some(viewport) = self.viewport(window) else {
            return;
        };
        let at = self.scene_point(event.position);
        self.dock_state.background = Some(match self.dock_state.tool {
            CanvasTool::Hand => BackgroundDrag::Pan {
                start: event.position,
                origin: self.origin,
                button: MouseButton::Left,
                moved: true,
                menu: None,
            },
            CanvasTool::Select => {
                let Some(start) = viewport
                    .screen_to_canvas(at)
                    .filter(|_| !self.on_node(event.position, window))
                else {
                    return;
                };
                BackgroundDrag::Marquee {
                    start,
                    current: None,
                    press: event.position,
                    base: if event.modifiers.shift {
                        self.selected_things()
                    } else {
                        CanvasThings::default()
                    },
                }
            }
        });
        cx.notify();
    }

    /// A right or middle press on the canvas: a pan once it moves; a right
    /// press released in place opens the canvas menu instead.
    pub(super) fn begin_button_pan(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.scene_point(event.position);
        if self.gesture_active() {
            if event.button == MouseButton::Right {
                self.open_canvas_menu(at, window, cx);
            }
            return;
        }
        self.stop_camera();
        self.dock_state.background = Some(BackgroundDrag::Pan {
            start: event.position,
            origin: self.origin,
            button: event.button,
            moved: false,
            menu: (event.button == MouseButton::Right && !self.places_freely()).then_some(at),
        });
        cx.notify();
    }

    pub(super) fn button_pan_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.begin_button_pan(event, window, cx);
    }

    /// The button that holds the running background drag.
    fn background_button(&self) -> Option<MouseButton> {
        match self.dock_state.background.as_ref()? {
            BackgroundDrag::Pan { button, .. } => Some(*button),
            _ => Some(MouseButton::Left),
        }
    }

    fn move_background_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != self.background_button() {
            self.dock_state.background = None;
            cx.notify();
            return;
        }
        let at = self.scene_point(event.position);
        let canvas_at = self
            .viewport(window)
            .and_then(|viewport| viewport.screen_to_canvas(at));
        // A new thing lands on the canvas, not on the toolbar or the window's
        // tab bar over it.
        let on_toolbar = self.dock_state.flyouts.on_toolbar(event.position);
        let lands = !on_toolbar
            && self.in_scene(event.position)
            && at.y >= super::node_dock::WINDOW_TAB_BAR * f64::from(ui_scale(cx));
        let snap = self.snap_to_grid && !event.modifiers.alt;
        match &mut self.dock_state.background {
            Some(BackgroundDrag::Pan {
                start,
                origin,
                moved,
                button,
                ..
            }) => {
                if !*moved && distance(event.position, *start) < DRAG_THRESHOLD {
                    return;
                }
                *moved = true;
                // Legacy: only a right-drag pan coasts on release.
                if *button == MouseButton::Right {
                    self.dock_state
                        .pan_samples
                        .record(point_of_pixels(event.position), std::time::Instant::now());
                }
                let delta = event.position - *start;
                let origin = Point {
                    x: origin.x - f64::from(delta.x.as_f32()) / self.zoom,
                    y: origin.y - f64::from(delta.y.as_f32()) / self.zoom,
                };
                self.set_camera(origin, self.zoom);
                self.notify_camera(cx);
                return;
            }
            Some(BackgroundDrag::Corner { press, moved }) => {
                if !*moved && distance(event.position, *press) < SPAWN_THRESHOLD {
                    return;
                }
                *moved = true;
                let (width, height) = self.scene_dimensions(window);
                let corner = MinimapCorner::at(at, width, height);
                self.dock_state.minimap_corner = corner;
            }
            Some(BackgroundDrag::Spawn {
                kind,
                press,
                ghost,
                ended,
                ..
            }) => {
                if *ended || ghost.is_none() && distance(event.position, *press) < SPAWN_THRESHOLD {
                    return;
                }
                let size = kind.definition().default_size;
                *ghost = canvas_at.map(|at| {
                    let rect = Rect {
                        x: at.x - size.width / 2.0,
                        y: at.y - size.height / 2.0,
                        width: size.width,
                        height: size.height,
                    };
                    let snapped = snap.then(|| snap_node_origin(rect)).flatten();
                    Ghost {
                        rect: snapped.filter(|_| lands).unwrap_or(rect),
                        lands,
                    }
                });
            }
            Some(BackgroundDrag::Marquee { current, press, .. }) => {
                if current.is_none() && distance(event.position, *press) < DRAG_THRESHOLD {
                    return;
                }
                if canvas_at.is_some() {
                    *current = canvas_at;
                }
            }
            None => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Starts following a toolbar control pressed for a possible drag.
    pub(super) fn begin_toolbar_drag(
        &mut self,
        spawn: Option<(SpawnKind, Option<RowKey>)>,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() || self.dock_state.background.is_some() {
            return;
        }
        self.dock_state.background = Some(match spawn {
            Some((kind, worktree)) => BackgroundDrag::Spawn {
                kind,
                worktree,
                press: event.position,
                ghost: None,
                ended: false,
                _escape: Self::escape_ends_spawn(cx),
            },
            None => BackgroundDrag::Corner {
                press: event.position,
                moved: false,
            },
        });
        cx.notify();
    }

    /// Whatever has the keyboard, Escape takes a new panel back.
    fn escape_ends_spawn(cx: &mut Context<Self>) -> Subscription {
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, _, cx| {
            if event.keystroke.key != "escape" {
                return;
            }
            let taken_back = view.update(cx, |view, cx| {
                let Some(BackgroundDrag::Spawn { ghost, ended, .. }) =
                    &mut view.dock_state.background
                else {
                    return false;
                };
                // Before it moved, it is only a press.
                *ended |= ghost.take().is_some();
                cx.notify();
                *ended
            });
            if taken_back.unwrap_or(false) {
                cx.stop_propagation();
            }
        })
    }

    fn finish_background_drag(
        &mut self,
        button: MouseButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.background_button() != Some(button) {
            return;
        }
        let Some(drag) = self.dock_state.background.take() else {
            return;
        };
        if let BackgroundDrag::Pan {
            button: MouseButton::Right,
            moved: true,
            ..
        } = drag
        {
            self.dock_state.camera = self
                .dock_state
                .pan_samples
                .release(std::time::Instant::now());
            cx.notify();
        }
        if let BackgroundDrag::Pan {
            moved: false,
            menu: Some(at),
            ..
        } = drag
        {
            self.open_canvas_menu(at, window, cx);
            return;
        }
        if let BackgroundDrag::Spawn { ghost, ended, .. } = &drag
            && (*ended || ghost.is_some())
        {
            // The click that ends the drag does nothing.
            self.dock_state.suppress_spawn_click = true;
            cx.defer_in(window, |view, _, _| {
                view.dock_state.suppress_spawn_click = false;
            });
        }
        match &drag {
            BackgroundDrag::Corner { moved: true, .. } => self.dock_state.corner_dragged = true,
            BackgroundDrag::Spawn {
                kind,
                worktree,
                ghost: Some(ghost),
                ..
            } if ghost.lands => {
                // Also the first panel stays there, with no fitted view.
                self.fitted = true;
                self.dock_state.place_at = Some(center_of(ghost.rect));
                match worktree.clone() {
                    Some(worktree) => {
                        self.close_flyout(window, cx);
                        self.in_checkout(Some(worktree), |view| view.spawn(*kind, window, cx));
                    }
                    None => self.spawn(*kind, window, cx),
                }
                self.dock_state.place_at = None;
            }
            _ => {}
        }
        if let BackgroundDrag::Marquee {
            start,
            current: Some(current),
            base,
            ..
        } = drag
        {
            // The click that ends a marquee does not clear what it selected.
            self.dock_state.suppress_click = true;
            let hits = self
                .canvas()
                .map(|canvas| marquee_hits(canvas, span(start, current)))
                .unwrap_or_default();
            self.select_things(CanvasThings {
                nodes: &base.nodes | &hits.nodes,
                items: &base.items | &hits.items,
            });
            self.dock_state.only_selected = true;
            self.terminal_focus = None;
        }
        cx.notify();
    }

    /// The frame of something that lands on the canvas, in canvas points: a panel
    /// has a title bar and a body, something no taller than a label is all title.
    pub(super) fn ghost(&self, title: impl IntoElement, rect: Rect, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let label = rect.height <= GHOST_LABEL;
        let title = div()
            .flex()
            .items_center()
            .overflow_hidden()
            .text_color(theme.foreground)
            .bg(cx.cate().app.surface[2])
            .font_weight(FontWeight::MEDIUM)
            .map(|bar| {
                if label {
                    return bar.flex_1().px(ui_px(13.0)).text_size(ui_px(TEXT_MD));
                }
                bar.flex_none()
                    .h(px(self.dock_state.bars.node_tabs as f32))
                    .px(ui_px(10.0))
                    .text_size(ui_px(TEXT_XS))
                    .border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(cx.cate().app.border_subtle)
            })
            .child(title);
        div()
            .id("canvas-ghost")
            .role(Role::Image)
            .aria_label("Drop to place")
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.width as f32))
            .h(px(rect.height as f32))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(NODE_RADIUS))
            .border(crate::native_ui::design::HAIRLINE)
            .border_color(theme.drag_border)
            .bg(theme.drop_target)
            .shadow_lg()
            .child(title)
            .when(!label, |ghost| {
                ghost.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.drag_border)
                        .child("Drop to place"),
                )
            })
            .into_any_element()
    }

    /// The marquee, the hand tool's pointer shield and the pointer capture of
    /// a running background drag, drawn over the nodes.
    pub(super) fn render_tool_layer(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.dock_state.tool == CanvasTool::Hand {
            let panning = matches!(
                self.dock_state.background,
                Some(BackgroundDrag::Pan { moved: true, .. })
            );
            out.push(
                div()
                    .id("canvas-hand-tool")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .cursor(if panning {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, window, cx| {
                            view.focus.focus(window, cx);
                            view.begin_background_drag(event, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::button_pan_press))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::button_pan_press))
                    .into_any_element(),
            );
        }
        if let Some(BackgroundDrag::Marquee {
            start,
            current: Some(current),
            ..
        }) = &self.dock_state.background
        {
            let rect = span(*start, *current);
            let theme = cx.theme();
            out.push(
                self.in_world([div()
                    .id("canvas-marquee")
                    .absolute()
                    .left(px(rect.x as f32))
                    .top(px(rect.y as f32))
                    .w(px(rect.width as f32))
                    .h(px(rect.height as f32))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(theme.drag_border)
                    .bg(theme.drop_target)
                    .into_any_element()]),
            );
        }
        if let Some(BackgroundDrag::Spawn {
            kind,
            ghost: Some(Ghost { rect, .. }),
            ..
        }) = &self.dock_state.background
        {
            out.push(self.in_world([self.ghost(kind.definition().label, *rect, cx)]));
        }
        if self.dock_state.background.is_some() {
            let move_pointer = cx.listener(Self::move_background_drag);
            let release_pointer = cx.listener(|view, event: &MouseUpEvent, window, cx| {
                view.finish_background_drag(event.button, window, cx);
            });
            out.push(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                release_pointer(event, window, cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                move_pointer(event, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0()
                .into_any_element(),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AreaId, CanvasArea, CanvasItemId, CanvasNode, Dock, DockId, NodeId, PanelId};
    use std::collections::BTreeSet;

    fn node(id: &str) -> NodeId {
        NodeId::new(id.to_owned()).expect("node id")
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_marquee_selects_what_it_touches_but_an_area_only_when_it_holds_it() {
        let mut board = Canvas::default();
        for (id, at) in [
            ("a", rect(0.0, 0.0, 100.0, 100.0)),
            ("b", rect(200.0, 0.0, 100.0, 100.0)),
            ("c", rect(0.0, 300.0, 100.0, 100.0)),
        ] {
            board.nodes.insert(
                node(id),
                CanvasNode {
                    rect: at,
                    dock: Dock::Stack {
                        id: DockId::new(format!("{id}-stack")).expect("dock id"),
                        panels: vec![PanelId::new(id).expect("panel id")],
                    },
                    creation: 0,
                },
            );
        }
        let area = |id: &str, rect| {
            let area = CanvasArea {
                rect,
                title: id.into(),
                worktree: None,
                creation: 0,
            };
            (AreaId::new(id).expect("area id"), area)
        };
        let held = area("held", rect(120.0, 0.0, 60.0, 40.0));
        board.areas = [
            area("around", rect(-50.0, -50.0, 900.0, 900.0)),
            held.clone(),
        ]
        .into();
        // Dragged up and to the left, across the first two nodes.
        let marquee = span(Point { x: 250.0, y: 50.0 }, Point { x: 50.0, y: -20.0 });
        assert_eq!(marquee, rect(50.0, -20.0, 200.0, 70.0));
        let hits = marquee_hits(&board, marquee);
        assert_eq!(hits.nodes, BTreeSet::from([node("a"), node("b")]));
        assert_eq!(hits.items, [CanvasItemId::Area { id: held.0 }].into());
        // Touching an edge is no overlap.
        assert!(!rect(0.0, 0.0, 10.0, 10.0).overlaps(rect(10.0, 0.0, 5.0, 5.0)));
    }

    #[test]
    fn the_minimap_docks_in_the_corner_the_pointer_ends_in() {
        let at = |x, y| MinimapCorner::at(Point { x, y }, 800.0, 600.0);
        assert_eq!(at(10.0, 10.0), MinimapCorner::TopLeft);
        assert_eq!(at(700.0, 10.0), MinimapCorner::TopRight);
        assert_eq!(at(10.0, 500.0), MinimapCorner::BottomLeft);
        assert_eq!(at(700.0, 500.0), MinimapCorner::BottomRight);
        assert!(MinimapCorner::BottomRight.bottom() && MinimapCorner::TopRight.right());
    }

    #[test]
    fn unclaimed_middle_and_right_terminal_input_preserves_viewport_pan_delta() {
        use crate::native_ui::terminal_pointer::{Grid, Pointer};
        use cate_desktop::CanvasViewport;
        use cate_protocol::terminal_screen::Size;
        use gpui_kit::{Bounds, point, size};

        let zoom = 2.0;
        let position = |x, y| point(px(x), px(y));
        let grid = Grid::new(
            position(380.0, 100.0),
            Bounds::new(position(380.0, 100.0), size(px(160.0), px(120.0))),
            px(16.0),
            px(30.0),
            Size {
                rows: 4,
                cols: 10,
                pixel_width: 0,
                pixel_height: 0,
            },
        );
        let origin = Point { x: 70.0, y: 30.0 };
        let original = CanvasViewport::new(origin, zoom, 800.0, 600.0).unwrap();
        let world_marker = Point { x: 120.0, y: 80.0 };
        for button in [MouseButton::Middle, MouseButton::Right] {
            let down = MouseDownEvent {
                button,
                position: position(400.0, 145.0),
                ..Default::default()
            };
            let moved = MouseMoveEvent {
                position: position(410.0, 141.0),
                pressed_button: Some(button),
                ..Default::default()
            };
            let mut terminal = Pointer::default();
            assert!(terminal.press(grid, 0, &down).is_none());
            assert!(terminal.motion(Some(grid), 0, &moved).is_none());
            let delta = point_of_pixels(moved.position - down.position);
            assert_eq!(delta, Point { x: 10.0, y: -4.0 });
            let before = original.canvas_to_screen(world_marker).unwrap();
            let after = original
                .pan_by(delta)
                .unwrap()
                .canvas_to_screen(world_marker)
                .unwrap();
            assert_eq!(
                Point {
                    x: after.x - before.x,
                    y: after.y - before.y
                },
                Point { x: 10.0, y: -4.0 }
            );
        }
    }
}
