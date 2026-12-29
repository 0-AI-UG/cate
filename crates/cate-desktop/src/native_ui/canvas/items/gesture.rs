//! Moving, resizing and clicking items. A move shows here on every step and
//! reaches the document as one edit, with what the areas in it hold.

use super::{
    super::{WorkspaceCanvas, node_drag::resize_handles},
    AREA_MINIMUM, Items, NOTE_MINIMUM,
};
use crate::native_ui::design::in_window;
use cate_desktop::{ResizeEdge, snap_node_origin};
use cate_model::{
    CanvasId, CanvasItemId, CanvasSkillId, CanvasThings, EpochId, NodeId, Operation, PanelSize,
    Point, Rect,
};
use gpui_kit::{
    AnyElement, ClickEvent, Context, MouseDownEvent, MouseMoveEvent, Pixels, Subscription, Window,
};

const DRAG_THRESHOLD: f32 = 4.0;

/// The pointer holds an item, or a selection with items in it.
pub(in super::super) struct ItemGesture {
    canvas: CanvasId,
    epoch: EpochId,
    /// In points of the window.
    start: gpui_kit::Point<Pixels>,
    /// The canvas point under the pointer then. It stays under it, whatever
    /// the camera does meanwhile.
    pressed: Point,
    moved: bool,
    does: Does,
    _activation: Subscription,
}

enum Does {
    Move {
        /// What was pressed or is selected with it, without what areas hold.
        things: CanvasThings,
        /// All that moves.
        carried: CanvasThings,
        /// Where what was pressed was then. It lands on the grid.
        from: Rect,
        by: Point,
        click: Click,
        /// The list a skill moved alone would join.
        joins: Option<CanvasSkillId>,
    },
    Resize {
        item: CanvasItemId,
        edge: ResizeEdge,
        from: Rect,
        to: Rect,
    },
}

/// What a press that moves nothing does.
enum Click {
    Nothing,
    Toggle(CanvasItemId),
    Select(CanvasItemId),
    Edit(CanvasItemId),
    /// Of a panel selected with items.
    Node(NodeId),
}

/// How far something at `from` moves for a drag `by` this much.
fn move_by(from: Rect, by: Point, snap: bool) -> Point {
    let snapped = snap.then(|| snap_node_origin(from.moved(by))).flatten();
    snapped.map_or(by, |to| Point {
        x: to.x - from.x,
        y: to.y - from.y,
    })
}

fn minimum(item: &CanvasItemId) -> PanelSize {
    match item {
        CanvasItemId::Area { .. } => AREA_MINIMUM,
        _ => NOTE_MINIMUM,
    }
}

impl Items {
    /// The things a gesture moves, and how far.
    pub(in super::super) fn moves(&self) -> Option<(&CanvasThings, Point)> {
        match &self.gesture.as_ref()?.does {
            Does::Move { carried, by, .. } => Some((carried, *by)),
            Does::Resize { .. } => None,
        }
    }

    /// The edge a gesture resizes at.
    pub(in super::super) fn resizes(&self) -> Option<ResizeEdge> {
        match &self.gesture.as_ref()?.does {
            Does::Move { .. } => None,
            Does::Resize { edge, .. } => Some(*edge),
        }
    }
}

impl WorkspaceCanvas {
    /// A left press on an item, or on its edge.
    pub(super) fn press_item(
        &mut self,
        item: &CanvasItemId,
        edge: Option<ResizeEdge>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.press_line(event, window, cx) {
            return;
        }
        if self.gesture_active()
            || self.dock_state.items.edits(item)
            || self.editable_epoch().is_none()
        {
            return;
        }
        let Some(from) = self.canvas().and_then(|canvas| canvas.item(item)) else {
            return;
        };
        let from = from.rect();
        let shift = event.modifiers.shift;
        let selected = self.dock_state.items.selected.contains(item);
        let grouped = selected && self.selection_size() > 1;
        self.focus.focus(window, cx);
        if let Some(edge) = edge {
            let resize = Does::Resize {
                item: item.clone(),
                edge,
                from,
                to: from,
            };
            self.hold(event, resize, window, cx);
            return;
        }
        if !grouped && !shift {
            self.select_item(item.clone(), cx);
        }
        let click = match (shift, grouped, selected) {
            (true, ..) => Click::Toggle(item.clone()),
            (_, true, _) => Click::Select(item.clone()),
            (_, _, true) => Click::Edit(item.clone()),
            _ => Click::Nothing,
        };
        let things = if grouped {
            self.selected_things()
        } else {
            CanvasThings {
                items: [item.clone()].into(),
                ..Default::default()
            }
        };
        self.move_things(things, from, click, event, window, cx);
    }

    /// A press on a selected panel that moves the items selected with it too.
    pub(in super::super) fn press_selection(
        &mut self,
        node: &NodeId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.canvas().and_then(|canvas| canvas.nodes.get(node));
        if let Some(from) = from.map(|node| node.rect) {
            let things = self.selected_things();
            self.move_things(things, from, Click::Node(node.clone()), event, window, cx);
        }
    }

    fn move_things(
        &mut self,
        things: CanvasThings,
        from: Rect,
        click: Click,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        let mut carried = self.document.with_holdings(canvas, &things);
        carried.nodes.retain(|node| !self.node_locked(node));
        let by = Point { x: 0.0, y: 0.0 };
        let does = Does::Move {
            things,
            carried,
            from,
            by,
            click,
            joins: None,
        };
        self.hold(event, does, window, cx);
    }

    fn hold(
        &mut self,
        event: &MouseDownEvent,
        does: Does,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = in_window(event.position, window);
        let (Some(epoch), Some(canvas), Some(pressed)) = (
            self.editable_epoch().cloned(),
            self.canvas.clone(),
            self.canvas_point(start, window),
        ) else {
            return;
        };
        self.dock_state.items.gesture = Some(ItemGesture {
            canvas,
            epoch,
            start,
            pressed,
            moved: false,
            does,
            _activation: cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.cancel_node_drag(cx);
                }
            }),
        });
        cx.notify();
    }

    /// The canvas point under a point of the window.
    pub(in crate::native_ui::canvas) fn canvas_point(
        &self,
        at: gpui_kit::Point<Pixels>,
        window: &Window,
    ) -> Option<Point> {
        self.viewport(window)?
            .screen_to_canvas(self.scene_point(at))
    }

    /// Follows the pointer; false when no item is held.
    pub(in super::super) fn move_item_gesture(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let at = self.canvas_point(event.position, window);
        let snap = self.snap_to_grid && !event.modifiers.alt;
        let viewport = self.world(window);
        let moved = self.skill_moved_alone().cloned();
        let onto = moved.as_ref().zip(at);
        let onto = onto.and_then(|(moved, at)| self.skill_at(at, Some(moved)));
        let Some(gesture) = &mut self.dock_state.items.gesture else {
            return false;
        };
        let distance = event.position - gesture.start;
        if !gesture.moved && distance.x.as_f32().hypot(distance.y.as_f32()) < DRAG_THRESHOLD {
            return true;
        }
        let first = !std::mem::replace(&mut gesture.moved, true);
        let (Some(at), Some(viewport)) = (at, viewport) else {
            return true;
        };
        let delta = Point {
            x: at.x - gesture.pressed.x,
            y: at.y - gesture.pressed.y,
        };
        match &mut gesture.does {
            Does::Move {
                from, by, joins, ..
            } => {
                *by = move_by(*from, delta, snap);
                *joins = onto;
            }
            Does::Resize {
                item,
                edge,
                from,
                to,
            } => {
                let resized = viewport.resize_node(*from, delta, *edge, minimum(item));
                *to = resized.unwrap_or(*to);
            }
        }
        if first {
            self.stop_camera();
        }
        cx.notify();
        true
    }

    /// The button was let go; false when no item is held.
    pub(in super::super) fn finish_item_gesture(
        &mut self,
        snap: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(gesture) = self.dock_state.items.gesture.take() else {
            return false;
        };
        cx.notify();
        if self.canvas.as_ref() != Some(&gesture.canvas)
            || self.editable_epoch() != Some(&gesture.epoch)
        {
            return true;
        }
        // Also a panel pressed with items selected, which keeps the picker.
        let on_node = matches!(
            gesture.does,
            Does::Move {
                click: Click::Node(_),
                ..
            }
        );
        if !on_node {
            self.item_click_ends_placement(cx);
        }
        match gesture.does {
            Does::Move { click, .. } if !gesture.moved => match click {
                Click::Nothing => {}
                Click::Toggle(item) => self.toggle_item(item, cx),
                Click::Select(item) => self.select_item(item, cx),
                Click::Edit(item) => self.edit_item(&item, window, cx),
                Click::Node(node) => self.go_to_node(&node),
            },
            Does::Move {
                things,
                joins: Some(into),
                ..
            } => {
                if let Some(CanvasItemId::Skill { id }) = things.items.first() {
                    self.submit_items(self.document.merge_skills(id, &into));
                }
            }
            Does::Move { things, by, .. } => {
                let locked = |node: &NodeId| self.node_locked(node);
                let changes = self
                    .document
                    .move_changes(&gesture.canvas, &things, by, locked);
                self.submit_items(changes);
            }
            Does::Resize {
                item,
                edge,
                from,
                to,
            } if gesture.moved => {
                let to = if snap && self.snap_to_grid {
                    let delta = |viewport: cate_desktop::CanvasViewport| {
                        let by = viewport.resize_edge_delta(from, to, edge);
                        viewport.resize_node_to_grid(from, by, edge, minimum(&item))
                    };
                    self.world(window).and_then(delta).unwrap_or(to)
                } else {
                    to
                };
                let item = self.canvas().and_then(|canvas| canvas.item(&item));
                if let Some(item) = item.filter(|item| item.rect() != to) {
                    self.submit_items(vec![Operation::UpdateItem {
                        canvas: gesture.canvas,
                        patch: item.at(to),
                    }]);
                }
            }
            Does::Resize { .. } => {}
        }
        true
    }

    /// The skill item a gesture moves, and nothing with it.
    fn skill_moved_alone(&self) -> Option<&CanvasSkillId> {
        let (carried, _) = self.dock_state.items.moves()?;
        match (carried.nodes.is_empty(), carried.items.first()) {
            (true, Some(CanvasItemId::Skill { id })) if carried.items.len() == 1 => Some(id),
            _ => None,
        }
    }

    /// Whether the skill being moved would join this item.
    pub(super) fn joined_by_item(&self, item: &CanvasItemId) -> bool {
        let held = self.dock_state.items.gesture.as_ref();
        let joins = held.and_then(|held| match &held.does {
            Does::Move { joins, .. } => joins.as_ref(),
            Does::Resize { .. } => None,
        });
        matches!((item, joins), (CanvasItemId::Skill { id }, Some(joins)) if id == joins)
    }

    /// Where an item shows while a gesture moves or resizes it.
    pub(in super::super) fn live_item_rect(&self, item: &CanvasItemId, rect: Rect) -> Rect {
        match self
            .dock_state
            .items
            .gesture
            .as_ref()
            .map(|held| &held.does)
        {
            Some(Does::Move { carried, by, .. }) if carried.items.contains(item) => rect.moved(*by),
            Some(Does::Resize { item: held, to, .. }) if held == item => *to,
            _ => rect,
        }
    }

    /// The edges and corners that resize an item.
    pub(super) fn item_resize_handles(
        &self,
        item: &CanvasItemId,
        rect: Rect,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        if self.editable_epoch().is_none() {
            return Vec::new();
        }
        let id = match item {
            CanvasItemId::Area { id } => id.as_str(),
            CanvasItemId::Note { id } => id.as_str(),
            CanvasItemId::Skill { .. } => return Vec::new(),
        };
        let item = item.clone();
        resize_handles(
            &format!("resize-item-{id}"),
            rect,
            cx.listener(
                move |view, (edge, event): &(ResizeEdge, MouseDownEvent), window, cx| {
                    view.press_item(&item, Some(*edge), event, window, cx);
                },
            ),
            cx,
        )
    }

    /// A click on the canvas: the innermost area there is selected, or with
    /// Shift added or taken out. Whether there is one.
    pub(in super::super) fn click_floor(
        &mut self,
        event: &ClickEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let at = self.canvas_point(event.position(), window);
        let area = at.zip(self.canvas()).and_then(|(at, canvas)| {
            let id = cate_model::canvas::area_at(&canvas.areas, at)?.clone();
            Some(CanvasItemId::Area { id })
        });
        let Some(area) = area else {
            return false;
        };
        if event.modifiers().shift {
            self.toggle_item(area, cx);
        } else {
            self.select_item(area, cx);
        }
        true
    }

    /// Lets go of what is gone, or of another canvas.
    pub(in super::super) fn reconcile_items(&mut self) {
        let document = std::sync::Arc::clone(&self.document);
        let canvas = self
            .canvas
            .as_ref()
            .and_then(|id| document.canvases.get(id));
        let there = |item: &CanvasItemId| canvas.is_some_and(|canvas| canvas.has_item(item));
        let epoch = self.editable_epoch().cloned();
        let items = &mut self.dock_state.items;
        items.selected.retain(there);
        if items
            .editing
            .as_ref()
            .is_some_and(|edit| !there(&edit.item))
        {
            items.editing = None;
        }
        let kept = items.gesture.as_ref().is_none_or(|held| {
            Some(&held.canvas) == self.canvas.as_ref()
                && Some(&held.epoch) == epoch.as_ref()
                && match &held.does {
                    Does::Move { things, .. } => things.items.iter().all(there),
                    Does::Resize { item, .. } => there(item),
                }
        });
        if !kept {
            items.gesture = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_lands_on_the_grid_only_with_snapping_on() {
        let from = Rect {
            x: 13.0,
            y: 40.0,
            width: 240.0,
            height: 160.0,
        };
        let by = Point { x: 30.0, y: 4.0 };
        assert_eq!(move_by(from, by, false), by);
        // To (40, 40), not 40 further than an off-grid start.
        assert_eq!(move_by(from, by, true), Point { x: 27.0, y: 0.0 });
    }
}
