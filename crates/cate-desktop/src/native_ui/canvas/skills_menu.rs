//! The skills in the toolbar's popup of canvas items (Electron `SkillsMenu`):
//! what the workspace has, each row to drag onto the canvas and with a menu of
//! its own. "Add skill" turns it into the catalog (`skills_catalog`), which
//! keeps the popup open.

use super::{WorkspaceCanvas, skill_drag::PickedSkill, skills_catalog::Adding};
use crate::native_ui::{
    design::{
        Glyph, MenuList, MenuRow, MenuView, Picked, RowIcon, Tip, excerpt, icon_button, ui_px,
    },
    skills::{SkillsIntent, SkillsScreen, uninstall_question},
    worker::Request,
};
use cate_desktop::DesktopWorkspace;
use cate_model::skills::{SkillState, WorkspaceSkill, source_url};
use gpui_kit::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, KeyDownEvent, PromptLevel, Render,
    WeakEntity, Window,
    component::{Sizable, spinner::Spinner},
    div,
    prelude::*,
};
use std::sync::Arc;
use tokio::sync::mpsc;

const LIST: &str = "skills";
/// How high the lists get before they scroll.
pub(super) const HEIGHT: f32 = 300.0;

pub(super) struct SkillsMenu {
    pub(super) canvas: WeakEntity<WorkspaceCanvas>,
    folder: DesktopWorkspace,
    requests: mpsc::Sender<Request>,
    pub(super) screen: Arc<SkillsScreen>,
    list: Entity<MenuList>,
    pub(super) adding: Option<Adding>,
}

impl MenuView for SkillsMenu {
    fn pinned(&self) -> bool {
        self.adding.is_some()
    }
}

impl Focusable for SkillsMenu {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let adding = self.adding.as_ref().map(Adding::list);
        adding.unwrap_or(&self.list).focus_handle(cx)
    }
}

/// What a row says of a skill besides its name: only that something is off.
pub(super) fn off(state: &SkillState) -> Option<(&'static str, bool)> {
    match state {
        SkillState::Failed(_) => Some(("Failed", true)),
        SkillState::Missing => Some(("Not installed", false)),
        SkillState::Installed | SkillState::Installing => None,
    }
}

/// Of a description a hover label shows at most about three lines.
const DESCRIBED: usize = 130;
/// Of why a skill failed, all a person can act on.
const CAUSE: usize = 500;

/// What a skill says on hover, wherever it is listed: its name, and the start
/// of its description or why it failed. All of it describes the control.
pub(super) fn skill_tip(name: &str, skill: Option<&WorkspaceSkill>) -> Tip {
    let (more, most) = match skill {
        Some(skill) => match &skill.state {
            SkillState::Failed(cause) => (cause.clone(), CAUSE),
            _ => {
                let words: Vec<_> = skill.description.split_whitespace().collect();
                (words.join(" "), DESCRIBED)
            }
        },
        None => (String::new(), 0),
    };
    if more.is_empty() {
        return Tip::new(name.to_owned());
    }
    let shown = excerpt(&more, most);
    Tip::new(format!("{name}\n\n{shown}")).describing(format!("{name}\n\n{more}"))
}

impl SkillsMenu {
    pub(super) fn new(
        canvas: WeakEntity<WorkspaceCanvas>,
        folder: DesktopWorkspace,
        requests: mpsc::Sender<Request>,
        screen: Arc<SkillsScreen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = cx.new(|cx| MenuList::embedded(LIST, "Skills", vec![Vec::new()], window, cx));
        let mut menu = Self {
            canvas,
            folder,
            requests,
            screen,
            list,
            adding: None,
        };
        // A person may have put a skill there by hand.
        menu.ask(SkillsIntent::Rescan);
        menu.show(window, cx);
        menu
    }

    pub(super) fn ask(&self, intent: SkillsIntent) {
        let _ = self.requests.try_send(Request::Skills {
            folder: self.folder.clone(),
            intent,
        });
    }

    pub(super) fn update(
        &mut self,
        screen: &Arc<SkillsScreen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Arc::ptr_eq(&self.screen, screen) {
            self.screen = Arc::clone(screen);
            self.show(window, cx);
        }
    }

    /// Draws what is known now.
    pub(super) fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        self.list
            .update(cx, |list, cx| list.replace(rows, window, cx));
        self.show_adding(window, cx);
        cx.notify();
    }

    fn rows(&self, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let Some(known) = &self.screen.workspace else {
            return vec![vec![MenuRow::control("loading", |_, _| {
                loading("Loading skills")
            })]];
        };
        if !known.trusted {
            return vec![vec![MenuRow::note("Skills need a trusted workspace.")]];
        }
        let add = |view: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<Self>| {
            view.begin_adding(window, cx);
        };
        let add = MenuRow::new("add", "Add skill\u{2026}", cx.listener(add))
            .icon(RowIcon::Glyph(Glyph::Plus))
            .stays();
        let mut groups = Vec::new();
        if !known.skills.is_empty() {
            let skills = known.skills.iter().map(|skill| self.row(skill, cx));
            let hint = MenuRow::note("Drag onto the canvas");
            groups.push(std::iter::once(hint).chain(skills).collect());
        }
        groups.push(vec![add]);
        groups
    }

    fn row(&self, skill: &WorkspaceSkill, cx: &Context<Self>) -> MenuRow {
        let id = format!("skill:{}", skill.name);
        let origin = skill.origin.as_ref();
        let working = skill.state == SkillState::Installing;
        let picked = PickedSkill::of_workspace(skill);
        let canvas = self.canvas.clone();
        let mut row = MenuRow::handle(id, skill.title.clone())
            .bare()
            .beside(origin.map(|origin| origin.source.repo.clone()))
            .tipped(skill_tip(&skill.title, Some(skill)))
            .busy(working.then(|| format!("Installing {}", skill.title)))
            .drag(move |event, window, cx| {
                let _ = canvas.update(cx, |canvas, cx| {
                    canvas.begin_skill_drag(picked.clone(), None, event, window, cx);
                });
            });
        if let Some((says, wrong)) = off(&skill.state) {
            row = row.state(says, wrong);
        }
        if !working {
            let (view, skill) = (cx.weak_entity(), skill.clone());
            row = row.menu(move |_, _| Self::actions(&view, &skill));
        }
        if skill.state == SkillState::Installed {
            let (canvas, name) = (self.canvas.clone(), skill.name.clone());
            row = row.controls(move |_, _| {
                let (canvas, name) = (canvas.clone(), name.clone());
                icon_button(
                    format!("open-skill-{name}"),
                    Glyph::FileText,
                    Tip::new("Open SKILL.md").top(),
                )
                .xsmall()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = canvas.update(cx, |canvas, cx| {
                        canvas.close_flyout(window, cx);
                        canvas.open_skill(&name, window, cx);
                    });
                })
                .into_any_element()
            });
        }
        row
    }

    /// The menu of a skill of the workspace.
    fn actions(view: &WeakEntity<Self>, skill: &WorkspaceSkill) -> Vec<Vec<MenuRow>> {
        let origin = skill.origin.as_ref();
        let github = origin.map(|origin| {
            let page = source_url(&origin.source);
            MenuRow::new("github", "Open on GitHub", move |_, _, cx| {
                cx.open_url(&page)
            })
        });
        let installed = skill.state == SkillState::Installed;
        let path = skill.path.clone();
        let copy = installed.then(|| {
            MenuRow::new("copy", "Copy Path", move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
            })
        });
        let install = skill.to_install().map(|skill| {
            let view = view.clone();
            let label = if installed { "Update" } else { "Install again" };
            MenuRow::new("install", label, move |_, _, cx| {
                let _ = view.update(cx, |view, _| {
                    view.ask(SkillsIntent::Install(skill.clone()));
                });
            })
        });
        let (view, name) = (view.clone(), skill.name.clone());
        let uninstall = MenuRow::new("uninstall", "Uninstall\u{2026}", move |_, window, cx| {
            let _ = view.update(cx, |view, cx| view.uninstall(&name, window, cx));
        });
        let groups: [Vec<MenuRow>; 2] = [
            github.into_iter().chain(copy).collect(),
            install.into_iter().chain([uninstall]).collect(),
        ];
        let groups = groups.into_iter();
        groups.filter(|group| !group.is_empty()).collect()
    }

    fn uninstall(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let placed = self
            .canvas
            .read_with(cx, |canvas, _| canvas.document.skill_placements(name).len());
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Uninstall {name}?"),
            Some(&uninstall_question(name, placed.unwrap_or_default())),
            &["Uninstall", "Cancel"],
            cx,
        );
        let name = name.to_owned();
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, _| view.ask(SkillsIntent::Uninstall(name)));
            }
        })
        .detach();
    }

    /// Escape goes back one list before it closes the popup.
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.key_while_adding(event, window, cx) {
            cx.stop_propagation();
        }
    }
}

pub(super) fn loading(what: &'static str) -> gpui_kit::AnyElement {
    div()
        .id(what)
        .role(gpui_kit::Role::Status)
        .aria_label(what)
        .py_2()
        .flex()
        .justify_center()
        .child(Spinner::new().small())
        .into_any_element()
}

impl Render for SkillsMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.adding {
            Some(adding) => adding.draw(),
            None => div()
                .max_h(ui_px(HEIGHT))
                .flex()
                .flex_col()
                .child(self.list.clone()),
        };
        div()
            .w_full()
            .capture_key_down(cx.listener(Self::key))
            .child(body)
    }
}

impl WorkspaceCanvas {
    /// What the runtime says of the workspace's skills.
    pub(in crate::native_ui) fn update_skills(
        &mut self,
        screen: &Arc<SkillsScreen>,
        cx: &mut Context<Self>,
    ) {
        if !Arc::ptr_eq(&self.dock_state.skills.screen, screen) {
            self.dock_state.skills.screen = Arc::clone(screen);
            cx.notify();
        }
    }

    pub(super) fn ask_skills(&self, intent: SkillsIntent) {
        let _ = self.requests.try_send(Request::Skills {
            folder: self.folder.clone(),
            intent,
        });
    }

    /// The menu starts anew each time its popup opens.
    pub(super) fn renew_skills_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (canvas, folder) = (cx.weak_entity(), self.folder.clone());
        let (requests, screen) = (
            self.requests.clone(),
            Arc::clone(&self.dock_state.skills.screen),
        );
        let menu = cx.new(|cx| SkillsMenu::new(canvas, folder, requests, screen, window, cx));
        self.dock_state.skills.menu = Some(menu);
    }

    pub(super) fn refresh_skills_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let screen = Arc::clone(&self.dock_state.skills.screen);
        if let Some(menu) = self.dock_state.skills.menu.clone() {
            menu.update(cx, |menu, cx| menu.update(&screen, window, cx));
        }
    }

    /// Shows a skill's file in a Files panel.
    pub(super) fn open_skill(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let known = self.dock_state.skills.screen.skill(name);
        if known.is_some_and(|skill| skill.state == SkillState::Installed) {
            let path = format!(
                "{}/{name}/{}",
                cate_model::skills::SKILL_FOLDER,
                cate_model::skills::SKILL_ENTRY
            );
            let path = cate_model::FilePath::Utf8(path);
            self.open_file_panel(path, None, None, window, cx);
        }
    }
}

/// What the canvas has of the skills.
#[derive(Default)]
pub(super) struct Skills {
    pub screen: Arc<SkillsScreen>,
    pub menu: Option<Entity<SkillsMenu>>,
    pub drag: Option<super::skill_drag::SkillDrag>,
}
