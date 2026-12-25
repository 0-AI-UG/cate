//! The legacy placement picker (PanelTargetLayer and PlacementHint): a new
//! panel on a canvas that already has nodes waits while the canvas shows the
//! recommended spots as numbered ghosts. A click on a ghost, its number key
//! or Enter (the best spot) creates the panel there; F arms free placement,
//! where a click anywhere places it at the nearest free grid spot; Escape
//! cancels. The spots come from `cate_model::canvas::plan_placement`.

use super::{
    WorkspaceCanvas,
    camera::{Place, center_of},
};
use cate_desktop::CanvasViewport;
use cate_model::{
    CanvasId, NodeId, Operation, PanelDefinition, PanelId, PanelSize, Point, Rect, WorktreeId,
    canvas::{PlacementContext, PlacementPlan, nudge_to_free, plan_placement},
};
use gpui_kit::{
    AnyElement, Context, CursorStyle, Hsla, KeyDownEvent, MouseButton, MouseMoveEvent, Role,
    Window, component::ActiveTheme, div, prelude::*, px,
};
use std::collections::BTreeMap;

#[cfg(test)]
mod phase4_canvas_store;

/// Hands the creating operation to its runtime request.
pub(super) type Submit = Box<dyn FnOnce(&WorkspaceCanvas, Operation) -> bool>;

/// Hands the picked open panel to its runtime request.
type Choose = Box<dyn FnOnce(&WorkspaceCanvas, &PanelId) -> bool>;

/// Canvas points kept free around what the picker shows.
const PICKER_PADDING: f64 = 80.0;

/// A new panel waiting for its spot.
pub(super) struct PendingPlacement {
    pub definition: &'static PanelDefinition,
    pub fields: BTreeMap<String, serde_json::Value>,
    pub worktree: Option<WorktreeId>,
    pub submit: Submit,
    canvas: CanvasId,
    candidates: Vec<Rect>,
    /// The open panels that can be picked instead of a new one.
    existing: Option<ExistingPanels>,
    /// Free placement is armed, with the spot under the pointer.
    free: Option<Option<Rect>>,
    /// Where the camera was heading before the picker framed the spots.
    camera: Place,
    /// The canvas still has to take the keyboard.
    wants_keys: bool,
}

impl PendingPlacement {
    fn cancelled_camera(&self, current_canvas: Option<&CanvasId>) -> Option<Place> {
        (current_canvas == Some(&self.canvas)).then_some(self.camera)
    }
}

/// Open panels offered next to the spots (Electron's availability "both").
pub(super) struct ExistingPanels {
    pub panels: Vec<(NodeId, PanelId)>,
    pub choose: Choose,
    /// Show the picked panel afterwards.
    pub reveal: bool,
}

/// What a number key or Enter picks: the spots count first.
#[derive(Debug, PartialEq, Eq)]
enum Choice {
    New(usize),
    Existing(usize),
}

fn numbered(number: usize, spots: usize, existing: usize) -> Option<Choice> {
    let index = number.checked_sub(1).filter(|index| *index < 9)?;
    if index < spots {
        Some(Choice::New(index))
    } else {
        (index < spots + existing).then(|| Choice::Existing(index - spots))
    }
}

/// Where a created panel lands.
pub(super) enum Spot {
    /// A new-panel button dropped here: centred on the point.
    Dropped(Point),
    /// Planned, picked in the picker or a dropped file's: the canvas centres
    /// it at the current zoom.
    Placed(Rect),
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
            // Where the person will be looking.
            view: self
                .heading_viewport(window)
                .map(CanvasViewport::canvas_bounds),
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_placement(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        worktree: Option<WorktreeId>,
        submit: Submit,
        candidates: Vec<Rect>,
        existing: Option<ExistingPanels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = self.canvas.clone() else {
            return;
        };
        if let Some(previous) = self.dock_state.placement.take() {
            self.leave_placement(&previous);
        }
        let camera = self.here();
        let mut framed = candidates.clone();
        if let Some(board) = self.canvas()
            && let [node] = self.selection.iter().collect::<Vec<_>>()[..]
        {
            framed.extend(board.nodes.get(node).map(|node| node.rect));
        }
        if let Some(board) = self.canvas()
            && let Some(existing) = &existing
        {
            let nodes = existing.panels.iter().map(|(node, _)| node);
            framed.extend(nodes.filter_map(|node| Some(board.nodes.get(node)?.rect)));
        }
        if let Some(bounds) = bounding(&framed) {
            self.frame(bounds, PICKER_PADDING, camera.zoom(), window);
        }
        // The picker has the camera: a peek does not take it back.
        self.dock_state.peek = None;
        self.dock_state.placement = Some(PendingPlacement {
            definition,
            fields,
            worktree,
            submit,
            canvas,
            candidates,
            existing,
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
            self.leave_placement(&pending);
            cx.notify();
        }
    }

    /// The canvas of an ended picker goes back to where it was heading;
    /// false when another canvas shows.
    fn leave_placement(&mut self, pending: &PendingPlacement) -> bool {
        if let Some(place) = pending.cancelled_camera(self.canvas.as_ref()) {
            self.go_back(place);
            return true;
        }
        let cameras = &mut self.dock_state.cameras;
        cameras.insert(pending.canvas.clone(), pending.camera);
        false
    }

    /// Whether a picker waits on the shown canvas.
    pub(super) fn placement_waits(&self) -> bool {
        let pending = self.dock_state.placement.as_ref();
        pending.is_some_and(|pending| self.canvas.as_ref() == Some(&pending.canvas))
    }

    /// Whether the waiting picker offers a panel of `node`.
    pub(super) fn placement_offers(&self, node: &NodeId) -> bool {
        self.dock_state
            .placement
            .as_ref()
            .filter(|pending| self.canvas.as_ref() == Some(&pending.canvas))
            .and_then(|pending| pending.existing.as_ref())
            .is_some_and(|existing| existing.panels.iter().any(|(offered, _)| offered == node))
    }

    /// Ends the picker with an open panel, restoring the camera.
    fn pick_existing(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self
            .dock_state
            .placement
            .as_ref()
            .and_then(|pending| pending.existing.as_ref()?.panels.get(index))
            .map(|(_, panel)| panel.clone())
            .filter(|panel| self.document.panels.contains_key(panel))
        else {
            return;
        };
        let Some(pending) = self.dock_state.placement.take() else {
            return;
        };
        cx.notify();
        if !self.leave_placement(&pending) {
            return;
        }
        if let Some(existing) = pending.existing {
            self.layout_send_failed = !(existing.choose)(self, &panel);
            if existing.reveal {
                self.show_panel(&panel, window, cx);
            }
        }
    }

    /// Creates the waiting panel at `rect`.
    fn finish_placement(&mut self, rect: Rect, window: &Window, cx: &mut Context<Self>) {
        let Some(pending) = self.dock_state.placement.take() else {
            return;
        };
        if self.canvas.as_ref() != Some(&pending.canvas) {
            self.leave_placement(&pending);
            cx.notify();
            return;
        }
        // One move to the new panel, at the zoom from before.
        self.move_camera(Some(center_of(rect)), Some(pending.camera.zoom()), window);
        self.layout_send_failed = !self.place_panel(
            pending.definition,
            pending.fields,
            pending.worktree,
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
            // Only a new panel can go anywhere.
            "f" if pending.candidates.is_empty() => {}
            "f" => {
                pending.free = match pending.free {
                    Some(_) => None,
                    None => Some(None),
                };
                cx.notify();
            }
            key => {
                let existing = pending
                    .existing
                    .as_ref()
                    .map_or(0, |open| open.panels.len());
                match key
                    .parse()
                    .ok()
                    .and_then(|number| numbered(number, pending.candidates.len(), existing))
                {
                    Some(Choice::New(index)) => self.pick_placement(index, window, cx),
                    Some(Choice::Existing(index)) => self.pick_existing(index, window, cx),
                    None => return false,
                }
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
        let existing: &[_] = pending
            .existing
            .as_ref()
            .map_or(&[], |existing| &existing.panels);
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
                        .when(!existing.is_empty(), |ghost| ghost.border_dashed())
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
                            match (best, existing.is_empty()) {
                                (true, true) => "Best",
                                (true, false) => "New · Recommended",
                                (false, _) => "New panel",
                            },
                            Some(index + 1),
                        ))
                        .into_any_element(),
                );
            }
        }
        out.extend(self.render_existing(existing, pending.candidates.len(), viewport, accent, cx));
        let count = (pending.candidates.len() + existing.len()).min(9);
        let hint = match pending.free {
            None if pending.existing.is_some() => {
                let keys = if count > 1 {
                    format!("1–{count}")
                } else {
                    "1".to_owned()
                };
                let kind = pending.definition.label.to_lowercase();
                if pending.candidates.is_empty() {
                    format!("Choose an existing {kind} panel · {keys} · Esc to cancel")
                } else {
                    format!(
                        "Choose a new or existing {kind} panel · {keys} · F anywhere · Esc to cancel"
                    )
                }
            }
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

impl WorkspaceCanvas {
    /// The "Use …" buttons over each node that holds an offered panel.
    fn render_existing(
        &self,
        existing: &[(NodeId, PanelId)],
        spots: usize,
        viewport: CanvasViewport,
        accent: Hsla,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(board) = self.canvas() else {
            return Vec::new();
        };
        let mut nodes: Vec<(&NodeId, Vec<AnyElement>)> = Vec::new();
        for (index, (node, panel)) in existing.iter().enumerate() {
            let Some(record) = self.document.panels.get(panel) else {
                continue;
            };
            let title = self.terminal_tab_title(panel, &record.title).into_owned();
            let button = div()
                .id(("canvas-placement-existing", index))
                .role(Role::Button)
                .aria_label(format!("Use {title}"))
                .flex()
                .items_center()
                .gap(px(7.0))
                .max_w(px(280.0))
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .bg(accent.opacity(0.92))
                .text_color(gpui_kit::white())
                .text_size(px(11.0))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.pick_existing(index, window, cx);
                }))
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .child((spots + index + 1).to_string()),
                )
                .child(div().truncate().child(format!("Use {title}")))
                .into_any_element();
            match nodes.iter_mut().find(|(offered, _)| *offered == node) {
                Some((_, buttons)) => buttons.push(button),
                None => nodes.push((node, vec![button])),
            }
        }
        nodes
            .into_iter()
            .filter_map(|(node, buttons)| {
                let rect = screen_rect(viewport, board.nodes.get(node)?.rect)?;
                Some(
                    frame(rect)
                        .bg(accent.opacity(0.1))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .p(px(7.0))
                                .rounded(px(9.0))
                                .bg(gpui_kit::black().opacity(0.72))
                                .children(buttons),
                        )
                        .into_any_element(),
                )
            })
            .collect()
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

pub(super) fn bounding(rects: &[Rect]) -> Option<Rect> {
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
    use super::{super::zoom::fit_zoom, *};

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
    fn numbers_pick_the_spots_before_the_open_panels() {
        assert_eq!(numbered(1, 2, 2), Some(Choice::New(0)));
        assert_eq!(numbered(2, 2, 2), Some(Choice::New(1)));
        assert_eq!(numbered(3, 2, 2), Some(Choice::Existing(0)));
        assert_eq!(numbered(4, 2, 2), Some(Choice::Existing(1)));
        assert_eq!(numbered(5, 2, 2), None);
        assert_eq!(numbered(0, 2, 2), None);
        assert_eq!(numbered(10, 2, 20), None);
        assert_eq!(numbered(1, 0, 1), Some(Choice::Existing(0)));
    }

    #[test]
    fn spots_outside_the_view_are_framed() {
        let spot = |x| Rect {
            x,
            y: 100.0,
            width: 300.0,
            height: 200.0,
        };
        let bounds = bounding(&[spot(100.0), spot(900.0)]).unwrap();
        assert_eq!((bounds.x, bounds.width), (100.0, 1100.0));
        // Never enlarged beyond the zoom from before.
        let zoom = |width, limit| fit_zoom(bounds, PICKER_PADDING, (width, 800.0), limit);
        assert_eq!(zoom(630.0, 1.0), 0.5);
        assert_eq!(zoom(5000.0, 0.8), 0.8);
    }
}
