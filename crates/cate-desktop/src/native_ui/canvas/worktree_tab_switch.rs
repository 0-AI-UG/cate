//! The worktree switch on a terminal, Review or Files tab, ported from the legacy
//! `WorktreeTabSwitch`: with two or more ready checkouts, the tab shows a fork glyph and its checkout's name in that checkout's color. A
//! click opens the checkouts, the current one checked and not pickable;
//! picking another moves the same panel there (`SetPanelWorktree`; the
//! primary checkout binds no worktree). The runtime moves a Files panel, which
//! shows the same file of the other checkout or a draft with its text.

use super::{
    WorkspaceCanvas,
    detached::update_in_window,
    worktree_lens::LensSource,
    worktree_menu::{MenuRow as WorktreeRow, menu_rows},
    worktree_tint::worktree_choices,
};
use crate::native_ui::{
    design::{
        ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tipped, active_row, show_menu, ui_px,
    },
    worktree_lifecycle::{KeptEditor, WorktreeIntent},
};
use cate_model::{Document, Operation, PanelId, PanelKind, WorktreeId, WorktreeStatus};
use cate_protocol::{
    ClosingAgent,
    repository_rpc::{Checkouts, MoveEditorRequest},
};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, Div, Hsla, MouseButton, PromptLevel, Role,
    Stateful, Window, canvas,
    component::{Icon, Sizable},
    div,
    prelude::*,
};
use std::{cell::Cell, rc::Rc};

#[cfg(test)]
mod tests;

/// A request to move an Editor, and the window to ask in.
pub(super) struct EditorMove {
    request: MoveEditorRequest,
    window: AnyWindowHandle,
}

/// The checkout `panel` works in, as a menu row key (`None` is the
/// primary), when its tab shows a switch: a terminal, Review or Files panel,
/// with two or more ready checkouts, bound to a ready one or to none.
pub(super) fn current_checkout(
    document: &Document,
    root: Option<&str>,
    panel: &PanelId,
) -> Option<Option<WorktreeId>> {
    let record = document.panels.get(panel)?;
    if !matches!(
        record.kind,
        PanelKind::Terminal | PanelKind::Review | PanelKind::Editor
    ) || worktree_choices(document, root, &Checkouts::default()).is_empty()
    {
        return None;
    }
    match &record.worktree {
        None => Some(None),
        Some(id) => document
            .worktrees
            .get(id)
            .filter(|worktree| worktree.status == WorktreeStatus::Ready)
            .map(|_| Some(id.clone())),
    }
}

/// The entry that puts the canvas lens on the tab's checkout or takes it off.
fn focus_label(checkout: &str, focused: bool) -> String {
    if focused {
        return "Clear focus".to_owned();
    }
    format!("Focus \u{201c}{checkout}\u{201d} on canvas")
}

/// The session's `dirty` refusal and what switching does about it (Electron
/// `switchQuestion`). An agent whose conversation goes along says so.
pub(super) fn switch_question(
    program: Option<&str>,
    agent: Option<&ClosingAgent>,
    title: &str,
) -> String {
    match agent.filter(|agent| agent.resumes) {
        Some(agent) => format!(
            "{} is working in {title}. Interrupt it and continue its session in the other \
             worktree?",
            agent.name
        ),
        None => format!(
            "{} is running in {title}. Switch the worktree anyway?",
            program.unwrap_or("A process")
        ),
    }
}

/// Legacy asks with the Editor's `dirty` refusal the same way.
fn unsaved_question(title: &str) -> String {
    format!("{title} has unsaved changes. Switch the worktree anyway?")
}

/// Whether another Editor shows the same file, so that moving `panel` loses
/// none of its edits.
fn shown_elsewhere(document: &Document, panel: &PanelId) -> bool {
    let Some(record) = document.panels.get(panel) else {
        return false;
    };
    let file = record.editor_file_path();
    file.is_some()
        && document.panels.iter().any(|(id, other)| {
            id != panel && other.worktree == record.worktree && other.editor_file_path() == file
        })
}

/// The edit moving `panel` to checkout `target`, or none when it is
/// already there.
pub(super) fn switch_operation(
    document: &Document,
    panel: &PanelId,
    target: Option<WorktreeId>,
) -> Option<Operation> {
    let record = document.panels.get(panel)?;
    (record.worktree != target).then(|| Operation::SetPanelWorktree {
        id: panel.clone(),
        worktree: target,
    })
}

/// The menu of `panel`'s switch.
fn switch_id(panel: &PanelId) -> String {
    format!("dock-tab-worktree-menu-{}", panel.as_str())
}

/// The menu row of one checkout.
pub(super) fn choice_id(checkout: &Option<WorktreeId>) -> String {
    match checkout {
        Some(id) => format!("worktree-{}", id.as_str()),
        None => "primary".into(),
    }
}

impl WorkspaceCanvas {
    /// The tab's Worktree switch, when it shows one.
    pub(super) fn worktree_tab_switch(
        &self,
        panel: &PanelId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let current = current_checkout(&self.document, self.workspace_root(), panel)?;
        let rows = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        let row = rows.iter().find(|row| row.key == current)?;
        let muted = cx.cate().app.text_muted;
        let color = cx.cate().worktree_color(&row.color).unwrap_or(muted);
        let (target, checkout) = (panel.clone(), current.clone());
        let (source, key) = (LensSource::Tab(panel.clone()), current);
        let button = self.worktree_switch(
            format!("dock-tab-worktree-{}", panel.as_str()),
            switch_id(panel),
            Some(row.label.clone()),
            color,
            move |view, cx| view.worktree_tab_switch_rows(&target, &checkout, cx),
            cx,
        );
        let button = button.on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
            view.hover_checkout(source.clone(), key.clone(), *hovered, cx);
        }));
        Some(button.into_any_element())
    }

    /// The button that opens the checkouts to switch to, with the `name` of
    /// the current one.
    pub(super) fn worktree_switch(
        &self,
        id: String,
        menu: String,
        name: Option<String>,
        color: Hsla,
        rows: impl Fn(&Self, &Context<Self>) -> Vec<Vec<MenuRow>> + 'static,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let hover = cx.cate().app.hover;
        let open = active_row(&menu, cx).is_some();
        let place = Rc::new(Cell::new(Bounds::default()));
        let drawn = Rc::clone(&place);
        let tip = name.as_ref().map(|name| format!("Worktree: {name}"));
        div()
            .id(id)
            .role(Role::Button)
            .aria_label("Worktree")
            .tip(tip.unwrap_or_else(|| "Worktree".into()))
            .relative()
            .flex()
            .min_w_0()
            .max_w(ui_px(120.0))
            .items_center()
            .gap_1()
            .px_1()
            .h(ui_px(18.0))
            .rounded_md()
            .text_xs()
            .text_color(color)
            .hover(move |button| button.bg(hover))
            .when(open, move |button| button.bg(hover))
            .child(
                Icon::default()
                    .path(Glyph::GitFork.path())
                    .xsmall()
                    .text_color(color),
            )
            .children(name.map(|name| div().min_w_0().truncate().child(name)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                let groups = rows(view, cx);
                show_menu(
                    Menu {
                        id: menu.clone().into(),
                        label: "Worktree".into(),
                        groups,
                        at: At::ButtonStart(place.get()),
                    },
                    window,
                    cx,
                );
                cx.notify();
            }))
            .child(
                canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
    }

    /// The row that puts the canvas lens on `checkout` or takes it off.
    pub(super) fn focus_row(
        &self,
        rows: &[WorktreeRow],
        checkout: &Option<WorktreeId>,
        cx: &Context<Self>,
    ) -> Option<MenuRow> {
        let focused = self.focused_checkout().as_ref() == Some(checkout);
        let row = rows.iter().find(|row| &row.key == checkout)?;
        let next = (!focused).then(|| checkout.clone());
        Some(MenuRow::new(
            "focus",
            focus_label(&row.label, focused),
            cx.listener(move |view, _: &Picked, _, cx| {
                view.focus_checkout(next.clone());
                cx.notify();
            }),
        ))
    }

    /// Focus on the canvas, then the checkouts. The current one is checked
    /// and cannot be picked again.
    fn worktree_tab_switch_rows(
        &self,
        panel: &PanelId,
        current: &Option<WorktreeId>,
        cx: &Context<Self>,
    ) -> Vec<Vec<MenuRow>> {
        let rows = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        let focus = self.focus_row(&rows, current, cx);
        let checkouts = rows.into_iter().filter(|row| !row.removing).map(|row| {
            let (panel, target) = (panel.clone(), row.key.clone());
            let choice = MenuRow::new(
                choice_id(&row.key),
                row.name,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.ask_switch_panel_worktree(&panel, target.clone(), window, cx);
                    cx.notify();
                }),
            );
            if &row.key == current {
                choice.checked(true).enabled(false)
            } else {
                choice
            }
        });
        vec![focus.into_iter().collect(), checkouts.collect()]
    }

    /// The color of the checkout `panel`'s open switch points at.
    pub(super) fn previewed_tint(&self, panel: &PanelId, cx: &App) -> Option<Hsla> {
        let active = active_row(&switch_id(panel), cx)??;
        let rows = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        let row = rows.iter().find(|row| choice_id(&row.key) == active)?;
        self.checkout_color(&row.key, cx)
    }

    /// Legacy `switchPanelWorktree`: the runtime restarts a terminal in its
    /// new checkout, so one running a program asks first.
    fn ask_switch_panel_worktree(
        &mut self,
        panel: &PanelId,
        target: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A lens on another checkout would dim the panel that was just moved.
        if self
            .focused_checkout()
            .is_some_and(|focused| focused != target)
        {
            self.focus_checkout(None);
        }
        let record = self.document.panels.get(panel);
        if record.is_some_and(|record| record.kind == PanelKind::Editor) {
            let request = MoveEditorRequest {
                panel: panel.clone(),
                worktree: target,
                discard: false,
            };
            // Text typed just now may not have reached the runtime.
            if self.unsaved_editor(panel, cx).is_some() && !shown_elsewhere(&self.document, panel) {
                self.ask_move_unsaved_editor(request, window, cx);
            } else {
                self.move_editor(request, window);
            }
            return;
        }
        self.switch_panel_worktree(panel, target, window, cx);
    }

    fn move_editor(&mut self, request: MoveEditorRequest, window: &Window) {
        let window = window.window_handle();
        self.asked_editor_move(request, window);
    }

    /// Moves an Editor along with others: the window that shows the canvas
    /// says why it stayed.
    pub(super) fn move_editor_to(
        &mut self,
        panel: PanelId,
        worktree: Option<WorktreeId>,
        discard: bool,
        window: AnyWindowHandle,
    ) {
        let request = MoveEditorRequest {
            panel,
            worktree,
            discard,
        };
        self.asked_editor_move(request, window);
    }

    fn asked_editor_move(&mut self, request: MoveEditorRequest, window: AnyWindowHandle) {
        let moves = &mut self.dock_state.worktree_menu.editor_moves;
        moves.retain(|asked| asked.request.panel != request.panel);
        moves.push(EditorMove {
            request: request.clone(),
            window,
        });
        self.send_worktree_intent(WorktreeIntent::MoveEditor(request));
    }

    fn ask_move_unsaved_editor(
        &mut self,
        request: MoveEditorRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(record) = self.document.panels.get(&request.panel) else {
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &unsaved_question(&record.title),
            None,
            &["Switch", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = update_in_window(&view, cx, |view, window, cx| {
                    let discard = true;
                    view.move_editor(MoveEditorRequest { discard, ..request }, window);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The runtime kept an Editor where it was. The window that asked for the
    /// move says why, or asks about the unsaved edits.
    pub(super) fn editor_kept(&mut self, kept: KeptEditor, cx: &mut Context<Self>) {
        let menu = &mut self.dock_state.worktree_menu;
        let asked = menu
            .editor_moves
            .iter()
            .position(|asked| asked.request == kept.request);
        let Some(asked) = asked else {
            return;
        };
        let EditorMove { window, .. } = menu.editor_moves.remove(asked);
        cx.spawn(async move |view, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| match &kept.error {
                    None => view.ask_move_unsaved_editor(kept.request, window, cx),
                    Some(error) => {
                        let title = "Could not switch the worktree";
                        drop(window.prompt(PromptLevel::Warning, title, Some(error), &["OK"], cx));
                    }
                });
            });
        })
        .detach();
    }
}
