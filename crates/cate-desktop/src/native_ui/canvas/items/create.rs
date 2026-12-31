//! New areas and notes. One lands at the point the canvas menu opened at,
//! else where the placement picker says, and is written in at once.

use super::super::{
    MIN_ZOOM, WorkspaceCanvas,
    camera::center_of,
    flyouts::{Flyout, NEW_ITEM_MENU},
    menu_commands::CanvasCommand,
    toolbar::{tool_glyph, tool_size},
};
use crate::native_ui::{
    bind_button_action,
    design::{Glyph, MenuRow, Picked, RowIcon, Tip, Tipped, icon, show_menu_view, ui_px},
    settings::DEVICE_NAME,
};
use cate_desktop::snap_node_origin;
use cate_model::{
    AreaId, CanvasArea, CanvasItem, CanvasNote, NoteId, Operation, PanelSize, PlacementSubject,
    Point, Rect,
    canvas::{PlacementPlan, Spot},
};
use gpui_kit::{
    AnyElement, Context, IntoElement, Window,
    component::{
        Disableable, Selectable,
        button::{Button, ButtonVariants as _},
    },
    prelude::*,
};

/// The row that turns into the skills.
const SKILLS: &str = "canvas-skills";

/// Screen points kept free around a new item, for its bar and the toolbar.
const SHOW_MARGIN: f64 = 96.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum NewItem {
    Note,
    Area,
}

impl NewItem {
    pub(in super::super) fn label(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Area => "area",
        }
    }

    pub(in super::super) fn subject(self) -> PlacementSubject {
        match self {
            Self::Note => PlacementSubject::Brief,
            Self::Area => PlacementSubject::Area,
        }
    }

    pub(in super::super) fn glyph(self) -> Glyph {
        match self {
            Self::Note => Glyph::StickyNote,
            Self::Area => Glyph::SquareDashed,
        }
    }

    pub(in super::super) fn size(self) -> PanelSize {
        let rect = self.at(Point { x: 0.0, y: 0.0 }, Vec::new());
        PanelSize {
            width: rect.width,
            height: rect.height,
        }
    }

    fn at(self, point: Point, around: Vec<Rect>) -> Rect {
        match self {
            Self::Note => CanvasNote::new_rect(point),
            Self::Area => CanvasArea::new_rect(point, around),
        }
    }
}

/// The zoom, at most `zoom`, that shows `rect` whole in a scene.
fn shows_whole(rect: Rect, (width, height): (f64, f64), zoom: f64) -> f64 {
    let fit = |scene: f64, size: f64| (scene - 2.0 * SHOW_MARGIN) / size;
    zoom.min(fit(width, rect.width))
        .min(fit(height, rect.height))
        .max(MIN_ZOOM)
}

impl WorkspaceCanvas {
    /// The toolbar's button for what is no panel.
    pub(in super::super) fn new_item_button(
        &self,
        horizontal: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self.flyout_shows(Flyout::NewItem, window, cx);
        let tip = Tip::new("Notes, areas and skills").suppressed(open);
        let button = bind_button_action(
            Button::new("canvas-new-item-button")
                .ghost()
                .accessibility_label("Notes, areas and skills")
                .tip(if horizontal { tip.top() } else { tip.right() })
                .map(|button| tool_size(button, cx))
                .group("canvas-new-item-button")
                .child(tool_glyph(
                    "canvas-new-item-button",
                    icon(Glyph::StickyNote).size(ui_px(16.0)),
                    open,
                    cx,
                ))
                .selected(open)
                .expanded(open)
                .disabled(self.editable_epoch().is_none()),
            cx,
            |view: &mut Self, window, cx| view.open_flyout(Flyout::NewItem, window, cx),
        );
        self.flyout_trigger(Flyout::NewItem, button, cx)
            .into_any_element()
    }

    pub(in super::super) fn new_item_rows(&self, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let area = if self.area_goes_around() {
            "Area around selection"
        } else {
            "Area"
        };
        let rows = [(NewItem::Note, "Note"), (NewItem::Area, area)];
        let row = |(kind, label): (NewItem, &'static str)| {
            let add =
                move |view: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<Self>| {
                    view.add_item(kind, None, window, cx);
                };
            let id = format!("canvas-new-{}", kind.label());
            MenuRow::new(id, label, cx.listener(add))
                .icon(RowIcon::Glyph(kind.glyph()))
                .quiet()
                .enabled(self.editable_epoch().is_some())
        };
        let menu = self.dock_state.skills.menu.as_ref();
        let skills = menu.map(|menu| {
            MenuRow::view(SKILLS, "Skills", menu)
                .icon(RowIcon::Glyph(Glyph::Puzzle))
                .keys(Some(CanvasCommand::OpenSkillsMenu.action()))
                .enabled(self.editable_epoch().is_some())
        });
        vec![
            skills
                .into_iter()
                .chain(rows.into_iter().map(row))
                .collect(),
        ]
    }

    /// Opens the skills in the toolbar's popup of canvas items.
    pub(in super::super) fn open_skills_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_flyout(Flyout::NewItem, window, cx);
        if self.flyout_shows(Flyout::NewItem, window, cx) {
            show_menu_view(NEW_ITEM_MENU, SKILLS, window, cx);
        }
    }

    /// Whether a new area goes around what is selected: panels, or several
    /// items. One item alone is what the area is placed beside.
    pub(in super::super) fn area_goes_around(&self) -> bool {
        !self.selection.is_empty() || self.selection_size() > 1
    }

    /// Adds a note or an area at a canvas point, else where the person places
    /// it.
    pub(in super::super) fn add_item(
        &mut self,
        kind: NewItem,
        point: Option<Point>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editable_epoch().is_none() {
            return;
        }
        if kind == NewItem::Area && self.area_goes_around() {
            let around = self.selected_rects();
            let rect = kind.at(Point { x: 0.0, y: 0.0 }, around);
            self.make_item(kind, rect, Vec::new(), cx);
            self.show_new_item(rect, self.heading(window).zoom, window);
        } else if let Some(point) = point {
            let rect = kind.at(point, Vec::new());
            let rect = snap_node_origin(rect).unwrap_or(rect);
            self.make_item(kind, rect, Vec::new(), cx);
            // A note opens under the pointer; an area is larger than most views.
            if kind == NewItem::Area {
                self.show_new_item(rect, self.heading(window).zoom, window);
            }
        } else {
            match self.plan_new_item(kind, window) {
                Some(PlacementPlan::Place(spot)) => {
                    let zoom = self.heading(window).zoom;
                    self.place_new_item(kind, spot, None, zoom, window, cx);
                }
                Some(PlacementPlan::Pick(spots)) => {
                    self.begin_item_placement(kind, spots, window, cx);
                }
                None => {}
            }
        }
    }

    /// Puts a new item at a picked spot and shows it whole, in one edit with
    /// the room it needs and an `area` made for it.
    pub(in super::super) fn place_new_item(
        &mut self,
        kind: NewItem,
        spot: Spot,
        area: Option<Operation>,
        zoom: f64,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        let mut with = self.document.growth_changes(canvas, &spot.grows);
        with.extend(area);
        self.make_item(kind, spot.rect, with, cx);
        self.show_new_item(spot.rect, zoom, window);
    }

    /// The edit that makes an area at `rect`.
    pub(in super::super) fn new_area(&self, rect: Rect) -> Option<Operation> {
        self.new_item(NewItem::Area, rect)
    }

    fn new_item(&self, kind: NewItem, rect: Rect) -> Option<Operation> {
        let canvas = self.canvas.clone()?;
        let mut nonce = [0; 16];
        cate_foundation::fill_random(&mut nonce).ok()?;
        let id = format!("{}-{:032x}", kind.label(), u128::from_le_bytes(nonce));
        let item = match kind {
            NewItem::Note => CanvasItem::Note {
                id: NoteId::new(id).ok()?,
                note: CanvasNote {
                    rect,
                    text: String::new(),
                    author: Some(DEVICE_NAME.into()),
                },
            },
            NewItem::Area => CanvasItem::Area {
                id: AreaId::new(id).ok()?,
                area: self.canvas()?.new_area(rect),
            },
        };
        Some(Operation::AddItem { canvas, item })
    }

    /// Makes an item in one edit after `with`.
    fn make_item(
        &mut self,
        kind: NewItem,
        rect: Rect,
        mut with: Vec<Operation>,
        cx: &mut Context<Self>,
    ) {
        let Some(make) = self.new_item(kind, rect) else {
            return;
        };
        let Operation::AddItem { item, .. } = &make else {
            return;
        };
        let id = item.id();
        with.push(make);
        if self.submit_items(with) {
            self.select_node(None);
            self.leave_panels(cx);
            self.dock_state.items.made = Some(id);
        }
    }

    /// Centers a new item, zooming out as far as it takes to show it whole.
    fn show_new_item(&mut self, rect: Rect, zoom: f64, window: &Window) {
        let fit = shows_whole(rect, self.scene_dimensions(window), zoom);
        self.move_camera(Some(center_of(rect)), Some(fit), window);
    }

    /// Selects a new item and starts writing in it, once the document has it.
    pub(in super::super) fn write_in_new_item(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let made = &self.dock_state.items.made;
        let Some(item) = made.clone().filter(|id| self.document.has_item(id)) else {
            return;
        };
        self.dock_state.items.made = None;
        if self.canvas().is_some_and(|canvas| canvas.has_item(&item)) {
            self.select_item(item.clone(), cx);
            self.edit_item(&item, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_item_is_shown_whole_without_zooming_in() {
        let rect = |width, height| Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let scene = (1392.0, 1092.0);
        assert_eq!(shows_whole(rect(240.0, 160.0), scene, 1.0), 1.0);
        assert_eq!(shows_whole(rect(2400.0, 800.0), scene, 1.0), 0.5);
        assert_eq!(shows_whole(rect(2400.0, 800.0), scene, 0.4), 0.4);
        assert_eq!(shows_whole(rect(90_000.0, 800.0), scene, 1.0), MIN_ZOOM);
    }
}
