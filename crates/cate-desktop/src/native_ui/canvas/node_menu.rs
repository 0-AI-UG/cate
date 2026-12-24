//! Client-only node state from legacy CanvasNode: Lock (this client neither
//! drags nor resizes the node) and the stacking order (a selected node comes
//! to the front; Move to Front/Back). Neither reaches the document. A split
//! node's grab strip has its first panel's menu plus Lock or Unlock, Move to
//! Front and Move to Back.

use super::WorkspaceCanvas;
use crate::native_ui::design::{At, Menu, MenuRow, Picked, show_menu};
use cate_model::{NodeId, PanelId};
use gpui_kit::{Context, MouseDownEvent, Window};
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

impl WorkspaceCanvas {
    /// Lock or Unlock `node` on this client.
    pub(super) fn toggle_node_lock(&mut self, node: &NodeId, cx: &mut Context<Self>) {
        self.dock_state.node_order.toggle_lock(node);
        cx.notify();
    }

    pub(super) fn node_locked(&self, node: &NodeId) -> bool {
        self.dock_state.node_order.is_locked(node)
    }

    /// Opens the grab strip's menu at the pointer (a right press).
    pub(super) fn open_node_menu(
        &mut self,
        node: &NodeId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let groups = match self.selection_menu(node, cx) {
            Some(groups) => groups,
            None => {
                let mut groups = self
                    .node_menu_panel(node)
                    .map(|panel| self.panel_menu(&panel, None, cx))
                    .unwrap_or_default();
                groups.extend(self.node_rows(node, cx));
                groups
            }
        };
        show_menu(
            Menu {
                id: format!("canvas-node-menu-{}", node.as_str()).into(),
                label: "Node Menu".into(),
                groups,
                at: At::Pointer(event.position),
            },
            window,
            cx,
        );
    }

    /// The node's own entries, on this client only.
    fn node_rows(&self, node: &NodeId, cx: &Context<Self>) -> [Vec<MenuRow>; 2] {
        let row = |id: &'static str, label: &'static str, run: fn(&mut Self, &NodeId)| {
            let node = node.clone();
            MenuRow::new(
                id,
                label,
                cx.listener(move |view, _: &Picked, _, cx| {
                    run(view, &node);
                    cx.notify();
                }),
            )
        };
        let lock = if self.node_locked(node) {
            "Unlock"
        } else {
            "Lock"
        };
        let order = &self.dock_state.node_order;
        let all = self.canvas().map(|canvas| &canvas.nodes);
        let others = |test: fn(i64, i64) -> bool| {
            all.is_some_and(|nodes| {
                nodes
                    .keys()
                    .any(|other| other != node && test(order.z(other), order.z(node)))
            })
        };
        [
            vec![row("canvas-node-menu-lock", lock, |view, node| {
                view.dock_state.node_order.toggle_lock(node)
            })],
            vec![
                row("canvas-node-menu-front", "Move to Front", |view, node| {
                    view.dock_state.node_order.raise(node)
                })
                .enabled(others(|other, this| other >= this)),
                row("canvas-node-menu-back", "Move to Back", |view, node| {
                    let shown = view.canvas.as_ref();
                    if let Some(canvas) = shown.and_then(|id| view.document.canvases.get(id)) {
                        view.dock_state.node_order.lower(node, canvas.nodes.keys());
                    }
                })
                .enabled(others(|other, this| other <= this)),
            ],
        ]
    }

    /// The panel the node's menu is about: its first shown panel.
    fn node_menu_panel(&self, node: &NodeId) -> Option<PanelId> {
        let dock = &self.canvas()?.nodes.get(node)?.dock;
        let mut shown = Vec::new();
        self.active_panels(dock, &mut shown);
        shown.first().map(|panel| (*panel).clone())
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
}

#[cfg(test)]
mod phase2_client_document_retention;
