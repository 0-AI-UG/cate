//! A skill of the workspace on the canvas, or several in one list: flat paper
//! in its color, as a note. It only names them; one whose files are not there
//! says so and offers to install it again. Dragged onto another it joins that
//! list, and a skill of a list is dragged out of it (`skill_drag`).

use super::{
    super::{
        WorkspaceCanvas,
        skill_drag::PickedSkill,
        skills_menu::{off, skill_tip},
    },
    item_color,
    note::{RADIUS, TEXT, card_shadow},
    paper,
};
use crate::native_ui::{
    design::{
        ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tip, Tipped, icon, icon_button,
        show_menu,
    },
    skills::SkillsIntent,
};
use cate_model::{
    CanvasItem, CanvasItemId, CanvasSkill, CanvasSkillId, Point, RelationEnd, SKILL_HEADER,
    SKILL_ROW, skills::SkillState,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, MouseDownEvent, Role, SharedString, Window,
    component::{Sizable, spinner::Spinner},
    div,
    prelude::*,
    px,
};

/// Of the marks before the names.
const MARK: f32 = 14.0;

impl WorkspaceCanvas {
    pub(super) fn render_skill(
        &self,
        id: &CanvasSkillId,
        skill: &CanvasSkill,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = CanvasItem::Skill {
            id: id.clone(),
            skill: skill.clone(),
        };
        let color = item_color(&self.document, &item, cx);
        let app = &cx.cate().app;
        let (text, muted) = (app.text_primary, app.text_muted);
        let key = item.id();
        let rect = self.live_item_rect(&key, skill.rect);
        let mut shadows = vec![card_shadow()];
        shadows.extend(self.item_glow(&key, cx));
        let count = skill.names.len();
        let list = count > 1;
        let header = list.then(|| {
            div()
                .flex_none()
                .h(px(SKILL_HEADER as f32))
                .px(px(13.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(12.0))
                .text_color(muted)
                .child(icon(Glyph::Puzzle).size(px(MARK)))
                .child(format!("{count} skills"))
        });
        let rows: Vec<_> = skill
            .names
            .iter()
            .map(|name| self.render_skill_name(id, name, list, cx))
            .collect();
        let label = if list {
            format!("{count} skills")
        } else {
            format!("Skill {}", skill.names.first().map_or("", String::as_str))
        };
        let (pressed, only) = (key, (!list).then(|| skill.names[0].clone()));
        let group = SharedString::from(format!("canvas-skill-{}", id.as_str()));
        let port = self.item_port(
            RelationEnd::Skill { id: id.clone() },
            match list {
                true => "Drag to a terminal or an area to give it these skills",
                false => "Drag to a terminal or an area to give it this skill",
            },
            Point {
                x: rect.width,
                y: rect.height / 2.0,
            },
            Point {
                x: rect.x + rect.width,
                y: rect.y + rect.height / 2.0,
            },
            Some(group.clone()),
            cx,
        );
        div()
            .id(group.clone())
            .group(group)
            .role(Role::Group)
            .aria_label(label)
            .aria_value(skill.names.join(", "))
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.width as f32))
            .h(px(rect.height as f32))
            .cursor_grab()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    if event.click_count == 2
                        && let Some(name) = &only
                    {
                        cx.stop_propagation();
                        view.open_skill(name, window, cx);
                        return;
                    }
                    view.press_item(&pressed, None, event, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event, window, cx| {
                    view.open_item_menu(&item, event, window, cx);
                }),
            )
            .flex()
            .flex_col()
            .rounded(px(RADIUS))
            .bg(paper(color, 0.22, 0.07, 0.3, cx))
            .shadow(shadows)
            .text_size(px(TEXT))
            .text_color(text)
            .children(header)
            .children(rows)
            .children(port)
            .into_any_element()
    }

    /// One skill of an item: the whole of it, or a row of its list, which is
    /// dragged out by itself.
    fn render_skill_name(
        &self,
        item: &CanvasSkillId,
        name: &str,
        in_list: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let screen = &self.dock_state.skills.screen;
        let skill = screen.skill(name);
        // Nothing is said while the workspace's skills are not known.
        let state = match (&screen.workspace, skill) {
            (None, _) => None,
            (Some(_), Some(skill)) => Some(skill.state.clone()),
            (Some(_), None) => Some(SkillState::Missing),
        };
        let says = state.as_ref().and_then(off);
        let app = &cx.cate().app;
        let (muted, danger, hover) = (app.text_muted, app.git_deleted, app.hover);
        let mark = if in_list {
            Glyph::GripVertical
        } else {
            Glyph::Puzzle
        };
        let installing = (state == Some(SkillState::Installing)).then(|| {
            div()
                .id("installing")
                .role(Role::Status)
                .aria_label(format!("Installing {name}"))
                .flex_none()
                .text_color(muted)
                .child(Spinner::new().xsmall())
        });
        let absent = says.map(|(says, wrong)| {
            let again = name.to_owned();
            let button = icon_button(
                format!("install-again-{name}"),
                Glyph::RefreshCw,
                Tip::new("Install again").top(),
            )
            .xsmall()
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.ask_skills(SkillsIntent::Reinstall(again.clone()));
            }));
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("skill-state")
                        .role(Role::Label)
                        .aria_label(says)
                        .text_size(px(11.0))
                        .text_color(if wrong { danger } else { muted })
                        .child(says),
                )
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(button),
                )
        });
        let row = div()
            .id(format!("canvas-skill-{}-{name}", item.as_str()))
            .tip(skill_tip(name, skill))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(icon(mark).size(px(MARK)).text_color(muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(says.is_some(), |name| name.text_color(muted))
                    .child(name.to_owned()),
            )
            .children(installing)
            .children(absent);
        if !in_list {
            return row.px(px(13.0)).size_full().into_any_element();
        }
        let (pressed, menu) = (
            (item.clone(), name.to_owned()),
            (item.clone(), name.to_owned()),
        );
        row.role(Role::ListItem)
            .aria_label(name.to_owned())
            .flex_none()
            .h(px(SKILL_ROW as f32))
            .mx(px(6.0))
            .px(px(9.0))
            .rounded(px(RADIUS))
            .hover(|row| row.bg(hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event, window, cx| {
                    let (item, name) = &pressed;
                    view.press_skill(item, name, event, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event, window, cx| {
                    let (item, name) = &menu;
                    view.open_listed_menu(item, name, event, window, cx);
                }),
            )
            .into_any_element()
    }

    /// A press on a skill of a list. In a group, or with Shift, a row is its
    /// list, whose press this is.
    fn press_skill(
        &mut self,
        item: &CanvasSkillId,
        name: &str,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = CanvasItemId::Skill { id: item.clone() };
        let selected = self.dock_state.items.selected.contains(&list);
        if event.modifiers.shift
            || selected && self.selection_size() > 1
            || self.editable_epoch().is_none()
        {
            return;
        }
        cx.stop_propagation();
        self.focus.focus(window, cx);
        if event.click_count == 2 {
            self.open_skill(name, window, cx);
            return;
        }
        self.select_item(list, cx);
        let known = self.dock_state.skills.screen.skill(name);
        // Moving it installs nothing.
        let skill = PickedSkill {
            install: None,
            name: known.map_or(name, |skill| &skill.name).to_owned(),
        };
        self.begin_skill_drag(skill, Some(item.clone()), event, window, cx);
    }

    /// The first row of a skill's menu.
    pub(super) fn skill_row(&self, name: &str, cx: &Context<Self>) -> MenuRow {
        let screen = &self.dock_state.skills.screen;
        let state = screen.skill(name).map(|skill| &skill.state);
        let absent = matches!(
            state,
            None | Some(SkillState::Missing | SkillState::Failed(_))
        );
        let name = name.to_owned();
        if absent && screen.workspace.is_some() {
            let again =
                move |view: &mut Self, _: &Picked, _: &mut Window, _: &mut Context<Self>| {
                    view.ask_skills(SkillsIntent::Reinstall(name.clone()));
                };
            return MenuRow::new("install", "Install Again", cx.listener(again));
        }
        let there = state == Some(&SkillState::Installed);
        let open =
            move |view: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<Self>| {
                view.open_skill(&name, window, cx);
            };
        MenuRow::new("open", "Open SKILL.md", cx.listener(open)).enabled(there)
    }

    /// The menu of a skill of a list, whose colors are in the list's own.
    fn open_listed_menu(
        &mut self,
        item: &CanvasSkillId,
        name: &str,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.editable_epoch().is_none() {
            return;
        }
        let row = self.skill_row(name, cx);
        let (item, name) = (item.clone(), name.to_owned());
        let remove = move |view: &mut Self, _: &Picked, _: &mut Window, _: &mut Context<Self>| {
            let edit = view.document.take_skill_out(&item, &name);
            view.submit_items(edit.into_iter().collect());
        };
        let remove = MenuRow::new("remove", "Remove from Canvas", cx.listener(remove));
        let menu = Menu {
            id: "canvas-item-menu".into(),
            label: "Skill menu".into(),
            groups: vec![vec![row], vec![remove]],
            at: At::Pointer(event.position),
        };
        show_menu(menu, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::skills::WorkspaceSkill;

    #[test]
    fn a_skill_says_its_name_and_the_start_of_its_description_or_why_it_failed() {
        let skill = |state, description: &str| WorkspaceSkill {
            name: "pdf".into(),
            title: "PDF".into(),
            description: description.into(),
            state,
            path: String::new(),
            origin: None,
        };
        let says =
            |state, description: &str| skill_tip("pdf", Some(&skill(state, description))).text();
        let short = says(SkillState::Installed, "Reads\nPDFs.");
        assert_eq!(short, "pdf\n\nReads PDFs.");
        let long = says(SkillState::Installed, &"Reads many PDFs. ".repeat(40));
        assert!(long.ends_with("many\u{2026}") || long.ends_with("PDFs.\u{2026}"));
        assert!(long.len() < 150, "{long}");
        let cause = "Offline. ".repeat(30);
        let failed = says(SkillState::Failed(cause.clone()), "Reads PDFs.");
        assert_eq!(failed, format!("pdf\n\n{cause}"));
        assert_eq!(skill_tip("pdf", None).text(), "pdf");
    }
}
