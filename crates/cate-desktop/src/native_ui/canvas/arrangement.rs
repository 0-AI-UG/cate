use super::{MAX_ZOOM, WorkspaceCanvas, items::NewItem, tools::SpawnKind};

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
use super::menu_commands::CanvasCommand;
use crate::native_ui::{
    design::{At, Menu, MenuRow, Picked, show_menu},
    layout_session::CanvasArrangementRequest,
    worker::Request,
};
use cate_desktop::{
    CanvasArrangement::{self, AutoLayout},
    arrange_boxes,
};
use cate_model::{
    CanvasItemId, CanvasRectChange, CanvasThings, NodeId, Point, Rect, WorktreeId,
    interaction::CanvasAction, node_minimum,
};
use gpui_kit::{Context, Window, px};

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
        // A click in a bound area: its plain entries start in the area's
        // worktree, and a second entry names another.
        let point = self.viewport(window);
        let point = point.and_then(|viewport| viewport.screen_to_canvas(at));
        let area = self.canvas.as_ref().zip(point).and_then(|(canvas, point)| {
            let rect = Rect {
                x: point.x,
                y: point.y,
                width: 0.0,
                height: 0.0,
            };
            self.document.ready_area_worktree(canvas, rect)
        });
        let creation: Vec<_> = self
            .creation_rows()
            .into_iter()
            .flat_map(|(kind, label)| {
                let id = creation_row_id(kind);
                // Legacy: with several checkouts, the panel is created in the
                // one picked from a submenu.
                let worktrees = self.worktree_choices(kind.definition());
                let area = area.clone().filter(|_| !worktrees.is_empty());
                if worktrees.is_empty() {
                    return vec![create(id.into(), label.into(), kind, None)];
                }
                let choices = worktrees
                    .into_iter()
                    .enumerate()
                    .map(|(index, (worktree, name))| {
                        create(format!("{id}-worktree-{index}"), name, kind, Some(worktree))
                    })
                    .collect();
                match area {
                    Some(area) => vec![
                        create(id.into(), label.into(), kind, Some(Some(area))),
                        MenuRow::submenu(format!("{id}-in"), format!("{label} in"), vec![choices]),
                    ],
                    None => vec![MenuRow::submenu(id, label, vec![choices])],
                }
            })
            .collect();
        let item = |id: &'static str, kind, action| {
            let command = CanvasCommand::Action(action);
            let add =
                move |view: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<Self>| {
                    let viewport = view.viewport(window);
                    let point = viewport.and_then(|viewport| viewport.screen_to_canvas(at));
                    view.add_item(kind, point, window, cx);
                };
            MenuRow::new(id, command.title(), cx.listener(add)).keys(Some(command.action()))
        };
        let items = if self.editable_epoch().is_some() {
            vec![
                item("canvas-menu-new-note", NewItem::Note, CanvasAction::NewNote),
                item("canvas-menu-new-area", NewItem::Area, CanvasAction::NewArea),
            ]
        } else {
            Vec::new()
        };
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
            groups: vec![creation, items, arrange],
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
            && !self.gesture_active()
            && match action {
                AutoLayout => self.canvas().is_some_and(|canvas| !canvas.nodes.is_empty()),
                _ => self.selection_size() >= 2,
            }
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
        if action == AutoLayout {
            self.auto_layout(window, cx);
        } else {
            self.arrange_selection(action);
        }
        cx.notify();
    }

    /// Lays out the panels that are in no area. The others, locked panels and
    /// the items stay, and nothing goes over them.
    fn auto_layout(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(epoch), Some(id)) = (self.editable_epoch().cloned(), self.canvas.clone()) else {
            return;
        };
        let (Some(canvas), Some(viewport)) = (self.canvas(), self.viewport(window)) else {
            return;
        };
        let all = CanvasThings {
            nodes: canvas.nodes.keys().cloned().collect(),
            items: canvas.items().map(|item| item.id()).collect(),
        };
        let free = self.document.without_holdings(&id, &all).nodes;
        let (moving, staying): (Vec<_>, Vec<_>) = canvas
            .nodes_by_creation()
            .into_iter()
            .partition(|(node, _)| free.contains(*node) && !self.node_locked(node));
        let entire_canvas = staying.is_empty();
        let staying = staying.into_iter().map(|(_, node)| node.rect);
        let items = canvas.items().map(|item| item.rect());
        let stays: Vec<Rect> = staying.chain(items).collect();
        let Some(plan) = viewport.auto_layout(&self.document, moving, &stays) else {
            return;
        };
        if plan.is_empty() {
            return;
        }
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
        let arranged = changes.iter().map(|change| change.replacement);
        let shown = Rect::around(arranged.chain(stays));
        let moves = changes
            .iter()
            .any(|change| change.expected != change.replacement);
        if let Some(bounds) = shown {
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
                canvas: id,
                entire_canvas,
                changes,
            }),
        });
    }

    /// Lines up what is selected. What a selected area holds goes with it
    /// rather than to a place of its own.
    fn arrange_selection(&mut self, action: CanvasArrangement) {
        let (Some(id), Some(canvas)) = (self.canvas.clone(), self.canvas()) else {
            return;
        };
        let locked = |node: &NodeId| self.node_locked(node);
        let mut selected = self.selected_things();
        selected.nodes.retain(|node| !locked(node));
        let CanvasThings { nodes, items } = self.document.without_holdings(&id, &selected);
        let nodes = nodes.into_iter().filter_map(|node| {
            let rect = canvas.nodes.get(&node)?.rect;
            Some((Thing::Node(node), rect))
        });
        let items = items.into_iter().filter_map(|item| {
            let rect = canvas.item(&item)?.rect();
            Some((Thing::Item(item), rect))
        });
        let boxes: Vec<_> = nodes
            .chain(items)
            .enumerate()
            .map(|(index, (thing, rect))| ((index, thing), rect))
            .collect();
        if boxes.len() < 2 {
            return;
        }
        let from: Vec<Rect> = boxes.iter().map(|(_, rect)| *rect).collect();
        let Some(placed) = arrange_boxes(boxes, action) else {
            return;
        };
        let changes = placed.into_iter().flat_map(|((index, thing), to)| {
            let mut things = CanvasThings::default();
            match thing {
                Thing::Node(node) => things.nodes.insert(node),
                Thing::Item(item) => things.items.insert(item),
            };
            let by = Point {
                x: to.x - from[index].x,
                y: to.y - from[index].y,
            };
            self.document.move_changes(&id, &things, by, locked)
        });
        let changes = changes.collect();
        self.submit_items(changes);
    }
}

/// What gets a place of its own among the selected things.
enum Thing {
    Node(NodeId),
    Item(CanvasItemId),
}
