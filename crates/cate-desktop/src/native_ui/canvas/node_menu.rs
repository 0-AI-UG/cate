//! Client-only node state from legacy CanvasNode: Lock (this client neither
//! drags nor resizes the node) and the stacking order (a selected node comes
//! to the front; Move to Front/Back). Neither reaches the document. A split
//! node's grab strip has legacy's menu: Move into Dock, Lock or Unlock,
//! Connect to…, Move to Front, Move to Back and Close. A node's relation
//! grip (legacy PanelRelationHandle) starts a relation from its panel: a
//! click asks for the destination, a drag onto another node picks it.

use super::{WorkspaceCanvas, relation_editor::RelationEditor};
use crate::native_ui::design::{ActiveCateTheme, metrics::ROW_HEIGHT};
use cate_model::{NodeId, PanelId};
use gpui_kit::{
    AnyElement, Context, CursorStyle, MouseButton, MouseDownEvent, Pixels, Point, Render, Role,
    Window, anchored, component::Icon, deferred, div, prelude::*, px,
};
use std::collections::{BTreeMap, BTreeSet};

/// Locks and stacking order of this client's canvas nodes.
#[derive(Default)]
pub(super) struct NodeOrder {
    locked: BTreeSet<NodeId>,
    /// A node without an entry stacks at 0, in document order.
    z: BTreeMap<NodeId, i64>,
    next: i64,
}

impl NodeOrder {
    pub(super) fn is_locked(&self, node: &NodeId) -> bool {
        self.locked.contains(node)
    }

    pub(super) fn toggle_lock(&mut self, node: &NodeId) {
        if !self.locked.remove(node) {
            self.locked.insert(node.clone());
        }
    }

    /// Puts `node` in front of every other node.
    pub(super) fn raise(&mut self, node: &NodeId) {
        self.next += 1;
        self.z.insert(node.clone(), self.next);
    }

    /// Puts `node` behind every node in `all`.
    pub(super) fn lower<'a>(&mut self, node: &NodeId, all: impl Iterator<Item = &'a NodeId>) {
        let lowest = all.map(|other| self.z(other)).min().unwrap_or(0);
        self.z.insert(node.clone(), lowest - 1);
    }

    fn z(&self, node: &NodeId) -> i64 {
        self.z.get(node).copied().unwrap_or(0)
    }

    /// `nodes` back to front; equal nodes keep their order.
    pub(super) fn sort<T>(&self, nodes: &mut [(&NodeId, T)]) {
        nodes.sort_by_key(|(node, _)| self.z(node));
    }

    /// Forgets nodes `live` no longer has.
    pub(super) fn retain(&mut self, live: impl Fn(&NodeId) -> bool) {
        self.locked.retain(&live);
        self.z.retain(|node, _| live(node));
    }
}

/// The open menu of a split node's grab strip.
pub(super) struct NodeMenu {
    node: NodeId,
    at: Point<Pixels>,
}

/// A relation grip being dragged: its node and shown panel.
#[derive(Clone)]
pub(super) struct RelationGrip {
    pub(super) node: NodeId,
    pub(super) panel: PanelId,
}

impl Render for RelationGrip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &cx.cate().app;
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .text_xs()
            .text_color(theme.text_primary)
            .child("Connect")
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum NodeMenuItem {
    MoveIntoDock,
    Lock,
    Connect,
    Front,
    Back,
    Close,
}

impl WorkspaceCanvas {
    /// Lock or Unlock `node` on this client.
    pub(super) fn toggle_node_lock(&mut self, node: &NodeId, cx: &mut Context<Self>) {
        self.dock_state.node_order.toggle_lock(node);
        cx.notify();
    }

    /// Starts a relation from `panel` on `node`: the editor asks for its
    /// destination (legacy "Connect to…").
    fn connect_from(
        &mut self,
        node: &NodeId,
        panel: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.arrangement_open = false;
        self.relation_editor = Some(RelationEditor::Pick {
            epoch,
            from: Some((node.clone(), panel)),
        });
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// A grip dropped on `node` relates its panel to the node's shown panel.
    pub(super) fn drop_relation_grip(
        &mut self,
        grip: &RelationGrip,
        node: &NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The canvas behind does not also take the drop.
        cx.stop_propagation();
        if &grip.node == node {
            return;
        }
        let Some(target) = self.node_menu_panel(node) else {
            return;
        };
        self.connect_from(&grip.node, grip.panel.clone(), window, cx);
        self.pick_relation_endpoint(node, &target, window, cx);
    }

    /// The grip in a node's tab bar, while the layout is editable.
    pub(super) fn relation_grip(&self, node: &NodeId, cx: &Context<Self>) -> Option<AnyElement> {
        self.editable_epoch()?;
        let panel = self.node_menu_panel(node)?;
        let muted = cx.cate().app.text_muted;
        let grip = RelationGrip {
            node: node.clone(),
            panel,
        };
        let click = grip.clone();
        Some(
            div()
                .id(format!("canvas-node-relation-grip-{}", node.as_str()))
                .role(Role::Button)
                .aria_label("Relation Grip")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.0))
                .rounded_md()
                .cursor(CursorStyle::OpenHand)
                .hover(|button| button.opacity(0.7))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drag(grip, |grip, _, _, cx| cx.new(|_| grip.clone()))
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.connect_from(&click.node, click.panel.clone(), window, cx);
                }))
                .child(
                    Icon::default()
                        .path("icons/spline.svg")
                        .size(px(12.0))
                        .text_color(muted),
                )
                .into_any_element(),
        )
    }

    pub(super) fn node_locked(&self, node: &NodeId) -> bool {
        self.dock_state.node_order.is_locked(node)
    }

    /// Opens the grab strip's menu at the pointer (a right press).
    pub(super) fn open_node_menu(
        &mut self,
        node: &NodeId,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.tab_menu = None;
        self.dock_state.node_menu = Some(NodeMenu {
            node: node.clone(),
            at: event.position,
        });
        cx.notify();
    }

    /// The panel the menu's dock and connect entries act on: the node's
    /// first shown panel.
    fn node_menu_panel(&self, node: &NodeId) -> Option<PanelId> {
        let dock = &self.canvas()?.nodes.get(node)?.dock;
        let mut shown = Vec::new();
        self.active_panels(dock, &mut shown);
        shown.first().map(|panel| (*panel).clone())
    }

    fn node_menu_groups(&self, node: &NodeId) -> Vec<Vec<NodeMenuItem>> {
        let editable = self.editable_epoch().is_some();
        let mut first = Vec::new();
        if editable && self.canvas_host_stack().is_some() {
            first.push(NodeMenuItem::MoveIntoDock);
        }
        first.push(NodeMenuItem::Lock);
        if editable && self.node_menu_panel(node).is_some() {
            first.push(NodeMenuItem::Connect);
        }
        let mut groups = vec![first, vec![NodeMenuItem::Front, NodeMenuItem::Back]];
        if editable {
            groups.push(vec![NodeMenuItem::Close]);
        }
        groups
    }

    fn run_node_menu_item(
        &mut self,
        node: &NodeId,
        item: NodeMenuItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match item {
            NodeMenuItem::MoveIntoDock => {
                if let Some(panel) = self.node_menu_panel(node) {
                    self.move_into_dock(&panel, cx);
                }
            }
            NodeMenuItem::Lock => self.toggle_node_lock(node, cx),
            NodeMenuItem::Connect => {
                if let Some(panel) = self.node_menu_panel(node) {
                    self.connect_from(node, panel, window, cx);
                }
            }
            NodeMenuItem::Front => self.dock_state.node_order.raise(node),
            NodeMenuItem::Back => {
                if let Some(canvas) = self.canvas.as_ref().and_then(|id| {
                    self.document
                        .canvases
                        .get(id)
                        .map(|canvas| canvas.nodes.keys())
                }) {
                    self.dock_state.node_order.lower(node, canvas);
                }
            }
            NodeMenuItem::Close => {
                let Some(dock) = self.canvas().and_then(|canvas| canvas.nodes.get(node)) else {
                    return;
                };
                let mut panels = Vec::new();
                super::tab_menu::collect_panels(&dock.dock, &mut panels);
                self.close_tabs(&panels, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_node_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.dock_state.node_menu.as_ref()?;
        let node = menu.node.clone();
        let groups = self.node_menu_groups(&node);
        let locked = self.node_locked(&node);
        let theme = &cx.cate().app;
        let (text, hover) = (theme.text_primary, theme.hover);
        let (border, surface) = (theme.border_subtle, theme.surface[1]);
        let mut list = div()
            .id(format!("canvas-node-menu-{}", node.as_str()))
            .role(Role::Menu)
            .aria_label("Node Menu")
            .min_w(px(200.0))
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
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                if view.dock_state.node_menu.take().is_some() {
                    cx.notify();
                }
            }));
        for (index, group) in groups.into_iter().enumerate() {
            if index > 0 {
                list = list.child(div().h(px(1.0)).my_1().bg(border));
            }
            for item in group {
                let label = item.label(locked);
                let node = node.clone();
                list = list.child(
                    div()
                        .id(format!("canvas-node-menu-{item:?}"))
                        .role(Role::MenuItem)
                        .aria_label(label)
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .text_xs()
                        .text_color(text)
                        .cursor_pointer()
                        .hover(move |row| row.bg(hover))
                        .child(label)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.dock_state.node_menu = None;
                            view.run_node_menu_item(&node, item, window, cx);
                        })),
                );
            }
        }
        Some(
            deferred(
                anchored()
                    .position(menu.at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

impl NodeMenuItem {
    fn label(self, locked: bool) -> &'static str {
        match self {
            Self::MoveIntoDock => "Move into Dock",
            Self::Lock if locked => "Unlock",
            Self::Lock => "Lock",
            Self::Connect => "Connect to…",
            Self::Front => "Move to Front",
            Self::Back => "Move to Back",
            Self::Close => "Close",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> NodeId {
        NodeId::new(name).unwrap()
    }

    #[test]
    fn raised_nodes_draw_last_and_lowered_ones_first() {
        let (a, b, c) = (id("a"), id("b"), id("c"));
        let mut order = NodeOrder::default();
        let mut nodes = vec![(&a, ()), (&b, ()), (&c, ())];
        order.sort(&mut nodes);
        assert_eq!(
            nodes.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            [&a, &b, &c]
        );
        order.raise(&a);
        order.sort(&mut nodes);
        assert_eq!(
            nodes.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            [&b, &c, &a]
        );
        order.lower(&c, [&a, &b, &c].into_iter());
        order.sort(&mut nodes);
        assert_eq!(
            nodes.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            [&c, &b, &a]
        );
        order.raise(&b);
        order.sort(&mut nodes);
        assert_eq!(
            nodes.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            [&c, &a, &b]
        );
    }

    #[test]
    fn locks_toggle_and_removed_nodes_are_forgotten() {
        let (a, b) = (id("a"), id("b"));
        let mut order = NodeOrder::default();
        order.toggle_lock(&a);
        order.raise(&b);
        assert!(order.is_locked(&a) && !order.is_locked(&b));
        order.retain(|node| node != &a);
        assert!(!order.is_locked(&a));
        order.toggle_lock(&b);
        order.toggle_lock(&b);
        assert!(!order.is_locked(&b));
    }

    #[test]
    fn the_lock_entry_names_the_next_state() {
        assert_eq!(NodeMenuItem::Lock.label(false), "Lock");
        assert_eq!(NodeMenuItem::Lock.label(true), "Unlock");
    }
}

#[cfg(test)]
mod phase2_client_document_retention;
