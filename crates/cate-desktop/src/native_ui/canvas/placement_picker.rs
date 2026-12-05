//! The legacy placement picker (PanelTargetLayer and PlacementHint): a new
//! panel on a canvas that already has nodes waits while the canvas shows the
//! recommended spots as numbered ghosts. A click on a ghost, its number key
//! or Enter (the best spot) creates the panel there; F arms free placement,
//! where a click anywhere places it at the nearest free grid spot; Escape
//! cancels. The spots come from `cate_model::canvas::plan_placement`.

use super::WorkspaceCanvas;
use cate_desktop::CanvasViewport;
use cate_model::{
    CanvasId, Operation, PanelDefinition, PanelSize, Point, Rect,
    canvas::{PlacementContext, PlacementPlan, nudge_to_free, plan_placement},
};
use gpui_kit::{
    AnyElement, Context, CursorStyle, EntityId, KeyDownEvent, MouseButton, MouseMoveEvent, Role,
    Window, component::ActiveTheme, div, prelude::*, px,
};
use std::collections::BTreeMap;

#[cfg(test)]
mod phase4_canvas_store;

/// Hands the creating operation to its runtime request.
pub(super) type Submit = Box<dyn FnOnce(&WorkspaceCanvas, Operation) -> bool>;

/// A new panel waiting for its spot.
pub(super) struct PendingPlacement {
    pub definition: &'static PanelDefinition,
    pub fields: BTreeMap<String, serde_json::Value>,
    pub submit: Submit,
    pub owner: Option<EntityId>,
    canvas: CanvasId,
    candidates: Vec<Rect>,
    /// Free placement is armed, with the spot under the pointer.
    free: Option<Option<Rect>>,
    /// The camera before the picker framed the spots.
    camera: (Point, f64),
    /// The canvas still has to take the keyboard.
    wants_keys: bool,
}

impl PendingPlacement {
    fn cancelled_camera(&self, current_canvas: Option<&CanvasId>) -> Option<(Point, f64)> {
        (current_canvas == Some(&self.canvas)).then_some(self.camera)
    }
}

/// Where a created panel lands.
pub(super) enum Spot {
    /// A new-panel button dropped here: centred on the point.
    Dropped(Point),
    /// Planned, or picked in the picker: the canvas frames it so the new
    /// panel shows at a readable zoom.
    Placed(Rect),
    /// A dropped file's node: the canvas centres it at the current zoom.
    Centered(Rect),
}

impl WorkspaceCanvas {
    /// How a new node of `definition` is placed on the shown canvas, or
    /// None without one.
    pub(super) fn plan_new_node(
        &self,
        definition: &PanelDefinition,
        window: &Window,
    ) -> Option<PlacementPlan> {
        let size = definition.default_size;
        let canvas = self.canvas()?;
        // Oldest first: with nothing focused, placement packs around the newest.
        let nodes: Vec<Rect> = canvas
            .nodes_by_creation()
            .into_iter()
            .map(|(_, node)| node.rect)
            .collect();
        let focused = match self.selection.iter().collect::<Vec<_>>()[..] {
            [node] => canvas.nodes.get(node).map(|node| node.rect),
            _ => None,
        };
        let context = PlacementContext {
            focused,
            view: self.viewport(window).map(CanvasViewport::canvas_bounds),
            anchor: None,
        };
        let plan = plan_placement(&nodes, size, context, self.placement_picker);
        Some(
            usable_spots(plan, definition.minimum_size).unwrap_or_else(|| {
                // Every spot was too small: offer the free default-size spot.
                match plan_placement(&nodes, size, context, false) {
                    PlacementPlan::Place(rect) => PlacementPlan::Pick(vec![rect]),
                    plan => plan,
                }
            }),
        )
    }

    /// Shows `candidates` for a new panel of `definition` and frames them.
    pub(super) fn begin_placement(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        submit: Submit,
        candidates: Vec<Rect>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = self.canvas.clone() else {
            return;
        };
        let camera = (self.origin, self.zoom);
        let view = self.viewport(window).map(CanvasViewport::canvas_bounds);
        if let Some(bounds) = bounding(&candidates)
            && view.is_none_or(|view| !inside(view, bounds))
        {
            self.fit_rect(window, bounds);
        }
        self.dock_state.placement = Some(PendingPlacement {
            definition,
            fields,
            submit,
            owner: None,
            canvas,
            candidates,
            free: None,
            camera,
            wants_keys: true,
        });
        cx.notify();
    }

    /// The canvas takes the keys while a picker waits, once per picker.
    pub(super) fn focus_placement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pending) = self.dock_state.placement.as_mut()
            && std::mem::take(&mut pending.wants_keys)
        {
            self.terminal_focus = None;
            self.focus.focus(window, cx);
        }
    }

    /// Ends the picker without creating anything, restoring the camera.
    pub(super) fn cancel_placement(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.dock_state.placement.take() {
            if let Some(camera) = pending.cancelled_camera(self.canvas.as_ref()) {
                (self.origin, self.zoom) = camera;
            }
            cx.notify();
        }
    }

    pub(in crate::native_ui) fn has_owned_placement(&self, owner: EntityId) -> bool {
        self.dock_state.placement.as_ref().is_some_and(|pending| {
            pending.owner == Some(owner) && self.canvas.as_ref() == Some(&pending.canvas)
        })
    }

    pub(in crate::native_ui) fn cancel_owned_placement(
        &mut self,
        owner: EntityId,
        cx: &mut Context<Self>,
    ) {
        if self
            .dock_state
            .placement
            .as_ref()
            .is_some_and(|pending| pending.owner == Some(owner))
        {
            self.cancel_placement(cx);
        }
    }

    /// Creates the waiting panel at `rect`.
    fn finish_placement(&mut self, rect: Rect, window: &Window, cx: &mut Context<Self>) {
        let Some(pending) = self.dock_state.placement.take() else {
            return;
        };
        if self.canvas.as_ref() != Some(&pending.canvas) {
            cx.notify();
            return;
        }
        self.zoom = pending.camera.1;
        self.layout_send_failed = !self.place_panel(
            pending.definition,
            pending.fields,
            pending.submit,
            Some(Spot::Placed(rect)),
            window,
            cx,
        );
        cx.notify();
    }

    fn pick_placement(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let Some(rect) = self
            .dock_state
            .placement
            .as_ref()
            .and_then(|pending| pending.candidates.get(index).copied())
        else {
            return;
        };
        self.finish_placement(rect, window, cx);
    }

    /// Escape, Enter, F and the spot numbers while a picker waits.
    pub(super) fn placement_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self.dock_state.placement.as_mut() else {
            return false;
        };
        let modifiers = &event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_placement(cx),
            "enter" => self.pick_placement(0, window, cx),
            "f" => {
                pending.free = match pending.free {
                    Some(_) => None,
                    None => Some(None),
                };
                cx.notify();
            }
            key => {
                let count = pending.candidates.len().min(9);
                let Some(number) = key
                    .parse::<usize>()
                    .ok()
                    .filter(|number| (1..=count).contains(number))
                else {
                    return false;
                };
                self.pick_placement(number - 1, window, cx);
            }
        }
        cx.stop_propagation();
        true
    }

    /// The free spot under a scene point.
    fn free_spot(&self, at: gpui_kit::Point<gpui_kit::Pixels>, window: &Window) -> Option<Rect> {
        let pending = self.dock_state.placement.as_ref()?;
        let point = self
            .viewport(window)?
            .screen_to_canvas(self.scene_point(at))?;
        let size = pending.definition.default_size;
        let nodes: Vec<Rect> = self
            .canvas()?
            .nodes
            .values()
            .map(|node| node.rect)
            .collect();
        let placed = nudge_to_free(
            &nodes,
            size,
            Point {
                x: point.x - size.width / 2.0,
                y: point.y - size.height / 2.0,
            },
        );
        Some(Rect {
            x: placed.x,
            y: placed.y,
            width: size.width,
            height: size.height,
        })
    }

    /// The ghosts, the free placement surface and the hint pill.
    pub(super) fn render_placement(&self, window: &Window, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(pending) = self
            .dock_state
            .placement
            .as_ref()
            .filter(|pending| self.canvas.as_ref() == Some(&pending.canvas))
        else {
            return Vec::new();
        };
        let Some(viewport) = self.viewport(window) else {
            return Vec::new();
        };
        let theme = cx.theme();
        let (accent, background, border, text) = (
            theme.primary,
            theme.background,
            theme.border,
            theme.muted_foreground,
        );
        let mut out = Vec::new();
        if let Some(ghost) = pending.free {
            out.push(
                div()
                    .id("canvas-placement-free")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .cursor(CursorStyle::Crosshair)
                    .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                        let spot = view.free_spot(event.position, window);
                        if let Some(pending) = view.dock_state.placement.as_mut()
                            && pending.free.is_some()
                            && pending.free != Some(spot)
                        {
                            pending.free = Some(spot);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &gpui_kit::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if let Some(rect) = view.free_spot(event.position, window) {
                                view.finish_placement(rect, window, cx);
                            }
                        }),
                    )
                    .into_any_element(),
            );
            if let Some(rect) = ghost.and_then(|ghost| screen_rect(viewport, ghost)) {
                out.push(
                    frame(rect)
                        .id("canvas-placement-free-ghost")
                        .border_1()
                        .border_dashed()
                        .border_color(accent.opacity(0.7))
                        .bg(accent.opacity(0.08))
                        .child(badge("Place here", None))
                        .into_any_element(),
                );
            }
        } else {
            let label = pending.definition.label.to_lowercase();
            for (index, candidate) in pending.candidates.iter().enumerate() {
                let Some(rect) = screen_rect(viewport, *candidate) else {
                    continue;
                };
                let best = index == 0;
                out.push(
                    frame(rect)
                        .id(("canvas-placement", index))
                        .role(Role::Button)
                        .aria_label(format!("Create new {label} at position {}", index + 1))
                        .border(px(if best { 2.5 } else { 1.5 }))
                        .border_color(accent.opacity(if best { 0.95 } else { 0.6 }))
                        .bg(accent.opacity(if best { 0.13 } else { 0.08 }))
                        .cursor_pointer()
                        .hover(move |ghost| ghost.bg(accent.opacity(0.2)).border_color(accent))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.pick_placement(index, window, cx);
                        }))
                        .child(badge(
                            if best { "Best" } else { "New panel" },
                            Some(index + 1),
                        ))
                        .into_any_element(),
                );
            }
        }
        let count = pending.candidates.len().min(9);
        let hint = match pending.free {
            Some(_) => "Click anywhere to place · F to go back · Esc to cancel".to_owned(),
            None if count > 1 => {
                format!("Pick a spot · 1–{count} or click a ghost · F anywhere · Esc to cancel")
            }
            None => "Pick a spot · 1 or click a ghost · F anywhere · Esc to cancel".to_owned(),
        };
        out.push(
            div()
                .absolute()
                .bottom(px(100.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("canvas-placement-hint")
                        .role(Role::Label)
                        .aria_label(hint.clone())
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded_full()
                        .border_1()
                        .border_color(border)
                        .bg(background.opacity(0.9))
                        .text_xs()
                        .text_color(text)
                        .child(hint),
                )
                .into_any_element(),
        );
        out
    }
}

/// A div at `rect` in scene coordinates.
fn frame(rect: Rect) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(rect.x as f32))
        .top(px(rect.y as f32))
        .w(px(rect.width as f32))
        .h(px(rect.height as f32))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .justify_center()
}

/// A ghost's dark pill: its number over its label.
fn badge(label: &'static str, number: Option<usize>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(5.0))
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .bg(gpui_kit::black().opacity(0.66))
        .text_color(gpui_kit::white())
        .children(number.map(|number| {
            div()
                .text_size(px(16.0))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .child(number.to_string())
        }))
        .child(div().text_size(px(11.0)).child(label))
        .into_any_element()
}

fn screen_rect(viewport: CanvasViewport, rect: Rect) -> Option<Rect> {
    let from = viewport.canvas_to_screen(Point {
        x: rect.x,
        y: rect.y,
    })?;
    let to = viewport.canvas_to_screen(Point {
        x: rect.x + rect.width,
        y: rect.y + rect.height,
    })?;
    Some(Rect {
        x: from.x,
        y: from.y,
        width: to.x - from.x,
        height: to.y - from.y,
    })
}

fn bounding(rects: &[Rect]) -> Option<Rect> {
    let first = rects.first()?;
    let (mut left, mut top) = (first.x, first.y);
    let (mut right, mut bottom) = (first.x + first.width, first.y + first.height);
    for rect in rects {
        left = left.min(rect.x);
        top = top.min(rect.y);
        right = right.max(rect.x + rect.width);
        bottom = bottom.max(rect.y + rect.height);
    }
    Some(Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn inside(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

/// The plan without picker spots smaller than the panel's minimum size
/// (mirrored small neighbours or the compact spot), which the node could not
/// be resized back to and which leave a Files panel no room for tree rows.
/// None when no spot is left; the picker then offers the free spot alone.
fn usable_spots(plan: PlacementPlan, minimum: PanelSize) -> Option<PlacementPlan> {
    match plan {
        PlacementPlan::Pick(mut spots) => {
            spots.retain(|spot| spot.width >= minimum.width && spot.height >= minimum.height);
            (!spots.is_empty()).then_some(PlacementPlan::Pick(spots))
        }
        plan => Some(plan),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_spots_below_the_panel_minimum_are_dropped() {
        let spot = |width, height| Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let minimum = cate_model::EDITOR_DEFINITION.minimum_size;
        assert_eq!(
            usable_spots(
                PlacementPlan::Pick(vec![spot(280.0, 180.0), spot(600.0, 500.0)]),
                minimum
            ),
            Some(PlacementPlan::Pick(vec![spot(600.0, 500.0)]))
        );
        assert_eq!(
            usable_spots(PlacementPlan::Pick(vec![spot(280.0, 180.0)]), minimum),
            None
        );
        let placed = PlacementPlan::Place(spot(280.0, 180.0));
        assert_eq!(usable_spots(placed.clone(), minimum), Some(placed));
    }

    #[test]
    fn spots_outside_the_view_are_framed() {
        let view = Rect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 800.0,
        };
        let spots = [
            Rect {
                x: 100.0,
                y: 100.0,
                width: 300.0,
                height: 200.0,
            },
            Rect {
                x: 900.0,
                y: 100.0,
                width: 300.0,
                height: 200.0,
            },
        ];
        let bounds = bounding(&spots).unwrap();
        assert_eq!((bounds.x, bounds.width), (100.0, 1100.0));
        assert!(!inside(view, bounds));
        assert!(inside(view, bounding(&spots[..1]).unwrap()));
    }
}
