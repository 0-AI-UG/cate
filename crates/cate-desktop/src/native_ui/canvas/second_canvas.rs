//! Canvases shown beside the one the person works on. One canvas at a time
//! owns the pointer, the keyboard and the canvas commands; every other
//! visible one draws its live panels at its own camera. A press, a panel drag
//! or a file drop over such a canvas makes it the one worked on and then runs
//! there; the wheel and a pinch move its camera without that.

use super::{
    WorkspaceCanvas, canvas_bounds, grid,
    node_dock::{self, NodeBodies, NodeEmphasis},
    relations, scene_rect,
    wheel::{pinch_zoom, wheel_zoom},
    window_dock::DockDemand,
};
use crate::native_ui::{design::ActiveCateTheme, files::FilesDrag};
use cate_desktop::CanvasViewport;
use cate_model::{CanvasId, Dock, NodeId, PanelId, PanelKind, Point};
use gpui_kit::{
    AnyElement, App, Bounds, Context, ExternalPaths, IntoElement, MouseButton, MouseDownEvent,
    PinchEvent, Pixels, ScrollEvent, Window, component::ActiveTheme, div, point, prelude::*, px,
    size,
};
use std::{collections::BTreeSet, sync::Arc};

/// A visible canvas that is not the one worked on, and its scene in window
/// coordinates.
pub(super) type SecondCanvas = (CanvasId, Bounds<Pixels>);

impl WorkspaceCanvas {
    /// The other canvases the main window shows now.
    pub(super) fn second_canvases(&self, window: &Window) -> Vec<SecondCanvas> {
        let Some(frames) = self.window_frames(window) else {
            return Vec::new();
        };
        let root = self.dock_state.root.get().origin;
        let bar = self.dock_state.bars.window_tabs;
        frames
            .stacks
            .iter()
            .filter_map(|frame| {
                let panel = self.active_tab(frame.stack, frame.panels)?;
                let canvas = self.document.panels.get(panel)?.canvas.clone()?;
                (self.canvas.as_ref() != Some(&canvas)
                    && self.document.canvases.contains_key(&canvas)
                    && frame.rect.height > bar)
                    .then(|| {
                        let bounds = Bounds {
                            origin: root
                                + point(px(frame.rect.x as f32), px((frame.rect.y + bar) as f32)),
                            size: size(
                                px(frame.rect.width as f32),
                                px((frame.rect.height - bar) as f32),
                            ),
                        };
                        (canvas, bounds)
                    })
            })
            .collect()
    }

    /// Takes the built picture of `panel`'s canvas, when it shows a second one.
    pub(super) fn take_second_area(&self, panel: &PanelId) -> Option<AnyElement> {
        let canvas = self.document.panels.get(panel)?.canvas.as_ref()?;
        self.dock_state.second_areas.borrow_mut().remove(canvas)
    }

    /// Runs `with` as if `second` were the canvas worked on, at its own
    /// camera, and puts everything back. A canvas first seen is fitted.
    fn at_second<R>(
        &mut self,
        (canvas, bounds): &SecondCanvas,
        window: &mut Window,
        with: impl FnOnce(&mut Self, &mut Window) -> R,
    ) -> R {
        let shown = (
            self.canvas.replace(canvas.clone()),
            self.origin,
            self.zoom,
            self.fitted,
            std::mem::take(&mut self.selection),
            self.dock_state.scene.replace(*bounds),
        );
        match self.dock_state.cameras.get(canvas).copied() {
            Some((origin, zoom)) => {
                (self.origin, self.zoom, self.fitted) = (origin, zoom, true);
            }
            None => {
                (self.origin, self.zoom, self.fitted) = (Point { x: 0.0, y: 0.0 }, 1.0, false);
                if let Some(corners) = self.canvas().and_then(canvas_bounds) {
                    self.fit_rect(window, corners);
                }
            }
        }
        let result = with(self, window);
        if self.fitted {
            self.dock_state
                .cameras
                .insert(canvas.clone(), (self.origin, self.zoom));
        }
        (
            self.canvas,
            self.origin,
            self.zoom,
            self.fitted,
            self.selection,
        ) = (shown.0, shown.1, shown.2, shown.3, shown.4);
        self.dock_state.scene.set(shown.5);
        result
    }

    /// Adds what a second canvas shows to the window's demand.
    pub(super) fn demand_second_canvas(
        &mut self,
        second: &SecondCanvas,
        demand: &mut DockDemand,
        window: &mut Window,
    ) {
        let document = Arc::clone(&self.document);
        self.at_second(second, window, |view, window| {
            let (Some(canvas), Some(viewport)) =
                (document.canvases.get(&second.0), view.viewport(window))
            else {
                return;
            };
            let (width, height) = view.scene_dimensions(window);
            for (_, node, rect) in viewport.projected_node_rects(canvas, |_| None) {
                if scene_rect(viewport, rect, width, height).is_none() {
                    continue;
                }
                let mut shown = Vec::new();
                view.active_panels(&node.dock, &mut shown);
                for panel in shown {
                    demand.viewed.insert(panel.clone());
                    match document.panels.get(panel).map(|record| record.kind) {
                        Some(PanelKind::Terminal)
                            if demand.terminals.len() < cate_client::MAX_CLIENT_SCREENS =>
                        {
                            demand.terminals.push(panel.clone());
                        }
                        Some(PanelKind::Review) => demand.review.push(panel.clone()),
                        Some(PanelKind::Browser) if view.browser_target(panel).is_some() => {
                            demand.browsers.insert(panel.clone());
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    /// The live picture of a second canvas.
    pub(super) fn render_second_canvas(
        &mut self,
        second: &SecondCanvas,
        demand: &DockDemand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let terminals: BTreeSet<_> = demand.terminals.iter().cloned().collect();
        let document = Arc::clone(&self.document);
        let colors = &cx.cate().app;
        let (canvas_color, node_background, node_dim) =
            (colors.canvas, colors.node_active, colors.node_dim);
        let border = cx.theme().border;
        let content = self.at_second(second, window, |view, window| {
            let mut out: Vec<AnyElement> = Vec::new();
            out.extend(grid::render(
                view.origin,
                view.zoom,
                view.grid_style,
                cx.cate(),
            ));
            let (Some(canvas), Some(viewport)) =
                (document.canvases.get(&second.0), view.viewport(window))
            else {
                return out;
            };
            let (width, height) = view.scene_dimensions(window);
            let lit = relations::highlighted(&document, canvas, &view.selection, |stack| {
                view.active_tabs.get(stack)
            });
            let (paths, labels) = relations::render(
                viewport.projected_relations(
                    canvas,
                    &document,
                    |_| None,
                    |stack| view.active_tabs.get(stack),
                ),
                &lit,
                viewport,
                (width, height),
                view,
                cx,
            );
            out.extend(paths.into_iter().map(IntoElement::into_any_element));
            let mut nodes: Vec<_> = viewport
                .projected_node_rects(canvas, |_| None)
                .map(|(id, node, rect)| (id, (node, rect)))
                .collect();
            view.dock_state.node_order.sort(&mut nodes);
            for (id, (node, layout)) in nodes {
                let Some(rect) = scene_rect(viewport, layout, width, height) else {
                    continue;
                };
                let bodies = NodeBodies {
                    terminals: &terminals,
                    browsers: &demand.browsers,
                    window,
                    clip: (layout.width - rect.width, layout.height - rect.height),
                };
                out.push(
                    div()
                        .absolute()
                        .left(px(rect.x as f32))
                        .top(px(rect.y as f32))
                        .w(px(rect.width as f32))
                        .h(px(rect.height as f32))
                        .overflow_hidden()
                        .rounded(px(node_dock::NODE_RADIUS))
                        .border_1()
                        .border_color(border)
                        .shadow(NodeEmphasis::Idle.shadows(border))
                        .bg(node_background)
                        .children(view.render_node_dock(id, node, rect, &bodies, cx))
                        .child(node_dock::dim_overlay(
                            matches!(node.dock, Dock::Split { .. }),
                            node_dim,
                        ))
                        .into_any_element(),
                );
            }
            out.extend(labels.into_iter().map(IntoElement::into_any_element));
            out
        });
        div()
            .id(format!("second-canvas-{}", second.0.as_str()))
            .flex_1()
            .relative()
            .overflow_hidden()
            .bg(canvas_color)
            .children(content)
            .child(self.second_canvas_input(second, cx))
            .into_any_element()
    }

    /// Takes the pointer over a second canvas, above its panels.
    fn second_canvas_input(&self, second: &SecondCanvas, cx: &Context<Self>) -> AnyElement {
        let take = |view: &mut Self, second: &SecondCanvas, cx: &mut Context<Self>| {
            view.work_on(second);
            cx.notify();
        };
        div()
            .id(format!("second-canvas-input-{}", second.0.as_str()))
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down({
                let second = second.clone();
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if view.gesture_active() {
                        return;
                    }
                    take(view, &second, cx);
                    view.press_canvas(event, window, cx);
                })
            })
            .on_scroll({
                let second = second.clone();
                cx.listener(move |view, event: &ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    view.second_wheel(&second, event, window);
                    cx.notify();
                })
            })
            .on_pinch({
                let second = second.clone();
                cx.listener(move |view, event: &PinchEvent, window, cx| {
                    cx.stop_propagation();
                    let delta = f64::from(event.delta);
                    let at = event.position;
                    view.move_second(&second, window, |view, viewport| {
                        let zoom = pinch_zoom(view.zoom, delta);
                        Some((viewport.zoom_at(view.scene_point(at), zoom)?, zoom))
                    });
                    cx.notify();
                })
            })
            .on_drop({
                let second = second.clone();
                let drop = Self::file_drop_listener(cx);
                let view = cx.weak_entity();
                move |paths: &ExternalPaths, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |view, cx| take(view, &second, cx));
                    drop(paths, window, cx);
                }
            })
            .on_drop({
                let second = second.clone();
                let drop = Self::files_rows_listener(cx);
                let view = cx.weak_entity();
                move |rows: &FilesDrag, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |view, cx| take(view, &second, cx));
                    drop(rows, window, cx);
                }
            })
            .child(self.canvas_drop_hint(cx))
            .into_any_element()
    }

    /// Makes a second canvas the one worked on, drawn where it already is.
    fn work_on(&mut self, (canvas, bounds): &SecondCanvas) {
        self.stop_camera();
        self.select_canvas(Some(canvas.clone()));
        self.dock_state.scene.set(*bounds);
        self.dock_state.canvas_visible = true;
    }

    /// The press that came to a canvas just taken up, as its own.
    fn press_canvas(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.button {
            MouseButton::Left => {
                if let Some(node) = self.node_at(event.position, window) {
                    self.press_unfocused(&node, event, window, cx);
                } else {
                    self.focus.focus(window, cx);
                    self.begin_background_drag(event, window, cx);
                }
            }
            MouseButton::Right | MouseButton::Middle => self.button_pan_press(event, window, cx),
            MouseButton::Navigate(_) => {}
        }
    }

    /// The front node under a window position.
    fn node_at(&self, position: gpui_kit::Point<Pixels>, window: &Window) -> Option<NodeId> {
        let (canvas, viewport) = (self.canvas()?, self.viewport(window)?);
        let at = viewport.screen_to_canvas(self.scene_point(position))?;
        let mut nodes: Vec<_> = canvas.nodes.iter().collect();
        self.dock_state.node_order.sort(&mut nodes);
        nodes
            .into_iter()
            .rev()
            .find(|(_, node)| {
                let rect = node.rect;
                (rect.x..rect.x + rect.width).contains(&at.x)
                    && (rect.y..rect.y + rect.height).contains(&at.y)
            })
            .map(|(id, _)| id.clone())
    }

    /// Takes up the second canvas under a running panel drag.
    pub(super) fn drag_over_second(
        &mut self,
        position: gpui_kit::Point<Pixels>,
        window: &Window,
    ) -> bool {
        let second = self
            .second_canvases(window)
            .into_iter()
            .find(|(_, bounds)| bounds.contains(&position));
        if let Some(second) = &second {
            self.work_on(second);
        }
        second.is_some()
    }

    fn second_wheel(&mut self, second: &SecondCanvas, event: &ScrollEvent, window: &mut Window) {
        let mouse_wheel = !event.delta.precise();
        let zooms = event.modifiers.platform || event.modifiers.control || mouse_wheel;
        let delta = event.delta.pixel_delta(px(24.0));
        let delta = Point {
            x: f64::from(delta.x.as_f32()),
            y: f64::from(delta.y.as_f32()),
        };
        let at = event.position;
        self.move_second(second, window, |view, viewport| {
            if zooms {
                let zoom = wheel_zoom(view.zoom, mouse_wheel, delta.y);
                Some((viewport.zoom_at(view.scene_point(at), zoom)?, zoom))
            } else {
                Some((viewport.pan_by(delta)?, view.zoom))
            }
        });
    }

    fn move_second(
        &mut self,
        second: &SecondCanvas,
        window: &mut Window,
        next: impl FnOnce(&Self, CanvasViewport) -> Option<(CanvasViewport, f64)>,
    ) {
        self.at_second(second, window, |view, window| {
            if let Some(viewport) = view.viewport(window)
                && let Some((next, zoom)) = next(view, viewport)
                && let Some(origin) = next.screen_to_canvas(Point { x: 0.0, y: 0.0 })
            {
                (view.origin, view.zoom, view.fitted) = (origin, zoom, true);
            }
        });
    }
}
