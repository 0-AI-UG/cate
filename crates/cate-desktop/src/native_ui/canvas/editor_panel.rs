use super::WorkspaceCanvas;
use crate::native_ui::{
    design::{Glyph, icon_button},
    editor::EditorPane,
    files::{FilesPane, FilesView, copy_path_text},
    repository::file_path_label,
    worker::{FilesIntent, Request},
};
use cate_desktop::DesktopWorkspace;
use cate_model::{NodeId, PanelClaim, PanelId};
use gpui_kit::{
    AnyElement, AnyView, App, ClickEvent, Context, Entity, IntoElement, MouseButton,
    MouseDownEvent, Role, ScrollEvent, Window,
    base::{Disableable, Selectable},
    component::ActiveTheme,
    div,
    prelude::*,
};
use std::collections::BTreeMap;

impl WorkspaceCanvas {
    /// Called as the canvas draws: opens the file Repository or a workspace
    /// handoff asked for, once the canvas can place its panel.
    pub(super) fn apply_file_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((panel, path)) = self.runtime_editor_reveal_pending.take()
            && self
                .document
                .panels
                .get(&panel)
                .and_then(|record| record.editor_file_path())
                .as_ref()
                == Some(&path)
        {
            self.show_panel(&panel, window, cx);
        }
        let Some(open) = self.file_open.take() else {
            return;
        };
        if !self.open_file_panel(open.path.clone(), open.worktree.clone(), None, window, cx) {
            self.file_open = Some(open);
        }
    }

    /// What each Files panel with a session shows, and whether it shows
    /// its tree.
    pub(in crate::native_ui) fn show_files_views(
        &mut self,
        views: BTreeMap<PanelId, (AnyView, bool)>,
        cx: &mut Context<Self>,
    ) {
        let reveal = views
            .iter()
            .filter_map(|(panel, (body, browsing))| {
                if *browsing {
                    return None;
                }
                let editor = body.clone().downcast::<EditorPane>().ok()?;
                let (epoch, seq, path) = editor.read(cx).runtime_reveal()?;
                Some((panel.clone(), path.clone(), epoch.clone(), seq))
            })
            .max_by_key(|(_, _, _, seq)| *seq);
        if let Some((panel, path, epoch, seq)) = reveal
            && self
                .runtime_editor_reveal_seen
                .as_ref()
                .is_none_or(|(seen_epoch, seen)| seen_epoch != &epoch || *seen < seq)
        {
            self.runtime_editor_reveal_seen = Some((epoch, seq));
            self.runtime_editor_reveal_pending = Some((panel, path));
            cx.notify();
        }
        if self.files_views == views {
            return;
        }
        self.files_views = views;
        // Find in Files waits for the tree that takes the file's place.
        if let Some(pane) = self
            .files_search_pending
            .as_ref()
            .and_then(|panel| self.files_pane(panel))
        {
            self.files_search_pending = None;
            pane.update(cx, |pane, cx| pane.focus_search(cx));
        }
        cx.notify();
    }

    fn files_pane(&self, panel: &PanelId) -> Option<Entity<FilesPane>> {
        self.files_views
            .get(panel)
            .filter(|(_, browsing)| *browsing)
            .and_then(|(body, _)| body.clone().downcast::<FilesPane>().ok())
    }

    pub(in crate::native_ui) fn editor_clipboard_path(
        &self,
        panel: &PanelId,
        relative: bool,
        cx: &App,
    ) -> Option<String> {
        let record = self.document.panels.get(panel)?;
        let path = record.editor_file_path()?;
        if relative {
            return copy_path_text(&path, None, true);
        }
        let root = if let Some(worktree) = &record.worktree {
            Some(self.document.worktrees.get(worktree)?.path.as_str())
        } else {
            match &self.folder {
                DesktopWorkspace::Local(path) => path.to_str(),
                DesktopWorkspace::Remote { folder, .. } => Some(folder.as_str()),
                DesktopWorkspace::Direct { .. } => {
                    let (body, browsing) = self.files_views.get(panel)?;
                    if *browsing {
                        body.clone()
                            .downcast::<FilesPane>()
                            .ok()?
                            .read(cx)
                            .clipboard_root()
                    } else {
                        body.clone()
                            .downcast::<EditorPane>()
                            .ok()?
                            .read(cx)
                            .clipboard_root()
                    }
                }
            }
        };
        copy_path_text(&path, root, false)
    }

    /// Runs an action a Files panel claims.
    pub(super) fn run_editor_claim(
        &mut self,
        panel: &PanelId,
        claim: PanelClaim,
        cx: &mut Context<Self>,
    ) {
        match claim {
            PanelClaim::SaveFile => {
                if let Some((body, false)) = self.files_views.get(panel)
                    && let Ok(editor) = body.clone().downcast::<EditorPane>()
                {
                    editor.read(cx).save();
                }
            }
            PanelClaim::ToggleFileExplorer => {
                self.toggle_files_view(panel, FilesView::Explorer, cx)
            }
            PanelClaim::ToggleSearch => self.toggle_files_view(panel, FilesView::Search, cx),
            PanelClaim::ZoomIn | PanelClaim::ZoomOut | PanelClaim::ZoomReset => {}
        }
    }

    /// Shows `view`, or the panel's file again when it is already shown.
    fn toggle_files_view(&mut self, panel: &PanelId, view: FilesView, cx: &mut Context<Self>) {
        let shown = self
            .files_pane(panel)
            .is_some_and(|pane| pane.read(cx).view() == view);
        let has_file = self
            .document
            .panels
            .get(panel)
            .is_some_and(|record| record.editor_file_path().is_some());
        if shown && has_file {
            self.hide_files_view(panel.clone());
        } else if self.files_views.contains_key(panel) {
            self.show_files_view(panel.clone(), view, cx);
        }
    }

    /// The panel's Files and Search sidebar toggles: the tree replaces the
    /// shown file in the panel until the toggle closes it again.
    fn show_files_view(&mut self, panel: PanelId, view: FilesView, cx: &mut Context<Self>) {
        if let Some(pane) = self.files_pane(&panel) {
            pane.update(cx, |pane, cx| match view {
                FilesView::Search => pane.focus_search(cx),
                FilesView::Explorer => pane.set_view(view, cx),
            });
            return;
        }
        if view == FilesView::Search {
            self.files_search_pending = Some(panel.clone());
        }
        let _ = self.requests.try_send(Request::CanvasFiles {
            folder: self.folder.clone(),
            panel,
            intent: FilesIntent::Browse,
        });
    }

    /// Closing the toggle shows the panel's own file again.
    fn hide_files_view(&mut self, panel: PanelId) {
        let _ = self.requests.try_send(Request::CanvasFiles {
            folder: self.folder.clone(),
            panel,
            intent: FilesIntent::Close,
        });
    }

    fn files_header(&self, panel: &PanelId, cx: &Context<Self>) -> impl IntoElement {
        let path = self
            .document
            .panels
            .get(panel)
            .and_then(cate_model::Panel::editor_file_path);
        let live = self.files_views.contains_key(panel);
        let view = self.files_pane(panel).map(|pane| pane.read(cx).view());
        let toggle = |id: &'static str, glyph, label: &'static str, target: FilesView| {
            let selected = view == Some(target);
            let panel = panel.clone();
            icon_button(format!("{id}-{}", panel.as_str()), glyph, label)
                .selected(selected)
                .disabled(!live)
                .on_click(cx.listener(move |canvas, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    canvas.toggle_files_view(&panel, target, cx);
                }))
        };
        div()
            .id(format!("canvas-files-header-{}", panel.as_str()))
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .children(path.as_ref().map(file_path_label)),
            )
            .child(toggle(
                "canvas-files-sidebar",
                Glyph::Files,
                "Files sidebar",
                FilesView::Explorer,
            ))
            .child(toggle(
                "canvas-files-search",
                Glyph::Search,
                "Search sidebar",
                FilesView::Search,
            ))
    }

    pub(super) fn render_editor_panel(
        &self,
        panel: &PanelId,
        node: Option<NodeId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let body = self.files_views.get(panel).map(|(body, _)| body.clone());
        let wheel_node = node.clone();
        div()
            .id(format!("canvas-files-{}", panel.as_str()))
            .role(Role::Group)
            .aria_label("Canvas Files")
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                    // Child input handles the event first. Clear stale Browser
                    // focus when the click lands outside a focusable control.
                    if view.browser_surface.is_focused(window) {
                        view.focus.focus(window, cx);
                    }
                    view.select_node(node.clone());
                    view.terminal_focus = None;
                    view.terminal_keys.observe(None);
                    view.terminal_ime.observe(None);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.stop_propagation()))
            .on_scroll(cx.listener(move |view, _: &ScrollEvent, _, cx| {
                // Like legacy Cate, a wheel over the focused panel scrolls
                // its content; elsewhere it pans the Canvas.
                if wheel_node
                    .as_ref()
                    .is_none_or(|node| view.selection.contains(node))
                {
                    cx.stop_propagation();
                }
            }))
            .child(self.files_header(panel, cx))
            .children(body)
            .into_any_element()
    }
}
