//! The worktree switch on a terminal, Review or Files tab, ported from the legacy
//! `WorktreeTabSwitch`: with two or more ready checkouts, the tab shows a fork glyph and its checkout's name in that checkout's color. A
//! click opens the checkouts, the current one checked and not pickable;
//! picking another moves the same panel there (`SetPanelWorktree`; the
//! primary checkout binds no worktree). The runtime moves a Files panel, which
//! shows the same file of the other checkout or a draft with its text.

use super::{
    WorkspaceCanvas, detached::update_in_window, terminal_close::close_asks,
    worktree_lens::LensSource, worktree_menu::menu_rows, worktree_tint::worktree_choices,
};
use crate::native_ui::{
    design::{ActiveCateTheme, Glyph, ui_px},
    worker::Request,
    worktree_lifecycle::{KeptEditor, WorktreeIntent},
};
use cate_model::{Document, Operation, PanelId, PanelKind, WorktreeId, WorktreeStatus};
use cate_protocol::repository_rpc::MoveEditorRequest;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, ClickEvent, Context, Hsla, MouseButton, Pixels, Point,
    PromptLevel, Role, Window, anchored,
    component::{Icon, Sizable},
    deferred, div,
    prelude::*,
    px,
};

#[cfg(test)]
mod tests;

/// The open checkout list of one tab's switch.
pub(super) struct TabSwitchMenu {
    panel: PanelId,
    at: Point<Pixels>,
    /// The checkout the pointer is on, whose color the tab previews.
    preview: Option<Option<WorktreeId>>,
}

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
    ) || worktree_choices(document, root).is_empty()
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

/// Legacy asks with the session's `dirty` refusal and "Switch the
/// worktree anyway?".
pub(super) fn switch_question(program: Option<&str>) -> String {
    match program {
        Some(name) => {
            format!("\u{201c}{name}\u{201d} is still running. Switch the worktree anyway?")
        }
        None => "This terminal is still running. Switch the worktree anyway?".to_owned(),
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

impl WorkspaceCanvas {
    /// The tab's Worktree switch and its open list, when it shows one.
    pub(super) fn worktree_tab_switch(
        &self,
        panel: &PanelId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let current = current_checkout(&self.document, self.workspace_root(), panel)?;
        let rows = menu_rows(&self.document, self.workspace_root());
        let row = rows.iter().find(|row| row.key == current)?;
        let theme = &cx.cate().app;
        let (muted, hover) = (theme.text_muted, theme.hover);
        let color = cx.cate().worktree_color(&row.color).unwrap_or(muted);
        let open = self
            .dock_state
            .worktree_menu
            .tab_switch
            .as_ref()
            .filter(|menu| &menu.panel == panel);
        let target = panel.clone();
        let (source, key) = (LensSource::Tab(panel.clone()), current.clone());
        let button = div()
            .id(format!("dock-tab-worktree-{}", panel.as_str()))
            .role(Role::Button)
            .aria_label("Worktree")
            .tooltip({
                let tip = format!("Worktree: {}", row.label);
                move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                }
            })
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
            .when(open.is_some(), move |button| button.bg(hover))
            .child(
                Icon::default()
                    .path(Glyph::GitFork.path())
                    .xsmall()
                    .text_color(color),
            )
            .child(div().min_w_0().truncate().child(row.label.clone()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                view.hover_checkout(source.clone(), key.clone(), *hovered, cx);
            }))
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let menu = &mut view.dock_state.worktree_menu.tab_switch;
                *menu = match menu {
                    Some(open) if open.panel == target => None,
                    _ => Some(TabSwitchMenu {
                        panel: target.clone(),
                        at: event.position(),
                        preview: None,
                    }),
                };
                cx.notify();
            }));
        let list = open.map(|menu| self.worktree_tab_switch_list(panel, &current, menu.at, cx));
        Some(
            div()
                .flex()
                .min_w_0()
                .child(button)
                .children(list)
                .into_any_element(),
        )
    }

    fn worktree_tab_switch_list(
        &self,
        panel: &PanelId,
        current: &Option<WorktreeId>,
        at: Point<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let (text, muted, hover) = (theme.text_primary, theme.text_muted, theme.hover);
        let (border, surface) = (theme.border_subtle, theme.surface[1]);
        let rows = menu_rows(&self.document, self.workspace_root());
        let focused = self.focused_checkout().as_ref() == Some(current);
        let focus = rows.iter().find(|row| &row.key == current).map(|row| {
            let label = focus_label(&row.label, focused);
            let next = (!focused).then(|| current.clone());
            div()
                .id("dock-tab-worktree-focus")
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .h(ui_px(24.0))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .text_color(text)
                .cursor_pointer()
                .hover(move |item| item.bg(hover))
                .child(label)
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.dock_state.worktree_menu.tab_switch = None;
                    view.focus_checkout(next.clone());
                    cx.notify();
                }))
        });
        let offered = rows.into_iter().filter(|row| !row.removing);
        let items = offered.enumerate().map(|(index, row)| {
            let checked = &row.key == current;
            let target = row.key.clone();
            let preview = row.key.clone();
            let panel = panel.clone();
            div()
                .id(format!("dock-tab-worktree-choice-{index}"))
                .role(Role::MenuItem)
                .aria_label(row.name.clone())
                .aria_selected(checked)
                .h(ui_px(24.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .text_xs()
                .text_color(if checked { muted } else { text })
                .child(
                    div()
                        .flex_none()
                        .w(ui_px(12.0))
                        .when(checked, |mark| mark.child("✓")),
                )
                .child(div().flex_1().truncate().child(row.name))
                .when(!checked, |item| {
                    item.cursor_pointer()
                        .hover(move |item| item.bg(hover))
                        .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                            view.preview_tab_switch(preview.clone(), *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.dock_state.worktree_menu.tab_switch = None;
                            view.ask_switch_panel_worktree(&panel, target.clone(), window, cx);
                            cx.notify();
                        }))
                })
        });
        let list = div()
            .id(format!("dock-tab-worktree-menu-{}", panel.as_str()))
            .role(Role::Menu)
            .aria_label("Worktree")
            .min_w(px(180.0))
            .occlude()
            .flex()
            .flex_col()
            .p_1()
            .rounded(px(8.0))
            .border_1()
            .border_color(border)
            .bg(surface)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.dock_state.worktree_menu.tab_switch = None;
                cx.notify();
            }))
            .children(focus)
            .child(div().my_1().h(ui_px(1.0)).bg(border))
            .children(items);
        deferred(
            anchored()
                .position(at)
                .snap_to_window_with_margin(px(8.0))
                .child(list),
        )
        .with_priority(1)
        .into_any_element()
    }

    fn preview_tab_switch(&mut self, checkout: Option<WorktreeId>, hovered: bool) {
        if let Some(menu) = &mut self.dock_state.worktree_menu.tab_switch {
            if hovered {
                menu.preview = Some(checkout);
            } else if menu.preview.as_ref() == Some(&checkout) {
                menu.preview = None;
            }
        }
    }

    /// The color of the checkout `panel`'s open switch points at.
    pub(super) fn previewed_tint(&self, panel: &PanelId, cx: &App) -> Option<Hsla> {
        let menu = self.dock_state.worktree_menu.tab_switch.as_ref()?;
        let checkout = menu.preview.as_ref().filter(|_| &menu.panel == panel)?;
        self.checkout_color(checkout, cx)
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
        let Some(program) = close_asks(self.terminals.get(panel)) else {
            self.switch_panel_worktree(panel, target);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &switch_question(program.name.as_deref()),
            Some("The process running in this terminal will be terminated."),
            &["Switch", "Cancel"],
            cx,
        );
        let panel = panel.clone();
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    view.switch_panel_worktree(&panel, target);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn move_editor(&mut self, request: MoveEditorRequest, window: &Window) {
        self.dock_state.worktree_menu.editor_move = Some(EditorMove {
            request: request.clone(),
            window: window.window_handle(),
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
        let asked = menu.editor_move.as_ref();
        if asked.is_none_or(|asked| asked.request != kept.request) {
            return;
        }
        let Some(EditorMove { window, .. }) = menu.editor_move.take() else {
            return;
        };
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

    fn switch_panel_worktree(&mut self, panel: &PanelId, target: Option<WorktreeId>) {
        let (Some(operation), Some(epoch)) = (
            switch_operation(&self.document, panel, target),
            self.editable_epoch().cloned(),
        ) else {
            return;
        };
        self.layout_send_failed = self
            .requests
            .try_send(Request::DockLayout {
                folder: self.folder.clone(),
                epoch,
                operation: Box::new(operation),
            })
            .is_err();
    }
}
