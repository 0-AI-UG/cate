//! The legacy placement picker (PanelTargetLayer and PlacementHint): a new
//! panel on a canvas that already has nodes waits while the canvas shows the
//! recommended spots as numbered ghosts, as does a new note or area. A click
//! on a ghost, its number key or Enter (the best spot) creates it there; F
//! arms free placement, where a click anywhere places it at the nearest free
//! grid spot; A takes the area suggested around it; Escape or a press on bare
//! canvas cancels. The spots come from `cate_model::canvas::plan_placement`.

use super::{
    WorkspaceCanvas,
    camera::{Place, center_of},
    items::NewItem,
    panel_creation::StartsIn,
};
use crate::native_ui::design::ActiveCateTheme;
use cate_desktop::CanvasViewport;
use cate_model::{
    AreaPort, CanvasId, CanvasItemId, CanvasThings, NodeId, Operation, PanelDefinition, PanelId,
    PanelSize, PlacementSubject, Point, Rect, RelationEnd,
    canvas::{PlacementContext, PlacementPlan, Spot as OpenSpot, nudge_to_free, plan_placement},
};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, BoxShadow, Context, CursorStyle, Div, Hsla,
    MouseButton, MouseMoveEvent, Role, Window, black, component::ActiveTheme, div, prelude::*, px,
};
use std::{collections::BTreeMap, time::Duration};

#[cfg(test)]
mod phase4_canvas_store;

/// Hands the creating operation to its runtime request.
pub(super) type Submit = Box<dyn FnOnce(&WorkspaceCanvas, Operation) -> bool>;

/// Hands the picked open panel to its runtime request.
type Choose = Box<dyn FnOnce(&WorkspaceCanvas, &PanelId) -> bool>;

/// Canvas points kept free around what the picker shows.
const PICKER_PADDING: f64 = 80.0;

/// What waits for its spot.
pub(super) enum Subject {
    Panel {
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        worktree: StartsIn,
        submit: Submit,
    },
    Item(NewItem),
}

impl Subject {
    fn size(&self) -> PanelSize {
        match self {
            Self::Panel { definition, .. } => definition.default_size,
            Self::Item(kind) => kind.size(),
        }
    }

    fn kind(&self) -> PlacementSubject {
        match self {
            Self::Panel { definition, .. } => PlacementSubject::Panel(definition.kind),
            Self::Item(kind) => kind.subject(),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Panel { definition, .. } => definition.label.to_lowercase(),
            Self::Item(kind) => kind.label().to_owned(),
        }
    }
}

/// A new panel or item waiting for its spot.
pub(super) struct PendingPlacement {
    subject: Subject,
    canvas: CanvasId,
    /// What was selected when the spots were found: it belongs to that.
    selected: CanvasThings,
    /// The size of the scene they were found in.
    scene: (f64, f64),
    candidates: Vec<OpenSpot>,
    /// The candidate under the pointer.
    hovered: Option<usize>,
    /// The person took the area suggested around it.
    area_taken: bool,
    /// The open panels that can be picked instead of a new one.
    existing: Option<ExistingPanels>,
    /// Free placement is armed, with where the pointer is in the window.
    free: Option<Option<gpui_kit::Point<gpui_kit::Pixels>>>,
    /// Where the camera was heading before the picker framed the spots.
    camera: Place,
    /// The canvas still has to take the keyboard.
    wants_keys: bool,
    /// Takes the picker's keys whatever has the keyboard, for as long as it waits.
    _keys: Option<gpui_kit::Subscription>,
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
    /// it at the current zoom. The areas it grows are resized with it.
    Placed(OpenSpot),
}

impl WorkspaceCanvas {
    /// How a new node of `definition` is placed on the shown canvas, or
    /// None without one.
    pub(super) fn plan_new_node(
        &self,
        definition: &PanelDefinition,
        window: &Window,
    ) -> Option<PlacementPlan> {
        let subject = PlacementSubject::Panel(definition.kind);
        let size = definition.default_size;
        self.plan_new(subject, size, None, self.placement_spots, window)
    }

    /// How a new note or area is placed on the shown canvas.
    pub(super) fn plan_new_item(&self, kind: NewItem, window: &Window) -> Option<PlacementPlan> {
        let (subject, size) = (kind.subject(), kind.size());
        self.plan_new(subject, size, None, self.placement_spots, window)
    }

    /// The best spot for a new node opened from what is at `from`.
    pub(super) fn plan_beside(
        &self,
        definition: &PanelDefinition,
        from: &RelationEnd,
        window: &Window,
    ) -> Option<OpenSpot> {
        let subject = PlacementSubject::Panel(definition.kind);
        let size = definition.default_size;
        match self.plan_new(subject, size, Some(from), 1, window)? {
            PlacementPlan::Place(spot) => Some(spot),
            PlacementPlan::Pick(mut spots) => (!spots.is_empty()).then(|| spots.swap_remove(0)),
        }
    }

    /// The canvas point under the pointer, while it is over the canvas.
    fn pointer_on_canvas(&self, window: &Window) -> Option<cate_model::Point> {
        let position = window.mouse_position() - self.dock_state.main_content.bounds.origin;
        self.viewport(window)
            .filter(|_| self.in_scene(position))
            .and_then(|viewport| viewport.screen_to_canvas(self.scene_point(position)))
    }

    /// What something new belongs to: what it comes from, else what is
    /// selected. A selected area takes it in, as its way out does.
    pub(super) fn origins(&self, from: Option<&RelationEnd>) -> Vec<RelationEnd> {
        if let Some(from) = from {
            return vec![from.clone()];
        }
        let items = self.dock_state.items.selected.iter();
        let mut origins: Vec<RelationEnd> = items
            .map(|item| match item.clone() {
                CanvasItemId::Area { id } => RelationEnd::Area {
                    id,
                    port: AreaPort::Out,
                },
                CanvasItemId::Note { id } => RelationEnd::Note { id },
                CanvasItemId::Skill { id } => RelationEnd::Skill { id },
            })
            .collect();
        if let Some(canvas) = self.canvas() {
            let mut shown = Vec::new();
            for node in self.selection.iter().filter_map(|id| canvas.nodes.get(id)) {
                self.active_panels(&node.dock, &mut shown);
            }
            origins.extend(shown.into_iter().map(|panel| panel.clone().into()));
        }
        origins
    }

    fn plan_new(
        &self,
        subject: PlacementSubject,
        size: PanelSize,
        from: Option<&RelationEnd>,
        spots: usize,
        window: &Window,
    ) -> Option<PlacementPlan> {
        let canvas = self.canvas.as_ref().filter(|_| self.canvas().is_some())?;
        let origins = self.origins(from);
        let placing = self.document.placing(canvas, subject, &origins);
        let context = PlacementContext {
            focused: self
                .sole_node()
                .and_then(|node| Some(self.canvas()?.nodes.get(node)?.rect)),
            // Where the person will be looking.
            view: self
                .heading_viewport(window)
                .map(CanvasViewport::canvas_bounds),
            // Spots nearest the pointer rank first.
            anchor: self.pointer_on_canvas(window),
            hints: placing.hints,
            fixed_size: !matches!(subject, PlacementSubject::Panel(_)),
        };
        Some(plan_placement(&placing.space, size, &context, spots))
    }

    /// Shows `candidates` for a new panel of `definition` and frames them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_placement(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        worktree: StartsIn,
        submit: Submit,
        candidates: Vec<OpenSpot>,
        existing: Option<ExistingPanels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let subject = Subject::Panel {
            definition,
            fields,
            worktree,
            submit,
        };
        self.wait_for_spot(subject, candidates, existing, window, cx);
    }

    /// Shows `candidates` for a new note or area and frames them.
    pub(super) fn begin_item_placement(
        &mut self,
        kind: NewItem,
        candidates: Vec<OpenSpot>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.wait_for_spot(Subject::Item(kind), candidates, None, window, cx);
    }

    fn wait_for_spot(
        &mut self,
        subject: Subject,
        candidates: Vec<OpenSpot>,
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
        // The picker has the camera: a peek does not take it back.
        self.dock_state.peek = None;
        let camera = self.here();
        // As Electron: an editor that is ready late may take the keyboard.
        let (view, own) = (cx.entity().downgrade(), window.window_handle());
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == own {
                let _ = view.update(cx, |view, cx| {
                    if view.covered.is_none() && view.placement_waits() {
                        view.placement_key(&event.keystroke, window, cx);
                    }
                });
            }
        });
        self.dock_state.placement = Some(PendingPlacement {
            subject,
            canvas,
            selected: self.selected_things(),
            scene: self.scene_dimensions(window),
            // With nothing to pick, the person points at a spot of their own.
            free: (candidates.is_empty() && existing.is_none()).then_some(None),
            candidates,
            hovered: None,
            area_taken: false,
            existing,
            camera,
            wants_keys: true,
            _keys: Some(keys),
        });
        self.frame_placement(window);
        cx.notify();
    }

    /// Shows every choice of the picker with what the new thing goes beside
    /// and the room its area would make, never larger than before.
    fn frame_placement(&mut self, window: &Window) {
        let Some(pending) = &self.dock_state.placement else {
            return;
        };
        let spots = pending.candidates.iter();
        let mut framed: Vec<Rect> = spots
            .map(|spot| spot.grows.last().map_or(spot.rect, |grown| grown.to))
            .collect();
        if let Some(board) = self.canvas() {
            if !framed.is_empty() {
                let kind = pending.subject.kind();
                let origins = self.origins(None);
                let placing = self.document.placing(&pending.canvas, kind, &origins);
                framed.extend(placing.hints.from.map(|from| from.rect));
                framed.extend(
                    self.sole_node()
                        .and_then(|id| Some(board.nodes.get(id)?.rect)),
                );
            }
            if let Some(existing) = &pending.existing {
                let nodes = existing.panels.iter().map(|(node, _)| node);
                framed.extend(nodes.filter_map(|node| Some(board.nodes.get(node)?.rect)));
            }
        }
        let zoom = pending.camera.zoom();
        if let Some(bounds) = Rect::around(framed) {
            self.frame(bounds, PICKER_PADDING, zoom, window);
        }
    }

    /// Recommends spots around another thing the person selects while the
    /// picker waits, and again in a canvas that changed size.
    pub(super) fn follow_selection(&mut self, window: &Window, cx: &mut Context<Self>) {
        // A click on an item ends the picker: until then the spots stay.
        if self.dock_state.items.held() || self.dock_state.skills.drag.is_some() {
            return;
        }
        let selected = self.selected_things();
        let scene = self.scene_dimensions(window);
        let Some(pending) = self.dock_state.placement.as_mut() else {
            return;
        };
        let resized = pending.scene != scene;
        if pending.free.is_some() || (pending.selected == selected && !resized) {
            return;
        }
        pending.selected = selected;
        pending.scene = scene;
        // Letting go of everything leaves the spots, as does a picker that
        // offers only open panels.
        if self.selection_size() == 0 && !resized {
            return;
        }
        let Some(pending) = &self.dock_state.placement else {
            return;
        };
        if pending.candidates.is_empty() {
            return;
        }
        let subject = &pending.subject;
        let (kind, size) = (subject.kind(), subject.size());
        let spots = self.placement_spots;
        let candidates = match self.plan_new(kind, size, None, spots, window) {
            Some(PlacementPlan::Pick(spots)) if !spots.is_empty() => spots,
            Some(PlacementPlan::Place(spot)) => vec![spot],
            _ => return,
        };
        if let Some(pending) = self.dock_state.placement.as_mut() {
            pending.candidates = candidates;
            pending.hovered = None;
        }
        self.frame_placement(window);
        cx.notify();
    }

    /// The area Cate would put around the waiting thing at `spot`: only around
    /// something new, and only while panels are connected for context.
    fn suggested_area(&self, pending: &PendingPlacement, spot: Rect) -> Option<Rect> {
        let kind = pending.subject.kind();
        if kind == PlacementSubject::Area || pending.existing.is_some() {
            return None;
        }
        let origins = self.origins(None);
        self.document.suggest_area(&pending.canvas, spot, &origins)
    }

    /// The spot the picker would use now: under the pointer, else the best.
    fn pointed_spot(&self, pending: &PendingPlacement, window: &Window) -> Option<Rect> {
        match pending.free {
            Some(pointer) => self.free_spot(pointer?, window),
            None => {
                let index = pending.hovered.unwrap_or(0);
                Some(pending.candidates.get(index)?.rect)
            }
        }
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

    /// A left press on bare canvas ends a waiting picker and does nothing
    /// else (Electron `useCanvasInteraction`). Placing freely, it places.
    pub(super) fn press_ends_placement(
        &mut self,
        at: gpui_kit::Point<gpui_kit::Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.placement_waits() || self.places_freely() || self.on_node(at, window) {
            return false;
        }
        self.cancel_placement(cx);
        true
    }

    /// A click on a note, a skill or an area's header ends the picker too,
    /// once it is let go (Electron's click on the world).
    pub(super) fn item_click_ends_placement(&mut self, cx: &mut Context<Self>) {
        if self.placement_waits() {
            self.cancel_placement(cx);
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

    /// Creates the waiting thing at `spot`, with the area taken for it.
    fn finish_placement(&mut self, spot: OpenSpot, window: &Window, cx: &mut Context<Self>) {
        let Some(pending) = self.dock_state.placement.take() else {
            return;
        };
        if self.canvas.as_ref() != Some(&pending.canvas) {
            self.leave_placement(&pending);
            cx.notify();
            return;
        }
        let area = self.suggested_area(&pending, spot.rect);
        let area = area
            .filter(|_| pending.area_taken)
            .and_then(|rect| self.new_area(rect));
        let (definition, fields, worktree, submit) = match pending.subject {
            Subject::Item(kind) => {
                self.place_new_item(kind, spot, area, pending.camera.zoom(), window, cx);
                return cx.notify();
            }
            Subject::Panel {
                definition,
                fields,
                worktree,
                submit,
            } => (definition, fields, worktree, submit),
        };
        // One move to the new panel, at the zoom from before.
        self.move_camera(
            Some(center_of(spot.rect)),
            Some(pending.camera.zoom()),
            window,
        );
        let placed = self.place_panel(
            definition,
            fields,
            worktree,
            submit,
            Some(Spot::Placed(spot)),
            window,
            cx,
        );
        self.layout_send_failed = !placed;
        if placed && let Some(area) = area {
            self.submit_items(vec![area]);
        }
        cx.notify();
    }

    fn pick_placement(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let pending = self.dock_state.placement.as_ref();
        if let Some(spot) = pending.and_then(|pending| pending.candidates.get(index).cloned()) {
            self.finish_placement(spot, window, cx);
        }
    }

    /// Escape, Enter, F and the spot numbers while a picker waits.
    pub(super) fn placement_key(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let offers_area = self.offers_area(window);
        let Some(pending) = self.dock_state.placement.as_mut() else {
            return false;
        };
        let modifiers = &keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        match keystroke.key.as_str() {
            "escape" => self.cancel_placement(cx),
            "enter" => self.pick_placement(0, window, cx),
            // Only something new can go anywhere, and with nothing to pick
            // there is no way back.
            "f" if pending.candidates.is_empty() => {}
            "f" => {
                pending.free = match pending.free {
                    Some(_) => None,
                    None => Some(None),
                };
                cx.notify();
            }
            "a" if offers_area => {
                pending.area_taken = !pending.area_taken;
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

    /// Whether an area is suggested around the waiting thing.
    fn offers_area(&self, window: &Window) -> bool {
        let pending = self.dock_state.placement.as_ref();
        pending.is_some_and(|pending| {
            let spot = self.pointed_spot(pending, window);
            spot.is_some_and(|spot| self.suggested_area(pending, spot).is_some())
        })
    }

    /// Whether the person points at a spot of their own.
    pub(super) fn places_freely(&self) -> bool {
        let pending = self.dock_state.placement.as_ref();
        pending.is_some_and(|pending| pending.free.is_some()) && self.placement_waits()
    }

    /// The free spot under a window point. An area may lie around what is
    /// there; all else keeps off it.
    fn free_spot(&self, at: gpui_kit::Point<gpui_kit::Pixels>, window: &Window) -> Option<Rect> {
        let pending = self.dock_state.placement.as_ref()?;
        let point = self
            .viewport(window)?
            .screen_to_canvas(self.scene_point(at))?;
        let size = pending.subject.size();
        let desired = Point {
            x: point.x - size.width / 2.0,
            y: point.y - size.height / 2.0,
        };
        let space = match pending.subject.kind() {
            PlacementSubject::Area => Default::default(),
            _ => self.document.canvas_space(&pending.canvas),
        };
        let placed = nudge_to_free(&space, size, desired);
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
        let theme = cx.theme();
        let (accent, background, border) = (theme.primary, theme.background, theme.border);
        let (mut out, mut ghosts) = (Vec::new(), Vec::new());
        let existing: &[_] = pending
            .existing
            .as_ref()
            .map_or(&[], |existing| &existing.panels);
        let pointed = self.pointed_spot(pending, window);
        let area = pointed.and_then(|spot| self.suggested_area(pending, spot));
        if let Some(area) = area {
            let taken = pending.area_taken;
            ghosts.push(
                frame(area)
                    .id("canvas-placement-area")
                    .rounded(px(12.0))
                    .border(px(1.5))
                    .when(!taken, |area| area.border_dashed())
                    .border_color(accent.opacity(if taken { 0.8 } else { 0.3 }))
                    .into_any_element(),
            );
        }
        let armed = pending.free.is_some();
        let label = pending.subject.label();
        let item = matches!(pending.subject, Subject::Item(_));
        for (index, candidate) in pending.candidates.iter().enumerate() {
            let best = index == 0;
            let hovered = pending.hovered == Some(index);
            // How far a full area, and those around it, grow for the spot.
            if !armed {
                ghosts.extend(candidate.grows.iter().enumerate().map(|(depth, grown)| {
                    frame(grown.to)
                        .id(("canvas-placement-growth", index * 100 + depth))
                        .rounded(px(12.0))
                        .border(px(1.5))
                        .border_dashed()
                        .border_color(accent.opacity(if hovered { 0.8 } else { 0.35 }))
                        .into_any_element()
                }));
            }
            let badge = badge(
                match (best, existing.is_empty()) {
                    _ if !candidate.grows.is_empty() => "Extend area".into(),
                    (true, true) => "Best".into(),
                    (true, false) => "New · Recommended".into(),
                    (false, _) if item => format!("New {label}").into(),
                    (false, _) => "New panel".into(),
                },
                Some(index + 1),
            );
            let ghost = frame(candidate.rect)
                .id(("canvas-placement", index))
                .border(px(if best { 2.5 } else { 1.5 }))
                .when(!existing.is_empty(), |ghost| ghost.border_dashed())
                .border_color(accent.opacity(if best || hovered { 0.95 } else { 0.6 }))
                .bg(accent.opacity(match (hovered, best) {
                    (true, _) => 0.2,
                    (_, true) => 0.13,
                    _ => 0.08,
                }))
                .child(badge)
                // Legacy: the best spot casts a shadow, the hovered one a
                // deeper one inside a soft ring.
                .when(hovered, |ghost| {
                    ghost.shadow(vec![
                        drop_shadow(12.0, 32.0, black().opacity(0.4)),
                        BoxShadow {
                            color: accent.opacity(0.18),
                            offset: gpui_kit::point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(4.0),
                            inset: false,
                        },
                    ])
                })
                .when(best && !hovered, |ghost| {
                    ghost.shadow(vec![drop_shadow(8.0, 24.0, black().opacity(0.32))])
                });
            // Placing freely, the whole canvas takes the click.
            ghosts.push(if armed {
                ghost.opacity(0.35).into_any_element()
            } else {
                ghost
                    .role(Role::Button)
                    .aria_label(format!("Create new {label} at position {}", index + 1))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        if let Some(pending) = view.dock_state.placement.as_mut() {
                            if *over {
                                pending.hovered = Some(index);
                            } else if pending.hovered == Some(index) {
                                pending.hovered = None;
                            }
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.pick_placement(index, window, cx);
                    }))
                    // Legacy: ghosts fade in one after another.
                    .with_animation(
                        ("canvas-placement-in", index),
                        Animation::new(Duration::from_millis(160 + 35 * index as u64)),
                        move |ghost, done| {
                            let total = 160.0 + 35.0 * index as f32;
                            let passed = (done * total - 35.0 * index as f32) / 160.0;
                            ghost.opacity(passed.clamp(0.0, 1.0))
                        },
                    )
                    .into_any_element()
            });
        }
        if armed && let Some(rect) = pointed {
            ghosts.push(
                frame(rect)
                    .id("canvas-placement-free-ghost")
                    .border(px(1.5))
                    .border_dashed()
                    .border_color(accent.opacity(0.7))
                    .bg(accent.opacity(0.08))
                    .child(badge("Place here".into(), None))
                    .into_any_element(),
            );
        }
        ghosts.extend(self.render_existing(existing, pending.candidates.len(), accent, cx));
        out.push(self.in_world(ghosts));
        if armed {
            // It takes clicks for the whole canvas; the wheel and a middle or
            // right drag still move the camera, and the ghost follows.
            let follow = |view: &mut Self,
                          event: &MouseMoveEvent,
                          _: &mut Window,
                          cx: &mut Context<Self>| {
                if let Some(pending) = view.dock_state.placement.as_mut()
                    && pending.free.is_some()
                {
                    pending.free = Some(Some(event.position));
                    cx.notify();
                }
            };
            out.push(
                div()
                    .id("canvas-placement-free")
                    .absolute()
                    .inset_0()
                    .block_mouse_except_scroll()
                    .cursor(CursorStyle::Crosshair)
                    .on_mouse_move(cx.listener(follow))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &gpui_kit::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if let Some(rect) = view.free_spot(event.position, window) {
                                view.finish_placement(rect.into(), window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::button_pan_press))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::button_pan_press))
                    .into_any_element(),
            );
        }
        let count = (pending.candidates.len() + existing.len()).min(9);
        let hint = match pending.free {
            None if pending.existing.is_some() => {
                let keys = if count > 1 {
                    format!("1–{count}")
                } else {
                    "1".to_owned()
                };
                let kind = pending.subject.label();
                if pending.candidates.is_empty() {
                    format!("Choose an existing {kind} panel · {keys} · Esc to cancel")
                } else {
                    format!(
                        "Choose a new or existing {kind} panel · {keys} · F anywhere · Esc to cancel"
                    )
                }
            }
            Some(_) if count == 0 => "Click anywhere to place · Esc to cancel".to_owned(),
            Some(_) => "Click anywhere to place · F to go back · Esc to cancel".to_owned(),
            None if count > 1 => {
                format!("Pick a spot · 1–{count} or click a ghost · F anywhere · Esc to cancel")
            }
            None => "Pick a spot · 1 or click a ghost · F anywhere · Esc to cancel".to_owned(),
        };
        let hint = match (area.is_some(), pending.area_taken) {
            (false, _) => hint,
            (true, false) => format!("{hint} · A for an area around it"),
            (true, true) => format!("{hint} · A area around it ✓"),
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
                        .border(crate::native_ui::design::HAIRLINE)
                        .border_color(border)
                        .bg(background.opacity(0.94))
                        .text_size(crate::native_ui::design::ui_px(12.0))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(cx.cate().app.text_secondary)
                        .child(with_key_chips(&hint, cx))
                        .relative()
                        .with_animation(
                            "canvas-placement-hint-in",
                            Animation::new(Duration::from_millis(200)),
                            |hint, done| hint.opacity(done).top(px(6.0 * (1.0 - done))),
                        ),
                )
                .into_any_element(),
        );
        out
    }
}

fn drop_shadow(down: f32, blur: f32, color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: gpui_kit::point(px(0.0), px(down)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset: false,
    }
}

/// `hint` with the keys it names set in chips (legacy `Kbd`).
fn with_key_chips(hint: &str, cx: &App) -> Div {
    let mut line = div().flex().items_center().gap(px(3.5));
    for word in hint.split(' ') {
        let key = matches!(word, "F" | "Esc" | "A")
            || word.starts_with(|first: char| first.is_ascii_digit());
        line = line.child(if key {
            crate::native_ui::design::kbd(word.to_owned(), cx)
        } else {
            div().child(word.to_owned())
        });
    }
    line
}

impl WorkspaceCanvas {
    /// The "Use …" buttons over each node that holds an offered panel.
    fn render_existing(
        &self,
        existing: &[(NodeId, PanelId)],
        spots: usize,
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
                let rect = board.nodes.get(node)?.rect;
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

/// A div at `rect` in the canvas world.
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
fn badge(label: gpui_kit::SharedString, number: Option<usize>) -> AnyElement {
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

#[cfg(test)]
mod tests {
    use super::{super::zoom::fit_zoom, *};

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
        let bounds = Rect::around([spot(100.0), spot(900.0)]).unwrap();
        assert_eq!((bounds.x, bounds.width), (100.0, 1100.0));
        // Never enlarged beyond the zoom from before.
        let zoom = |width, limit| fit_zoom(bounds, PICKER_PADDING, (width, 800.0), limit);
        assert_eq!(zoom(630.0, 1.0), 0.5);
        assert_eq!(zoom(5000.0, 0.8), 0.8);
    }
}
