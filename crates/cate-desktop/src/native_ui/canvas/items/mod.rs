//! What a canvas shows besides its panels: areas behind them and notes above
//! them. What an area holds follows from position and is never kept here.

mod agents;
mod area;
mod create;
mod edit;
mod gesture;
mod menu;
mod note;
mod skill;

use super::{WorkspaceCanvas, mix, node_dock::NodeEmphasis};
use crate::native_ui::{design::ActiveCateTheme, worker::Request};
use cate_model::{
    CanvasItem, CanvasItemId, CanvasThings, Document, NodeId, Operation, PanelSize, Rect,
};
use gpui_kit::{AnyElement, App, BoxShadow, Context, Hsla, component::ActiveTheme, hsla};
use std::collections::BTreeSet;

pub(super) use area::shown_title;
pub(super) use create::NewItem;

const AREA_MINIMUM: PanelSize = PanelSize {
    width: 240.0,
    height: 160.0,
};
const NOTE_MINIMUM: PanelSize = PanelSize {
    width: 120.0,
    height: 60.0,
};

/// What this client does with the items of the shown canvas.
#[derive(Default)]
pub(super) struct Items {
    /// Selected beside the nodes of `WorkspaceCanvas::selection`.
    pub selected: BTreeSet<CanvasItemId>,
    editing: Option<edit::ItemEdit>,
    gesture: Option<gesture::ItemGesture>,
    /// Just made here: selected and written in once the document has it.
    made: Option<CanvasItemId>,
}

impl Items {
    fn edits(&self, item: &CanvasItemId) -> bool {
        self.editing.as_ref().is_some_and(|edit| &edit.item == item)
    }

    /// An item, or a selection with one, is held by the pointer.
    pub(super) fn held(&self) -> bool {
        self.gesture.is_some()
    }

    pub(super) fn let_go(&mut self) -> bool {
        self.gesture.take().is_some()
    }
}

/// The theme color an item draws in; there always is one.
pub(super) fn item_color(document: &Document, item: &CanvasItem, cx: &App) -> Hsla {
    let theme = cx.cate();
    let key = document.item_color(item);
    key.and_then(|key| theme.worktree_color(key))
        .unwrap_or(theme.app.surface[5])
}

/// `share` of an item's color on canvas paper that is lighter by `dark` or,
/// in a light theme, by `light`.
fn paper(color: Hsla, share: f32, dark: f32, light: f32, cx: &App) -> Hsla {
    let theme = cx.cate();
    let lighter = if theme.dark { dark } else { light };
    let white = hsla(0.0, 0.0, 1.0, 1.0);
    mix(color, mix(white, theme.app.canvas, lighter), share)
}

impl WorkspaceCanvas {
    /// How many nodes and items are selected.
    pub(super) fn selection_size(&self) -> usize {
        self.selection.len() + self.dock_state.items.selected.len()
    }

    /// The selected node while nothing else is selected.
    pub(super) fn sole_node(&self) -> Option<&NodeId> {
        let node = self.selection.first();
        node.filter(|_| self.selection_size() == 1)
    }

    /// The selected item while nothing else is selected.
    pub(super) fn sole_item(&self) -> Option<&CanvasItemId> {
        let item = self.dock_state.items.selected.first();
        item.filter(|_| self.selection_size() == 1)
    }

    pub(super) fn selected_things(&self) -> CanvasThings {
        CanvasThings {
            nodes: self.selection.clone(),
            items: self.dock_state.items.selected.clone(),
        }
    }

    /// Where all that is selected lies.
    pub(super) fn selected_rects(&self) -> Vec<Rect> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let nodes = self.selection.iter();
        let nodes = nodes.filter_map(|id| Some(canvas.nodes.get(id)?.rect));
        let items = self.dock_state.items.selected.iter();
        let items = items.filter_map(|id| Some(canvas.item(id)?.rect()));
        nodes.chain(items).collect()
    }

    pub(super) fn clear_canvas_selection(&mut self) {
        self.select_things(CanvasThings::default());
    }

    pub(super) fn select_things(&mut self, CanvasThings { nodes, items }: CanvasThings) {
        self.selection = nodes;
        self.dock_state.items.selected = items;
    }

    /// Selects an item in place of all else.
    pub(super) fn select_item(&mut self, item: CanvasItemId, cx: &mut Context<Self>) {
        self.select_node(None);
        self.dock_state.items.selected.insert(item);
        self.leave_panels(cx);
    }

    /// Adds an item to what is selected or takes it out.
    pub(super) fn toggle_item(&mut self, item: CanvasItemId, cx: &mut Context<Self>) {
        let selected = &mut self.dock_state.items.selected;
        if !selected.remove(&item) {
            selected.insert(item);
        }
        self.dock_state.only_selected = true;
        self.leave_panels(cx);
    }

    /// Selects everything on the canvas.
    pub(super) fn select_everything(&mut self, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvas() else {
            return;
        };
        let things = CanvasThings {
            nodes: canvas.nodes.keys().cloned().collect(),
            items: canvas.items().map(|item| item.id()).collect(),
        };
        self.select_things(things);
        self.dock_state.only_selected = true;
        cx.notify();
    }

    /// The keyboard leaves the panel it was in.
    fn leave_panels(&mut self, cx: &mut Context<Self>) {
        self.terminal_focus = None;
        self.dock_state.surface_focus = None;
        self.terminal_keys.observe(None);
        self.terminal_ime.observe(None);
        cx.notify();
    }

    /// Sends one edit of what is on the canvas, which one undo takes back.
    /// Whether it could be sent.
    pub(super) fn submit_items(&mut self, operations: Vec<Operation>) -> bool {
        let Some(epoch) = self.editable_epoch().filter(|_| !operations.is_empty()) else {
            return false;
        };
        let request = Request::EditItems {
            folder: self.folder.clone(),
            epoch: epoch.clone(),
            operations,
        };
        let sent = self.requests.try_send(request).is_ok();
        self.layout_send_failed = !sent;
        sent
    }

    /// How a selected item stands out.
    fn item_glow(&self, item: &CanvasItemId, cx: &App) -> Vec<BoxShadow> {
        let emphasis =
            if self.takes_drop(item) || self.skill_drops_on(item) || self.joined_by_item(item) {
                NodeEmphasis::DropTarget
            } else if self.dock_state.items.selected.contains(item) {
                NodeEmphasis::Selected
            } else if self.item_connected(item) {
                NodeEmphasis::Connected
            } else {
                NodeEmphasis::Idle
            };
        emphasis.glow(cx.theme().primary)
    }

    /// The areas of the shown canvas, larger ones first, so a nested area is
    /// on top.
    pub(super) fn render_areas(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let areas = cate_model::canvas::largest_first(&canvas.areas).into_iter();
        areas
            .map(|(id, area)| self.render_area(id, area, cx))
            .collect()
    }

    /// The notes and skills of the shown canvas.
    pub(super) fn render_notes(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let notes = canvas.notes.iter();
        let mut drawn: Vec<_> = notes
            .map(|(id, note)| self.render_note(id, note, cx))
            .collect();
        let skills = canvas.skills.iter();
        drawn.extend(skills.map(|(id, skill)| self.render_skill(id, skill, cx)));
        drawn
    }
}
