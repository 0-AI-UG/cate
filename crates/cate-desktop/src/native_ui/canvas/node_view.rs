//! Each canvas node is a view of its own. What moves, prints or blinks draws
//! again only the node it is in; the others repeat what they drew last. A node
//! is one cached whole, so nothing in it shifts against the rest of
//! it at any zoom.

use super::{WorkspaceCanvas, node_dock};
use cate_model::{Dock, NodeId, PanelId, Rect};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, ClickEvent, Context, Empty, Entity,
    MouseButton, Render, SharedString, StyleRefinement, WeakEntity, Window, component::ActiveTheme,
    div, prelude::*, px,
};
use std::collections::{BTreeMap, BTreeSet};

use crate::native_ui::design::{ActiveCateTheme, HAIRLINE};

/// What the canvas tells a node as it draws: all a node shows that depends on
/// more than the canvas's own state.
#[derive(Clone, PartialEq)]
pub(super) struct NodeDraw {
    /// Its size on the canvas now, which grows and shrinks as it opens.
    pub size: (f64, f64),
    /// Where the document has it.
    pub rect: Rect,
    pub emphasis: node_dock::NodeEmphasis,
    pub dimmed: bool,
    pub recedes: bool,
    pub opacity: f32,
    pub terminals: BTreeSet<PanelId>,
    pub browsers: BTreeSet<PanelId>,
}

pub(super) struct NodeView {
    canvas: WeakEntity<WorkspaceCanvas>,
    id: NodeId,
    draw: NodeDraw,
}

impl Render for NodeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, draw) = (&self.id, &self.draw);
        self.canvas
            .update(cx, |canvas, cx| canvas.draw_node(id, draw, window, cx))
            .ok()
            .flatten()
            .unwrap_or_else(|| Empty.into_any_element())
    }
}

/// Draws the canvas again, as its camera moved, and with it no node.
pub(in crate::native_ui) struct Redraw;

impl Render for Redraw {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

struct Node {
    view: Entity<NodeView>,
    /// The state of the canvas it was drawn from.
    state: u64,
    revision: u64,
}

pub(super) struct NodeViews {
    nodes: BTreeMap<NodeId, Node>,
    /// Counts what the canvas said has changed.
    state: u64,
    redraw: Entity<Redraw>,
}

impl NodeViews {
    pub fn new(cx: &mut Context<WorkspaceCanvas>) -> Self {
        // Whatever the canvas says has changed may show in any node.
        cx.observe_self(|view, _| view.node_views.state += 1)
            .detach();
        Self {
            nodes: BTreeMap::new(),
            state: 0,
            redraw: cx.new(|_| Redraw),
        }
    }

    pub fn redraw(&self) -> Entity<Redraw> {
        self.redraw.clone()
    }
}

impl WorkspaceCanvas {
    /// Notified as the camera moves.
    pub(in crate::native_ui) fn redraw(&self) -> Entity<Redraw> {
        self.node_views.redraw()
    }

    /// Draws the canvas again where only its camera moved.
    pub(super) fn notify_camera(&self, cx: &mut Context<Self>) {
        self.node_views.redraw.update(cx, |_, cx| cx.notify());
    }

    /// Draws the node with `panel` again and nothing else. `false` when no
    /// node on the screen shows it.
    pub(super) fn notify_node_of(&self, panel: &PanelId, cx: &mut Context<Self>) -> bool {
        let node = (self.node_views.nodes.values()).find(|node| {
            let draw = &node.view.read(cx).draw;
            draw.terminals.contains(panel) || draw.browsers.contains(panel)
        });
        let Some(view) = node.map(|node| node.view.clone()) else {
            return false;
        };
        view.update(cx, |_, cx| cx.notify());
        true
    }

    /// The node as it was drawn last, or drawn again when something it shows
    /// has changed.
    pub(super) fn node_view(
        &mut self,
        id: &NodeId,
        draw: NodeDraw,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The places of its tabs are told anew while one is dragged.
        let tells_tabs = self.dragged_panel().is_some();
        let state = self.node_views.state;
        let canvas = cx.weak_entity();
        let node = self
            .node_views
            .nodes
            .entry(id.clone())
            .or_insert_with(|| Node {
                view: cx.new(|_| NodeView {
                    canvas,
                    id: id.clone(),
                    draw: draw.clone(),
                }),
                state,
                revision: 0,
            });
        if node.state != state || tells_tabs || node.view.read(cx).draw != draw {
            node.state = state;
            node.revision += 1;
            node.view.update(cx, |view, _| view.draw = draw);
        }
        node.view
            .clone()
            .cached(StyleRefinement::default().size_full())
            .revision(node.revision)
            .into_any_element()
    }

    /// Lets go of the nodes that are not on the screen.
    pub(super) fn retain_node_views(&mut self, shown: &BTreeSet<NodeId>) {
        self.node_views.nodes.retain(|id, _| shown.contains(id));
    }

    fn draw_node(
        &self,
        id: &NodeId,
        draw: &NodeDraw,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let node = self.canvas()?.nodes.get(id)?.clone();
        let (rect, (width, height)) = (draw.rect, draw.size);
        let border = cx.theme().border;
        let primary = cx.theme().primary;
        let app = &cx.cate().app;
        let (background, dim, canvas_background) = (app.node_active, app.node_dim, app.canvas);
        let bodies = node_dock::NodeBodies {
            terminals: &draw.terminals,
            browsers: &draw.browsers,
            window,
        };
        let node_id = id.clone();
        Some(
            div()
                .id(format!("canvas-node-{}", id.as_str()))
                .size_full()
                .relative()
                .overflow_hidden()
                .rounded(px(node_dock::NODE_RADIUS))
                .border(HAIRLINE)
                .border_color(border)
                .shadow(draw.emphasis.shadows(primary))
                .bg(background)
                .when(draw.opacity < 1.0, |frame| frame.opacity(draw.opacity))
                // A right press inside a node is the panel's own.
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    view.click_node(&node_id, None, event, window, cx);
                }))
                // Keep terminal grids and browser viewport dimensions stable
                // while the outer frame grows around the mounted dock.
                .child(
                    div()
                        .absolute()
                        .left(px(((width - rect.width) / 2.0) as f32))
                        .top(px(((height - rect.height) / 2.0) as f32))
                        .w(px(rect.width as f32))
                        .h(px(rect.height as f32))
                        .children(self.render_node_dock(id, &node, rect, &bodies, !draw.dimmed, cx))
                        .when(draw.dimmed, |dock| {
                            // Legacy: it fades over 150ms.
                            dock.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .child(node_dock::dim_overlay(
                                        matches!(node.dock, Dock::Split { .. }),
                                        dim,
                                    ))
                                    .with_animation(
                                        SharedString::from(format!("node-dim-{}", id.as_str())),
                                        Animation::new(std::time::Duration::from_millis(150)),
                                        |dim, done| dim.opacity(done),
                                    ),
                            )
                        }),
                )
                // Over all of it, so that the canvas does not show
                // through its content. It takes no presses.
                .when(draw.recedes, |frame| {
                    frame.child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(canvas_background.opacity(0.5)),
                    )
                })
                .into_any_element(),
        )
    }
}
