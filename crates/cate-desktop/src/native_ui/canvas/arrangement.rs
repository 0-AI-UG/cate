use super::{MAX_ZOOM, WorkspaceCanvas, placement_picker::bounding, tools::SpawnKind};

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
    design::{At, Menu, MenuRow, Picked, show_menu},
    layout_session::CanvasArrangementRequest,
    worker::Request,
};
use cate_desktop::CanvasArrangement::{self, AutoLayout};
use cate_model::{CanvasRectChange, NodeId, Point, WorktreeId, node_minimum};
use gpui_kit::{Context, Window, px};
use std::collections::BTreeSet;

impl WorkspaceCanvas {
    /// Opens the canvas context menu at a scene point (legacy canvas menu).
    pub(super) fn open_canvas_menu(
        &mut self,
        at: Point,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() || self.canvas().is_none() {
            return;
        }
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        let create = |id: String, label: String, kind, worktree: Option<Option<WorktreeId>>| {
            MenuRow::new(
                id,
                label,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.create_at(at, kind, worktree.clone(), window, cx);
                }),
            )
        };
        let creation = self
            .creation_rows()
            .into_iter()
            .map(|(kind, label)| {
                let id = creation_row_id(kind);
                // Legacy: with several checkouts, the panel is created in the
                // one picked from a submenu.
                let worktrees = self.worktree_choices(kind.definition());
                if worktrees.is_empty() {
                    return create(id.into(), label.into(), kind, None);
                }
                let choices = worktrees
                    .into_iter()
                    .enumerate()
                    .map(|(index, (worktree, name))| {
                        create(format!("{id}-worktree-{index}"), name, kind, Some(worktree))
                    })
                    .collect();
                MenuRow::submenu(id, label, vec![choices])
            })
            .collect();
        let arrange = vec![
            MenuRow::new(
                "canvas-menu-fit",
                "Zoom to Fit",
                cx.listener(|view, _: &Picked, window, cx| view.zoom_to_fit(window, cx)),
            )
            .chord("cmd-1"),
            MenuRow::new(
                "canvas-auto-layout",
                "Auto Layout Canvas",
                cx.listener(|view, _: &Picked, window, cx| view.arrange(AutoLayout, window, cx)),
            )
            .chord("shift-cmd-l")
            .enabled(self.can_arrange(AutoLayout)),
        ];
        let scene = self.dock_state.scene.get().origin;
        let menu = Menu {
            id: "canvas-arrangement-menu".into(),
            label: "Canvas Menu".into(),
            groups: vec![creation, arrange],
            at: At::Pointer(scene + gpui_kit::point(px(at.x as f32), px(at.y as f32))),
        };
        show_menu(menu, window, cx);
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

    /// Creates `kind` with its top-left corner at the scene point `at`, like
    /// legacy `createPanelOnCanvas` with the click position.
    fn create_at(
        &mut self,
        at: Point,
        kind: SpawnKind,
        worktree: Option<Option<WorktreeId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(corner) = self
            .viewport(window)
            .and_then(|viewport| viewport.screen_to_canvas(at))
        else {
            return;
        };
        let size = kind.definition().default_size;
        self.dock_state.place_at = Some(Point {
            x: corner.x + size.width / 2.0,
            y: corner.y + size.height / 2.0,
        });
        self.in_checkout(worktree, |view| view.spawn(kind, window, cx));
        self.dock_state.place_at = None;
    }

    fn can_arrange(&self, action: CanvasArrangement) -> bool {
        self.editable_epoch().is_some()
            && self.node_drag.is_none()
            && self.canvas().is_some_and(|canvas| !canvas.nodes.is_empty())
            && (action == AutoLayout || self.selection.len() >= 2)
    }

    /// Arranges the canvas, from its menu or its key.
    pub(super) fn arrange(
        &mut self,
        action: CanvasArrangement,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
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
        // A locked panel stays where it is (legacy `canMoveNode`).
        let movable: BTreeSet<_> = canvas
            .nodes
            .keys()
            .filter(|node| action == AutoLayout || self.selection.contains(*node))
            .filter(|node| !self.node_locked(node))
            .cloned()
            .collect();
        let entire_canvas = action == AutoLayout && movable.len() == canvas.nodes.len();
        let plan = self
            .viewport(window)
            .and_then(|viewport| {
                viewport.arrange_nodes(&self.document, canvas, action, Some(&movable))
            })
            .filter(|plan| !plan.is_empty());
        let Some(plan) = plan else {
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
        // Legacy Auto Layout ends with Zoom to Fit, also when nothing moves.
        let mut arranged: Vec<_> = changes.iter().map(|change| change.replacement).collect();
        let locked = |(id, _): &(&NodeId, _)| !movable.contains(*id);
        arranged.extend(
            canvas
                .nodes
                .iter()
                .filter(locked)
                .map(|(_, node)| node.rect),
        );
        let moves = changes
            .iter()
            .any(|change| change.expected != change.replacement);
        if action == AutoLayout
            && let Some(bounds) = bounding(&arranged)
        {
            self.zoom_to(bounds, MAX_ZOOM, window, cx);
        }
        if !moves {
            return;
        }
        changes.sort_unstable_by(|a, b| a.node.cmp(&b.node));
        let _ = self.requests.try_send(Request::ArrangeCanvas {
            folder: self.folder.clone(),
            request: Box::new(CanvasArrangementRequest {
                epoch,
                canvas: canvas_id,
                entire_canvas,
                changes,
            }),
        });
        cx.notify();
    }
}
