use super::WorkspaceCanvas;
use crate::native_ui::{
    design::{Glyph, icon_button},
    editor::EditorPane,
    files::{FilesPane, FilesView, copy_path_text},
    repository::file_path_label,
};
use cate_desktop::DesktopWorkspace;
use cate_model::{NodeId, PanelClaim, PanelId};
use gpui_kit::{
    AnyElement, AnyView, App, ClickEvent, Context, Entity, IntoElement, MouseButton,
    MouseDownEvent, Role, ScrollEvent, Window,
    base::Selectable,
    component::{ActiveTheme, Sizable as _, spinner::Spinner},
    div,
    prelude::*,
    px,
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
        sidebars: BTreeMap<PanelId, Entity<FilesPane>>,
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
        self.files_sidebar_choices
            .retain(|panel, _| self.document.panels.contains_key(panel));
        if self.files_views == views && self.files_sidebars == sidebars {
            return;
        }
        self.files_views = views;
        for (panel, pane) in &sidebars {
            if self.files_sidebars.get(panel) != Some(pane)
                && let Some(view) = self.visible_sidebar(panel)
            {
                pane.update(cx, |pane, cx| pane.show_sidebar(view, cx));
            }
        }
        self.files_sidebars = sidebars;
        cx.notify();
    }

    fn visible_sidebar(&self, panel: &PanelId) -> Option<FilesView> {
        let chosen = self.files_sidebar_choices.get(panel).copied();
        chosen.unwrap_or_else(|| {
            let record = self.document.panels.get(panel);
            let hidden = record.is_some_and(|panel| panel.fields.contains_key("hideTree"));
            (!hidden).then_some(FilesView::Explorer)
        })
    }

    pub(super) fn keyboard_files_sidebar(&self, window: &Window, cx: &App) -> Option<PanelId> {
        self.files_sidebars.iter().find_map(|(panel, sidebar)| {
            (self.visible_sidebar(panel).is_some()
                && sidebar.read(cx).contains_keyboard_focus(window, cx))
            .then(|| panel.clone())
        })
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
                    editor.update(cx, |editor, cx| {
                        editor.save();
                        cx.notify();
                    });
                }
            }
            PanelClaim::ToggleFileExplorer => {
                self.toggle_files_view(panel, FilesView::Explorer, cx)
            }
            PanelClaim::ToggleSearch => self.toggle_files_view(panel, FilesView::Search, cx),
            PanelClaim::RenamePanel
            | PanelClaim::ZoomIn
            | PanelClaim::ZoomOut
            | PanelClaim::ZoomReset => {}
        }
    }

    /// Changes only the sidebar; the open editor and its session stay mounted.
    fn toggle_files_view(&mut self, panel: &PanelId, view: FilesView, cx: &mut Context<Self>) {
        if !self
            .document
            .panels
            .get(panel)
            .is_some_and(|record| record.kind == cate_model::PanelKind::Editor)
        {
            return;
        }
        let next = (self.shown_sidebar(panel, cx) != Some(view)).then_some(view);
        self.files_sidebar_choices.insert(panel.clone(), next);
        if let Some(pane) = self.files_sidebars.get(panel) {
            pane.update(cx, |pane, cx| match next {
                Some(next) => pane.show_sidebar(next, cx),
                None => pane.hide_sidebar(),
            });
        }
        if next.is_none()
            && let Some((body, false)) = self.files_views.get(panel)
            && let Ok(editor) = body.clone().downcast::<EditorPane>()
        {
            editor.update(cx, |editor, cx| editor.focus_after_sidebar(cx));
        }
        cx.notify();
    }

    fn files_header(&self, panel: &PanelId, cx: &Context<Self>) -> impl IntoElement {
        let path = self
            .document
            .panels
            .get(panel)
            .and_then(cate_model::Panel::editor_file_path);
        let view = self.shown_sidebar(panel, cx);
        let toggle = |id: &'static str, glyph, label: &'static str, target: FilesView| {
            let selected = view == Some(target);
            let panel = panel.clone();
            icon_button(format!("{id}-{}", panel.as_str()), glyph, label)
                .selected(selected)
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
                    .children(path.as_ref().map(|path| {
                        // A draft's path is Cate's own temporary file.
                        let record = self.document.panels.get(panel);
                        record
                            .filter(|_| cate_model::is_editor_draft(path))
                            .map_or_else(|| file_path_label(path), |record| record.title.clone())
                    })),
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

    fn shown_sidebar(&self, panel: &PanelId, cx: &App) -> Option<FilesView> {
        self.visible_sidebar(panel).map(|view| {
            self.files_sidebars
                .get(panel)
                .map_or(view, |pane| pane.read(cx).view())
        })
    }

    pub(super) fn render_editor_panel(
        &self,
        panel: &PanelId,
        node: Option<NodeId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let body = self
            .files_views
            .get(panel)
            .and_then(|(body, browsing)| (!browsing).then(|| body.clone()));
        let sidebar = self
            .visible_sidebar(panel)
            .and_then(|_| self.files_sidebars.get(panel))
            .cloned();
        let beside_file = body.is_some();
        // Its file is on the way and nothing of it is here yet.
        let waiting = !self.files_views.contains_key(panel)
            && self
                .document
                .panels
                .get(panel)
                .is_some_and(|record| record.editor_file_path().is_some());
        let wheel_node = node.clone();
        let pressed = panel.clone();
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
                    view.select_pane(node.clone(), &pressed);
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
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h_0()
                    .overflow_hidden()
                    .when(waiting, |row| {
                        row.child(
                            div()
                                .id(format!("editor-waiting-{}", panel.as_str()))
                                .role(Role::Status)
                                .aria_label("Loading file")
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Spinner::new()
                                        .with_size(px(18.0))
                                        .color(cx.theme().muted_foreground),
                                ),
                        )
                    })
                    .when_some(body, |row, body| {
                        // The text, a preview or a picture fills the pane.
                        row.child(div().flex_1().flex().flex_col().min_w_0().child(body))
                    })
                    .when_some(sidebar, |row, sidebar| {
                        row.child(
                            div()
                                .h_full()
                                .min_w_0()
                                .overflow_hidden()
                                .when(beside_file, |sidebar| {
                                    sidebar
                                        .flex_none()
                                        .w(px(260.))
                                        .max_w(gpui_kit::relative(0.7))
                                        .border_l_1()
                                        .border_color(cx.theme().border)
                                })
                                .when(!beside_file, |sidebar| sidebar.flex_1())
                                .child(sidebar),
                        )
                    }),
            )
            .into_any_element()
    }
}
