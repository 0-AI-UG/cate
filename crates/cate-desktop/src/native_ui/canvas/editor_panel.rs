use super::{WorkspaceCanvas, tools::SpawnKind};
use crate::native_ui::{
    design::{Glyph, icon_button},
    files::{FilesPane, FilesView},
    repository::file_path_label,
    worker::{CanvasFilesMount, FilesIntent, Request},
};
use cate_model::{NodeId, PanelId, PanelKind};
use gpui_kit::{
    AnyElement, AnyView, ClickEvent, Context, Entity, IntoElement, MouseButton, MouseDownEvent,
    Role, ScrollEvent, Window, base::Selectable, component::ActiveTheme, div, prelude::*,
};

impl WorkspaceCanvas {
    /// Like legacy, a Files panel the user just created shows the file tree:
    /// once its edit lands, the Files view mounts there.
    pub(super) fn browse_files_when_opened(&mut self, panel: PanelId) {
        self.files_open_browse = Some(panel);
    }

    /// Called as the canvas draws: mounts Files in the just-created panel.
    pub(super) fn apply_files_open_browse(&mut self) {
        let Some(panel) = self.files_open_browse.clone() else {
            return;
        };
        let record = self.document.panels.get(&panel);
        match record.map(|record| record.kind) {
            // Not landed yet, or a picked surface still being replaced.
            None | Some(PanelKind::Surface) => return,
            Some(PanelKind::Editor) => {}
            Some(_) => {
                self.files_open_browse = None;
                return;
            }
        }
        self.files_open_browse = None;
        if record
            .and_then(cate_model::Panel::editor_file_path)
            .is_some()
        {
            return;
        }
        self.mount_files(panel);
    }

    /// Called as the canvas draws: opens the file Repository or a workspace
    /// handoff asked for, once the canvas can place its panel.
    pub(super) fn apply_file_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.file_open.take() else {
            return;
        };
        if !self.open_file_panel(open.path.clone(), open.worktree.clone(), None, window, cx) {
            self.file_open = Some(open);
        }
    }

    /// Shows the panel's file (or its tree when it has none) in the panel.
    fn mount_files(&self, panel: PanelId) -> bool {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return false;
        };
        let path = self
            .document
            .panels
            .get(&panel)
            .and_then(cate_model::Panel::editor_file_path);
        self.requests
            .try_send(Request::MountCanvasFiles {
                folder: self.folder.clone(),
                epoch,
                panel,
                path,
            })
            .is_ok()
    }

    pub(in crate::native_ui) fn mount_files_view(
        &mut self,
        mounted: Option<(CanvasFilesMount, AnyView, bool)>,
        cx: &mut Context<Self>,
    ) {
        if self.mounted_files != mounted {
            self.mounted_files = mounted;
            if self.files_search_pending
                && let Some(pane) = self.mounted_files_pane()
            {
                self.files_search_pending = false;
                pane.update(cx, |pane, cx| pane.focus_search(cx));
            }
            cx.notify();
        }
    }

    fn mounted_files_pane(&self) -> Option<Entity<FilesPane>> {
        self.mounted_files
            .as_ref()
            .filter(|(_, _, browsing)| *browsing)
            .and_then(|(_, body, _)| body.clone().downcast::<FilesPane>().ok())
    }

    /// Like legacy toggleSearch (Shift-Command-F): the mounted Files panel
    /// shows its search, else a new Files panel opens with it.
    pub(in crate::native_ui) fn find_in_files(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((mount, _, _)) = &self.mounted_files {
            let mount = mount.clone();
            self.show_files_view(mount, FilesView::Search, cx);
        } else {
            self.files_search_pending = true;
            self.spawn(SpawnKind::Files, window, cx);
        }
    }

    /// The panel's Files and Search sidebar toggles: the tree replaces the
    /// shown file in the panel until the toggle closes it again.
    fn show_files_view(
        &mut self,
        mount: CanvasFilesMount,
        view: FilesView,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane) = self.mounted_files_pane() {
            pane.update(cx, |pane, cx| match view {
                FilesView::Search => pane.focus_search(cx),
                FilesView::Explorer => pane.set_view(view, cx),
            });
            return;
        }
        self.files_search_pending = view == FilesView::Search;
        let _ = self.requests.try_send(Request::CanvasFiles {
            folder: self.folder.clone(),
            mount,
            intent: FilesIntent::Browse,
        });
    }

    fn hide_files_view(&mut self, mount: CanvasFilesMount) {
        let panel = mount.panel.clone();
        let _ = self.requests.try_send(Request::CanvasFiles {
            folder: self.folder.clone(),
            mount,
            intent: FilesIntent::Close,
        });
        self.mount_files(panel);
    }

    fn files_header(&self, panel: &PanelId, cx: &Context<Self>) -> impl IntoElement {
        let path = self
            .document
            .panels
            .get(panel)
            .and_then(cate_model::Panel::editor_file_path);
        let mounted = self
            .mounted_files
            .as_ref()
            .filter(|(mount, _, _)| &mount.panel == panel)
            .map(|(mount, _, browsing)| (mount.clone(), *browsing));
        let view = self
            .mounted_files_pane()
            .filter(|_| mounted.is_some())
            .map(|pane| pane.read(cx).view());
        let toggle = |id: &'static str, glyph, label: &'static str, target: FilesView| {
            let selected = view == Some(target);
            let mounted = mounted.clone();
            let has_file = path.is_some();
            let panel = panel.clone();
            icon_button(format!("{id}-{}", panel.as_str()), glyph, label)
                .selected(selected)
                .on_click(cx.listener(move |canvas, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    // A panel that does not hold the workspace's Files
                    // session takes it first, like a click in the panel.
                    let Some((mount, _)) = mounted.clone() else {
                        canvas.mount_files(panel.clone());
                        return;
                    };
                    if selected && has_file {
                        canvas.hide_files_view(mount);
                    } else {
                        canvas.show_files_view(mount, target, cx);
                    }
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
        let body = self
            .mounted_files
            .as_ref()
            .filter(|(mount, _, _)| &mount.panel == panel)
            .map(|(_, body, _)| body.clone());
        let mounted = body.is_some();
        let wheel_node = node.clone();
        let target = panel.clone();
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
                    // Like legacy, every Files panel shows its own file: the
                    // one the person reaches for takes the workspace's view.
                    if !mounted {
                        view.mount_files(target.clone());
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
