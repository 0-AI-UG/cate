use super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action,
    worker::{CanvasFilesMount, FilesIntent, Request},
};
use cate_model::{NodeId, PanelId, PanelKind};
use gpui_kit::{
    AnyElement, AnyView, ClickEvent, Context, IntoElement, MouseButton, MouseDownEvent, Role,
    ScrollEvent, base::Disableable, component::button::Button, div, prelude::*,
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
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let _ = self.requests.try_send(Request::MountCanvasFiles {
            folder: self.folder.clone(),
            epoch,
            panel,
            path: None,
        });
    }

    pub(in crate::native_ui) fn mount_files_view(
        &mut self,
        mounted: Option<(CanvasFilesMount, AnyView, bool)>,
        cx: &mut Context<Self>,
    ) {
        if self.mounted_files != mounted {
            self.mounted_files = mounted;
            cx.notify();
        }
    }

    pub(super) fn render_editor_panel(
        &self,
        panel: &PanelId,
        node: Option<NodeId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some((mount, body, browsing)) = self
            .mounted_files
            .as_ref()
            .filter(|(mount, _, _)| &mount.panel == panel)
        {
            let action = if *browsing {
                FilesIntent::Close
            } else {
                FilesIntent::Browse
            };
            let title = if *browsing {
                "Close Files"
            } else {
                "Browse Files"
            };
            let mount = mount.clone();
            let wheel_node = node.clone();
            return div()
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
                .child(div().flex().flex_none().p_1().child(bind_button_action(
                    Button::new("canvas-files-navigate").label(title),
                    cx,
                    move |view, _, cx| {
                        let intent = if matches!(action, FilesIntent::Close) {
                            FilesIntent::Close
                        } else {
                            FilesIntent::Browse
                        };
                        let _ = view.requests.try_send(Request::CanvasFiles {
                            folder: view.folder.clone(),
                            mount: mount.clone(),
                            intent,
                        });
                        cx.stop_propagation();
                    },
                )))
                .child(body.clone())
                .into_any_element();
        }
        let path = self
            .document
            .panels
            .get(panel)
            .and_then(cate_model::Panel::editor_file_path);
        let label = path
            .as_ref()
            .map(super::super::repository::file_path_label)
            .unwrap_or_else(|| "No file open".into());
        let action = if path
            .as_ref()
            .is_some_and(|path| super::super::file_export::extension(path).is_none())
        {
            "Open File"
        } else {
            "Browse Files"
        };
        let panel = panel.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .items_start()
            .gap_2()
            .p_3()
            .child(label)
            .child(bind_button_action(
                Button::new("canvas-files-open")
                    .label(action)
                    .disabled(self.editable_epoch().is_none()),
                cx,
                move |view, window, cx| {
                    let Some(epoch) = view.editable_epoch().cloned() else {
                        return;
                    };
                    if view
                        .requests
                        .try_send(Request::MountCanvasFiles {
                            folder: view.folder.clone(),
                            epoch,
                            panel: panel.clone(),
                            path: path.clone(),
                        })
                        .is_ok()
                    {
                        view.select_node(node.clone());
                        view.focus.focus(window, cx);
                        cx.notify();
                    }
                    cx.stop_propagation();
                },
            ))
            .into_any_element()
    }
}
