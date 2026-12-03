use super::{WorkspaceCanvas, tools::SpawnKind};

/// Legacy creation titles in creation order (Files, Terminal, Browser,
/// Review); a canvas cannot hold another canvas.
const CREATION_ROWS: &[(SpawnKind, &str)] = &[
    (SpawnKind::Files, "New Files Panel"),
    (SpawnKind::Terminal, "New Terminal"),
    (SpawnKind::Browser, "New Browser"),
    (SpawnKind::Review, "New Review"),
];

fn creation_row_id(kind: SpawnKind) -> &'static str {
    match kind {
        SpawnKind::Files => "canvas-menu-new-files",
        SpawnKind::Terminal => "canvas-menu-new-terminal",
        SpawnKind::Browser => "canvas-menu-new-browser",
        SpawnKind::Review => "canvas-menu-new-review",
    }
}
use crate::native_ui::{
    design::{ActiveCateTheme, metrics::ROW_HEIGHT},
    layout_session::CanvasArrangementRequest,
    worker::Request,
};
use cate_desktop::CanvasArrangement::{self, AutoLayout, StackColumn, StackRow, TidyGrid};
use cate_model::{CanvasRectChange, Point, node_minimum};
use gpui_kit::{AnyElement, Context, IntoElement, MouseButton, Role, Window, div, prelude::*, px};

impl WorkspaceCanvas {
    /// Opens the canvas context menu at a scene point (legacy canvas menu).
    pub(super) fn open_canvas_menu(
        &mut self,
        at: Point,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.relation_editor.is_some() || self.gesture_active() || self.canvas().is_none() {
            return;
        }
        self.arrangement_open = true;
        self.arrangement_error = None;
        self.dock_state.menu_at = Some(at);
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The legacy "New …" entries a right click on empty canvas offers, in
    /// creation order, while the layout is editable.
    fn creation_rows(&self) -> Vec<(SpawnKind, &'static str)> {
        if self.editable_epoch().is_none() {
            return Vec::new();
        }
        CREATION_ROWS
            .iter()
            .copied()
            .filter(|(kind, _)| *kind != SpawnKind::Review || self.review.layout_editable)
            .collect()
    }

    /// Creates `kind` with its top-left corner where the menu was opened,
    /// like legacy `createPanelOnCanvas` with the click position.
    fn create_at_menu(
        &mut self,
        kind: SpawnKind,
        worktree: Option<Option<cate_model::WorktreeId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.dock_state.menu_at;
        self.close_arrangement_menu(cx);
        let Some(corner) = at.and_then(|at| self.viewport(window)?.screen_to_canvas(at)) else {
            return;
        };
        let size = kind.definition().default_size;
        self.dock_state.place_at = Some(Point {
            x: corner.x + size.width / 2.0,
            y: corner.y + size.height / 2.0,
        });
        self.dock_state.spawn_worktree = worktree;
        self.spawn(kind, window, cx);
        self.dock_state.place_at = None;
        self.dock_state.spawn_worktree = None;
    }

    pub(super) fn close_arrangement_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.arrangement_open {
            return false;
        }
        self.arrangement_open = false;
        self.arrangement_error = None;
        self.dock_state.menu_worktrees = false;
        cx.notify();
        true
    }

    pub(super) fn render_arrangement_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.arrangement_open || self.relation_editor.is_some() {
            return None;
        }
        let at = self
            .dock_state
            .menu_at
            .unwrap_or(Point { x: 16.0, y: 16.0 });
        let theme = &cx.cate().app;
        let (text, muted, hover) = (theme.text_primary, theme.text_muted, theme.hover);
        let row = |id: &'static str, label: &'static str, hint: &'static str, enabled: bool| {
            div()
                .id(id)
                .role(Role::MenuItem)
                .aria_label(label)
                .h(px(ROW_HEIGHT))
                .px_2()
                .flex()
                .items_center()
                .gap_4()
                .rounded_md()
                .text_xs()
                .text_color(if enabled { text } else { muted })
                .when(enabled, |row| {
                    row.cursor_pointer().hover(|row| row.bg(hover))
                })
                .child(div().flex_1().child(label))
                .child(div().text_color(muted).child(hint))
        };
        // A worktree row of the "New Terminal" submenu, indented.
        let row_owned = |id: String, label: String| {
            div()
                .id(gpui_kit::ElementId::Name(id.into()))
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .h(px(ROW_HEIGHT))
                .pl_6()
                .pr_2()
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .text_color(text)
                .cursor_pointer()
                .hover(|row| row.bg(hover))
                .child(label)
        };
        let separator = || div().h(px(1.0)).my_1().bg(theme.border_subtle);
        let arrange = |id, label, hint, action: CanvasArrangement| {
            let enabled = self.can_arrange(action);
            row(id, label, hint, enabled).when(enabled, |row| {
                row.on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.arrange(action, window, cx);
                }))
            })
        };
        Some(
            div()
                .id("canvas-arrangement-menu")
                .role(Role::Menu)
                .aria_label("Canvas Menu")
                .absolute()
                .left(px(at.x as f32))
                .top(px(at.y as f32))
                .min_w(px(220.0))
                .occlude()
                .flex()
                .flex_col()
                .p_1()
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.border_subtle)
                .bg(theme.surface[1])
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .children(self.creation_rows().into_iter().flat_map(|(kind, label)| {
                    // Legacy: with several checkouts, a terminal is created
                    // in the one picked from a submenu.
                    let worktrees = if kind == SpawnKind::Terminal {
                        self.terminal_worktrees()
                    } else {
                        Vec::new()
                    };
                    if worktrees.is_empty() {
                        return vec![
                            row(creation_row_id(kind), label, "", true)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.create_at_menu(kind, None, window, cx);
                                }))
                                .into_any_element(),
                        ];
                    }
                    let open = self.dock_state.menu_worktrees;
                    let mut rows = vec![
                        row(creation_row_id(kind), label, "›", true)
                            .aria_expanded(open)
                            .on_click(cx.listener(|view, _, _, cx| {
                                cx.stop_propagation();
                                view.dock_state.menu_worktrees = !view.dock_state.menu_worktrees;
                                cx.notify();
                            }))
                            .into_any_element(),
                    ];
                    if open {
                        rows.extend(worktrees.into_iter().enumerate().map(
                            |(index, (id, name))| {
                                row_owned(
                                    format!("canvas-menu-new-terminal-worktree-{index}"),
                                    name,
                                )
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.create_at_menu(kind, Some(id.clone()), window, cx);
                                }))
                                .into_any_element()
                            },
                        ));
                    }
                    rows
                }))
                .child(separator())
                .child(
                    row("canvas-menu-fit", "Zoom to Fit", "⌘1", true).on_click(cx.listener(
                        |view, _, window, cx| {
                            cx.stop_propagation();
                            view.fit(window);
                            view.close_arrangement_menu(cx);
                        },
                    )),
                )
                .child(separator())
                .child(arrange(
                    "canvas-auto-layout",
                    "Auto Layout",
                    "⇧⌘L",
                    AutoLayout,
                ))
                .child(arrange("canvas-stack-row", "Stack in Row", "", StackRow))
                .child(arrange(
                    "canvas-stack-column",
                    "Stack in Column",
                    "",
                    StackColumn,
                ))
                .child(arrange("canvas-tidy-grid", "Tidy Grid", "⌘G", TidyGrid))
                .child(
                    row("canvas-arrange-select-all", "Select All Nodes", "", true).on_click(
                        cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            view.selection = view
                                .canvas()
                                .map(|canvas| canvas.nodes.keys().cloned().collect())
                                .unwrap_or_default();
                            view.arrangement_error = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(separator())
                .child(
                    row(
                        "canvas-snap-to-grid",
                        "Snap to Grid",
                        if self.snap_to_grid { "✓" } else { "" },
                        true,
                    )
                    .aria_selected(self.snap_to_grid)
                    .on_click(cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.layout_send_failed = view
                            .requests
                            .try_send(Request::ToggleCanvasSnapping)
                            .is_err();
                        cx.notify();
                    })),
                )
                .when(self.selection.len() < 2, |menu| {
                    menu.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(muted)
                            .child("Shift-click nodes to select a group."),
                    )
                })
                .when_some(self.arrangement_error, |menu, error| {
                    menu.child(div().px_2().py_1().text_xs().text_color(muted).child(error))
                })
                .into_any_element(),
        )
    }

    fn can_arrange(&self, action: CanvasArrangement) -> bool {
        self.editable_epoch().is_some()
            && self.arrangement_open
            && self.node_drag.is_none()
            && self.relation_editor.is_none()
            && self.canvas().is_some_and(|canvas| !canvas.nodes.is_empty())
            && (action == AutoLayout || self.selection.len() >= 2)
    }

    /// Runs an arrangement from its keyboard shortcut, as if from the menu.
    pub(super) fn arrange_from_key(
        &mut self,
        action: CanvasArrangement,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let open = std::mem::replace(&mut self.arrangement_open, true);
        self.arrange(action, window, cx);
        self.arrangement_open = open;
        cx.notify();
    }

    fn arrange(&mut self, action: CanvasArrangement, window: &Window, cx: &mut Context<Self>) {
        if !self.can_arrange(action) {
            return;
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(canvas_id) = self.canvas.clone() else {
            return;
        };
        let Some(canvas) = self.canvas() else { return };
        let entire_canvas = action == AutoLayout;
        let selection = (!entire_canvas).then_some(&self.selection);
        let plan = self
            .viewport(window)
            .and_then(|viewport| viewport.arrange_nodes(&self.document, canvas, action, selection));
        let Some(plan) = plan else {
            self.arrangement_error =
                Some("The arrangement falls outside the canvas coordinate range.");
            cx.notify();
            return;
        };
        let mut changes: Vec<_> = plan
            .into_iter()
            .map(|placement| {
                let model = &canvas.nodes[&placement.node];
                CanvasRectChange {
                    node: placement.node,
                    expected: model.rect,
                    replacement: placement.rect,
                    minimum: node_minimum(&self.document.panels, &model.dock),
                }
            })
            .collect();
        if changes
            .iter()
            .all(|change| change.expected == change.replacement)
        {
            self.close_arrangement_menu(cx);
            return;
        }
        changes.sort_unstable_by(|a, b| a.node.cmp(&b.node));
        if self
            .requests
            .try_send(Request::ArrangeCanvas {
                folder: self.folder.clone(),
                request: Box::new(CanvasArrangementRequest {
                    epoch,
                    canvas: canvas_id,
                    entire_canvas,
                    changes,
                }),
            })
            .is_ok()
        {
            self.close_arrangement_menu(cx);
        } else {
            self.arrangement_error = Some("Workspace busy. Try again.");
            cx.notify();
        }
    }
}
