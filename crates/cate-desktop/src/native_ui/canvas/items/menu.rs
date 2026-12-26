//! The menus of items, an area's worktree, and taking items off
//! the canvas.

use super::super::{
    WorkspaceCanvas, surface_picker::surface_registry, worktree_menu::menu_rows,
    worktree_tab_switch::choice_id,
};
use crate::native_ui::design::{ActiveCateTheme, At, Menu, MenuRow, Picked, active_row, show_menu};
use cate_model::{
    AreaId, AreaPatch, CanvasItem, CanvasItemId, CanvasItemPatch, CanvasThings, Operation, PanelId,
    WorktreeId,
};
use cate_protocol::file_rpc::FilePath;
use gpui_kit::{Context, MouseDownEvent, PromptLevel, Stateful, Window};

/// The menu of an area's worktree switch.
fn switch_menu(area: &AreaId) -> String {
    format!("canvas-area-worktree-menu-{}", area.as_str())
}

/// What an area holds, as its delete question says it.
fn held(panels: usize, items: usize) -> String {
    let counted = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{count} {many}")),
    };
    let panels = counted(panels, "panel", "panels");
    let items = counted(items, "note, skill or area", "notes, skills and areas");
    let held: Vec<_> = panels.into_iter().chain(items).collect();
    format!("It holds {}.", held.join(" and "))
}

impl WorkspaceCanvas {
    pub(super) fn open_item_menu(
        &mut self,
        item: &CanvasItem,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.editable_epoch().is_none() || self.dock_state.items.edits(&item.id()) {
            return;
        }
        let (label, edit, remove) = match item {
            CanvasItem::Area { .. } => ("Area menu", Some("Rename"), "Delete Area…"),
            CanvasItem::Note { .. } => ("Note menu", Some("Edit"), "Remove Note"),
            CanvasItem::Skill { skill, .. } if skill.names.len() > 1 => {
                ("Skill list menu", None, "Remove List from Canvas")
            }
            CanvasItem::Skill { .. } => ("Skill menu", None, "Remove from Canvas"),
        };
        let id = item.id();
        let edited = id.clone();
        let edit = edit.map(|label| {
            let edit =
                move |view: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<Self>| {
                    view.edit_item(&edited, window, cx);
                };
            MenuRow::new("edit", label, cx.listener(edit))
        });
        let agents = match item {
            CanvasItem::Area {
                id: area,
                area: record,
            } => {
                let canvas = self.canvas.as_ref();
                let holds = canvas
                    .is_some_and(|canvas| !self.document.area_panels(canvas, area).is_empty());
                let bound = self.document.area_worktree(record).is_some();
                let area = area.clone();
                let review = move |view: &mut Self,
                                   _: &Picked,
                                   window: &mut Window,
                                   cx: &mut Context<Self>| {
                    view.review_area(&area, window, cx);
                };
                let row = MenuRow::new("review", "Review Changes", cx.listener(review));
                Some(row.enabled(holds || bound))
            }
            CanvasItem::Note { id, note } => Some(self.send_note_row(id, note, cx)),
            CanvasItem::Skill { skill, .. } => match skill.names.as_slice() {
                [name] => Some(self.skill_row(name, cx)),
                _ => None,
            },
        };
        let remove = MenuRow::new(
            "remove",
            remove,
            cx.listener(move |view, _: &Picked, window, cx| view.remove_item(&id, window, cx)),
        );
        let menu = Menu {
            id: "canvas-item-menu".into(),
            label: label.into(),
            groups: vec![edit.into_iter().chain(agents).collect(), vec![remove]],
            at: At::Pointer(event.position),
        };
        show_menu(menu, window, cx);
    }

    /// Takes an item off the canvas. An area that holds something asks what
    /// goes with it.
    pub(super) fn remove_item(
        &mut self,
        id: &CanvasItemId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = self.canvas.clone() else {
            return;
        };
        let item = |id: &CanvasItemId| CanvasThings {
            items: [id.clone()].into(),
            ..Default::default()
        };
        let CanvasItemId::Area { id: area } = id else {
            return self.close_things(canvas, item(id), false, window, cx);
        };
        let Some(title) = self.canvas().and_then(|canvas| canvas.areas.get(area)) else {
            return;
        };
        let title = super::area::shown_title(title).to_owned();
        let held_by = self.document.area_holdings(&canvas, area);
        if held_by.is_empty() {
            return self.close_things(canvas, item(id), false, window, cx);
        }
        let panels = self.document.area_panels(&canvas, area).len();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the area \u{201c}{title}\u{201d}?"),
            Some(&held(panels, held_by.items.len())),
            &[
                "Delete Area Only",
                "Delete Area and Everything in It",
                "Cancel",
            ],
            cx,
        );
        let (id, area) = (id.clone(), area.clone());
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                let things = match answer {
                    Ok(0) => item(&id),
                    Ok(1) => {
                        let mut things = view.document.area_holdings(&canvas, &area);
                        things.items.insert(id);
                        things
                    }
                    _ => return,
                };
                // The person already chose to close them all.
                view.close_things(canvas, things, true, window, cx);
            });
        })
        .detach();
    }

    /// Takes all that is selected off the canvas. Of several things an area
    /// goes alone; a single one asks.
    pub(in super::super) fn delete_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(item) = self.sole_item().cloned() {
            self.remove_item(&item, window, cx);
        } else if let Some(canvas) = self.canvas.clone() {
            self.close_things(canvas, self.selected_things(), false, window, cx);
        }
    }

    /// The worktree switch in an area's header, as on a terminal's tab. None
    /// while there is nothing to choose.
    pub(super) fn area_worktree_switch(
        &self,
        area: &AreaId,
        bound: Option<&WorktreeId>,
        cx: &Context<Self>,
    ) -> Option<Stateful<gpui_kit::Div>> {
        let rows = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        let ready = rows.iter().filter(|row| !row.removing).count();
        if self.editable_epoch().is_none() || (ready < 2 && bound.is_none()) {
            return None;
        }
        let key = bound.cloned();
        let row = rows.iter().find(|row| bound.is_some() && row.key == key);
        let name = row.map(|row| row.label.clone());
        let color = bound.and_then(|_| self.checkout_color(&key, cx));
        let (area, id) = (
            area.clone(),
            format!("canvas-area-worktree-{}", area.as_str()),
        );
        Some(self.worktree_switch(
            id,
            switch_menu(&area),
            name,
            color.unwrap_or(cx.cate().app.text_muted),
            move |view, cx| view.area_worktree_rows(&area, key.as_ref(), cx),
            cx,
        ))
    }

    fn area_worktree_rows(
        &self,
        area: &AreaId,
        bound: Option<&WorktreeId>,
        cx: &Context<Self>,
    ) -> Vec<Vec<MenuRow>> {
        let rows = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        let bind = |id: String, name: String, worktree: Option<WorktreeId>| {
            let (current, area) = (bound == worktree.as_ref(), area.clone());
            let row = MenuRow::new(
                id,
                name,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.bind_area(&area, worktree.clone(), window, cx);
                }),
            );
            if current {
                row.checked(true).enabled(false)
            } else {
                row
            }
        };
        let focus = bound.map(|id| self.focus_row(&rows, &Some(id.clone()), cx));
        let none = bind("none".into(), "No worktree".into(), None);
        // An area binds to a worktree the document records.
        let recorded = rows.into_iter().filter(|row| !row.removing);
        let recorded = recorded.filter_map(|row| {
            let id = choice_id(&row.key);
            Some(bind(id, row.name, Some(row.key?)))
        });
        vec![
            focus.flatten().into_iter().collect(),
            std::iter::once(none).chain(recorded).collect(),
        ]
    }

    /// Binding an area to a worktree also moves its panels there; unbinding
    /// leaves them where they are.
    fn bind_area(
        &mut self,
        area: &AreaId,
        worktree: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = self.canvas.clone() else {
            return;
        };
        let patch = CanvasItemPatch::Area {
            id: area.clone(),
            patch: AreaPatch {
                worktree: Some(worktree.clone()),
                ..Default::default()
            },
        };
        let bound = self.submit_items(vec![Operation::UpdateItem {
            canvas: canvas.clone(),
            patch,
        }]);
        if let Some(worktree) = worktree.filter(|_| bound) {
            let panels = self.document.area_worktree_panels(&canvas, area, &worktree);
            let panels = panels
                .into_iter()
                .filter(|panel| self.moves_with_areas(panel));
            let panels = panels.collect();
            self.switch_area_panels(panels, worktree, window, cx);
        }
    }

    /// Whether `panel` works in a checkout that binding its area changes: not a
    /// type without one, and not a file from outside every checkout.
    fn moves_with_areas(&self, panel: &PanelId) -> bool {
        let Some(record) = self.document.panels.get(panel) else {
            return false;
        };
        let outside = record.worktree.is_none()
            && matches!(
                record.editor_file_path(),
                Some(FilePath::Utf8(path)) if std::path::Path::new(&path).is_absolute()
            );
        let definition = surface_registry().get(record.kind);
        definition.is_some_and(|definition| definition.holds_worktree()) && !outside
    }

    /// The worktree an area's open switch points at, which tints the area.
    pub(super) fn previewed_worktree(
        &self,
        area: &AreaId,
        cx: &Context<Self>,
    ) -> Option<WorktreeId> {
        let active = active_row(&switch_menu(area), cx)??;
        let rows = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        let row = rows.into_iter().find(|row| choice_id(&row.key) == active)?;
        row.key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delete_question_counts_what_an_area_holds() {
        assert_eq!(held(1, 0), "It holds 1 panel.");
        assert_eq!(held(0, 1), "It holds 1 note, skill or area.");
        assert_eq!(
            held(2, 3),
            "It holds 2 panels and 3 notes, skills and areas."
        );
    }
}
