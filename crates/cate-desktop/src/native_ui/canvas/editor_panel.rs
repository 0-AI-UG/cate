use super::WorkspaceCanvas;
use crate::native_ui::{
    design::{self, ActiveCateTheme, Glyph, icon_button, metrics::TEXT_XS, ui_px},
    editor::EditorPane,
    files::{FilesPane, FilesView, copy_path_text},
    repository::file_path_label,
};
use cate_desktop::DesktopWorkspace;
use cate_model::{NodeId, PanelClaim, PanelId};
use cate_protocol::file_rpc::MAX_FILE_VIEWS;
use gpui_kit::{
    AnyElement, AnyView, App, ClickEvent, ClipboardItem, Context, DragMoveEvent, Entity,
    IntoElement, MouseButton, MouseDownEvent, Render, Role, ScrollEvent, Window,
    base::Selectable,
    component::{ActiveTheme, Sizable, Size, spinner::Spinner},
    div,
    prelude::*,
    px,
};
use std::collections::BTreeMap;

/// Legacy `SidebarFrame`: the widths a dragged sidebar stops at, and how far
/// past the narrowest it goes before it closes.
const SIDEBAR_WIDTH: f32 = 260.0;
const SIDEBAR_MIN: f32 = 180.0;
const SIDEBAR_MAX: f32 = 480.0;
const SIDEBAR_COLLAPSE: f32 = 64.0;

/// The left edge of an editor's sidebar under the pointer.
struct SidebarEdge(PanelId);

/// Nothing is drawn under the pointer while the edge is dragged.
struct SidebarGhost;

impl Render for SidebarGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// What a sidebar dragged to `wanted` points in a pane of `pane` becomes;
/// none where it was dragged shut.
fn dragged_width(wanted: f32, pane: f32) -> Option<f32> {
    let max = SIDEBAR_MAX.min(pane * 0.7).max(SIDEBAR_MIN);
    (wanted >= SIDEBAR_MIN - SIDEBAR_COLLAPSE).then(|| wanted.clamp(SIDEBAR_MIN, max))
}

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
        for (body, _) in views.values() {
            if let Ok(editor) = body.clone().downcast::<EditorPane>() {
                editor.update(cx, |editor, cx| editor.set_hosted(cx));
            }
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

    /// The checkout this panel's paths are shown from, where it is known.
    fn editor_root(&self, panel: &PanelId) -> Option<String> {
        let record = self.document.panels.get(panel)?;
        match &record.worktree {
            Some(worktree) => Some(self.document.worktrees.get(worktree)?.path.clone()),
            None => match &self.folder {
                DesktopWorkspace::Local(path) => path.to_str().map(str::to_owned),
                DesktopWorkspace::Remote { folder, .. } => Some(folder.clone()),
                DesktopWorkspace::Direct { .. } => None,
            },
        }
    }

    /// Legacy `EditorView`'s one bar: the path, which a press copies, then the
    /// file's actions and the sidebar toggles.
    fn files_header(&self, panel: &PanelId, compact: bool, cx: &Context<Self>) -> impl IntoElement {
        // Legacy `--bar-h`, `--bar-pad` and `--ctl-h`.
        let (bar, pad, control) = if compact {
            (26.0, 2.0, 22.0)
        } else {
            (36.0, 6.0, 24.0)
        };
        let theme = &cx.cate().app;
        let (muted, primary, secondary, hover) = (
            theme.text_muted,
            theme.text_primary,
            theme.text_secondary,
            theme.hover,
        );
        let record = self.document.panels.get(panel);
        let path = record.and_then(cate_model::Panel::editor_file_path);
        let root = self.editor_root(panel);
        let root_name = root
            .as_deref()
            .and_then(|root| root.trim_end_matches('/').rsplit('/').next())
            .filter(|name| !name.is_empty())
            .unwrap_or("Files")
            .to_owned();
        let shown = path.as_ref().map(|path| {
            // A draft's path is Cate's own temporary file.
            record
                .filter(|_| cate_model::is_editor_draft(path))
                .map_or_else(
                    || copy_path_text(path, None, true).unwrap_or_else(|| file_path_label(path)),
                    |record| record.title.clone(),
                )
        });
        let tree_only = self.tree_only(panel);
        // Sidebar only: the file's own path and actions are hidden.
        let shown = shown.filter(|_| !tree_only);
        let controls = self.files_views.get(panel).and_then(|(body, browsing)| {
            let editor = body.clone().downcast::<EditorPane>().ok()?;
            (!browsing && !tree_only).then(|| EditorPane::hosted_header(&editor, cx))
        });
        let (dot, actions) =
            controls.map_or((None, Vec::new()), |(dot, actions)| (Some(dot), actions));
        let copied = panel.clone();
        let breadcrumb = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id(format!("canvas-files-path-{}", panel.as_str()))
                    .role(Role::Button)
                    .aria_label("Copy path")
                    .flex_1()
                    .min_w_0()
                    .h(ui_px(control))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(ui_px(6.5))
                    .cursor_pointer()
                    .text_color(secondary)
                    .hover(move |path| path.bg(hover).text_color(primary))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(path) = view.editor_clipboard_path(&copied, false, cx) {
                            cx.write_to_clipboard(ClipboardItem::new_string(path));
                        }
                    }))
                    .child(
                        div()
                            .truncate()
                            .when(shown.is_some(), |root| root.max_w(gpui_kit::relative(0.4)))
                            .text_color(muted)
                            .child(root_name),
                    )
                    .when_some(shown, |row, shown| {
                        row.child(
                            design::icon(Glyph::ChevronRight)
                                .size(ui_px(12.0))
                                .flex_none()
                                .text_color(muted),
                        )
                        .child(div().truncate().text_color(primary).child(shown))
                    })
                    .child(design::icon(Glyph::Copy).size(ui_px(12.0)).flex_none()),
            )
            .children(dot);
        let view = self.shown_sidebar(panel, cx);
        let toggle = |id: &'static str, glyph, label: &'static str, target: FilesView| {
            let selected = view == Some(target);
            let panel = panel.clone();
            icon_button(format!("{id}-{}", panel.as_str()), glyph, label)
                .with_size(Size::Size(px(20.0 * design::ui_scale(cx))))
                .size(ui_px(22.0))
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
            .h(ui_px(bar))
            .px(ui_px(pad))
            .border_b(crate::native_ui::design::HAIRLINE)
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .text_size(ui_px(TEXT_XS))
            .child(breadcrumb)
            .children(actions)
            .child({
                let (glyph, label) = if tree_only {
                    (Glyph::PanelLeftOpen, "Show editor")
                } else {
                    (Glyph::PanelLeftClose, "Show sidebar only")
                };
                let panel = panel.clone();
                icon_button(
                    format!("canvas-files-only-{}", panel.as_str()),
                    glyph,
                    label,
                )
                .with_size(Size::Size(px(20.0 * design::ui_scale(cx))))
                .size(ui_px(22.0))
                .selected(tree_only)
                .on_click(cx.listener(move |canvas, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    canvas.toggle_tree_only(&panel, cx);
                }))
            })
            .child(toggle(
                "canvas-files-sidebar",
                Glyph::Folders,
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

    /// Whether the editor's text is out of the layout, its sidebar alone.
    fn tree_only(&self, panel: &PanelId) -> bool {
        self.visible_sidebar(panel).is_some()
            && self.files_tree_only.get(panel).is_some_and(|held| {
                let record = self.document.panels.get(panel);
                record.and_then(cate_model::Panel::editor_file_path) == *held
            })
    }

    fn toggle_tree_only(&mut self, panel: &PanelId, cx: &mut Context<Self>) {
        if self.tree_only(panel) {
            self.files_tree_only.remove(panel);
        } else {
            if self.shown_sidebar(panel, cx).is_none() {
                self.toggle_files_view(panel, FilesView::Explorer, cx);
            }
            let record = self.document.panels.get(panel);
            let held = record.and_then(cate_model::Panel::editor_file_path);
            self.files_tree_only.insert(panel.clone(), held);
        }
        cx.notify();
    }

    fn drag_sidebar_edge(
        &mut self,
        panel: &PanelId,
        event: &DragMoveEvent<SidebarEdge>,
        cx: &mut Context<Self>,
    ) {
        if event.drag(cx).0 != *panel {
            return;
        }
        let scale = design::ui_scale(cx);
        let wanted = (event.bounds.right() - event.event.position.x).as_f32() / scale;
        match dragged_width(wanted, event.bounds.size.width.as_f32() / scale) {
            Some(width) => {
                self.files_sidebar_widths.insert(panel.clone(), width);
            }
            None => {
                if let Some(view) = self.shown_sidebar(panel, cx) {
                    self.toggle_files_view(panel, view, cx);
                }
            }
        }
        cx.notify();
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
        let tree_only = self.tree_only(panel);
        let body = self
            .files_views
            .get(panel)
            .and_then(|(body, browsing)| (!browsing && !tree_only).then(|| body.clone()));
        let width = self
            .files_sidebar_widths
            .get(panel)
            .copied()
            .unwrap_or(SIDEBAR_WIDTH);
        let (dragged, edge) = (panel.clone(), panel.clone());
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
        // No more files open than one connection carries.
        let full = self.files_views.len() >= MAX_FILE_VIEWS;
        let accent = cx.cate().app.accent;
        let in_node = node.is_some();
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
            .child(self.files_header(panel, in_node, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h_0()
                    .overflow_hidden()
                    .on_drag_move(cx.listener(move |view, event, _, cx| {
                        view.drag_sidebar_edge(&dragged, event, cx);
                    }))
                    .when(waiting, |row| {
                        row.child(
                            div()
                                .id(format!("editor-waiting-{}", panel.as_str()))
                                .role(Role::Status)
                                .aria_label(if full {
                                    "Too many open files"
                                } else {
                                    "Loading file"
                                })
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(cx.theme().muted_foreground)
                                .child(if full {
                                    "Close another file to open this one".into_any_element()
                                } else {
                                    Spinner::new().with_size(px(18.0)).into_any_element()
                                }),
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
                                        .relative()
                                        .w(ui_px(width))
                                        .max_w(gpui_kit::relative(0.7))
                                        .border_l(crate::native_ui::design::HAIRLINE)
                                        .border_color(cx.theme().border)
                                })
                                .when(!beside_file, |sidebar| sidebar.flex_1())
                                .child(sidebar)
                                .when(beside_file, |column| {
                                    column.child(
                                        div()
                                            .id(format!("canvas-files-edge-{}", edge.as_str()))
                                            .role(Role::Splitter)
                                            .aria_label("Resize file explorer")
                                            .group("canvas-files-edge")
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .h_full()
                                            .w(ui_px(6.0))
                                            .cursor_col_resize()
                                            .on_drag(SidebarEdge(edge), |_, _, _, cx| {
                                                cx.new(|_| SidebarGhost)
                                            })
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(ui_px(2.0))
                                                    .group_hover("canvas-files-edge", |line| {
                                                        line.bg(accent)
                                                    }),
                                            ),
                                    )
                                }),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::dragged_width;

    #[test]
    fn a_sidebar_stops_at_its_widths_and_closes_well_under_the_narrowest() {
        assert_eq!(dragged_width(300.0, 1000.0), Some(300.0));
        assert_eq!(dragged_width(900.0, 1000.0), Some(480.0));
        assert_eq!(dragged_width(900.0, 400.0), Some(280.0));
        assert_eq!(dragged_width(130.0, 1000.0), Some(180.0));
        assert_eq!(dragged_width(100.0, 1000.0), None);
    }
}
