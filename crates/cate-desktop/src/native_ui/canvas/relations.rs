//! Canvas connections. A relation goes from one panel to another (no kind,
//! no label): the canvas draws a neutral curve with an arrowhead at the
//! target and a midpoint control whose menu removes the connection (legacy
//! PanelRelationSelector). Selecting a node lights up the relation graph of
//! each panel it shows. A node's grip click or "Connect to…" lists the
//! panels it can connect to.

use super::{WorkspaceCanvas, tab_menu::collect_panels};
use crate::native_ui::{
    design::{ActiveCateTheme, metrics::ROW_HEIGHT},
    relation_session::RelationChange,
    worker::Request,
};
use cate_desktop::{CanvasRelation, ConnectionCurve};
use cate_model::{EpochId, NodeId, PanelId, Point, Relation, RelationId};
use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, Hsla, IntoElement, MouseButton, PathBuilder, Pixels,
    Role, Window, anchored, canvas,
    component::{ActiveTheme, Icon},
    deferred, div, point,
    prelude::*,
    px,
};
use tokio::sync::oneshot;

/// An open connection menu: the panels a panel can connect to, or the
/// options of one connection.
pub(super) enum ConnectionMenu {
    Targets {
        epoch: EpochId,
        node: NodeId,
        panel: PanelId,
        at: gpui_kit::Point<Pixels>,
    },
    Options {
        epoch: EpochId,
        id: RelationId,
        at: gpui_kit::Point<Pixels>,
    },
}

/// The relations a canvas lights up for its selected nodes: the graph of
/// each panel they show, walked from any panel (legacy `relationHighlight`).
pub(super) fn highlighted<'a>(
    document: &cate_model::Document,
    canvas: &'a cate_model::Canvas,
    selection: &std::collections::BTreeSet<NodeId>,
    shown: impl Fn(&cate_model::DockId) -> Option<&'a PanelId>,
) -> std::collections::BTreeSet<RelationId> {
    fn shown_panels<'a>(
        dock: &'a cate_model::Dock,
        shown: &impl Fn(&cate_model::DockId) -> Option<&'a PanelId>,
        out: &mut Vec<&'a PanelId>,
    ) {
        match dock {
            cate_model::Dock::Stack { id, panels } => out.extend(
                shown(id)
                    .and_then(|chosen| panels.iter().find(|panel| *panel == chosen))
                    .or_else(|| panels.first()),
            ),
            cate_model::Dock::Split { children, .. } => {
                for child in children {
                    shown_panels(child, shown, out);
                }
            }
        }
    }
    let mut panels = Vec::new();
    for node in selection.iter().filter_map(|id| canvas.nodes.get(id)) {
        shown_panels(&node.dock, &shown, &mut panels);
    }
    cate_model::relations::relation_highlight(document, panels).relations
}

pub(super) fn render<'a>(
    relations: impl Iterator<Item = CanvasRelation<'a>>,
    lit: &std::collections::BTreeSet<RelationId>,
    width: f64,
    height: f64,
    editable: bool,
    cx: &Context<WorkspaceCanvas>,
) -> (Option<AnyElement>, Vec<AnyElement>) {
    let mut curves = Vec::new();
    let mut lit_curves = Vec::new();
    let mut controls = Vec::new();
    let theme = &cx.cate().app;
    let (muted, surface, border) = (theme.text_muted, theme.surface[1], theme.border_subtle);
    for CanvasRelation { id, curve, .. } in relations {
        let is_lit = lit.contains(id);
        let Point { x, y } = curve.midpoint;
        if editable && (0.0..width).contains(&x) && (0.0..height).contains(&y) {
            let id = id.clone();
            controls.push(
                div()
                    .id(format!("canvas-relation-{}", id.as_str()))
                    .role(Role::Button)
                    .aria_label("Connection options")
                    .absolute()
                    .left(px(x as f32 - 9.0))
                    .top(px(y as f32 - 9.0))
                    .size(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(surface)
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(
                        cx.listener(move |view, event: &gpui_kit::ClickEvent, _, cx| {
                            cx.stop_propagation();
                            view.open_connection_options(&id, event.position(), cx);
                        }),
                    )
                    .child(
                        Icon::default()
                            .path("icons/link-2.svg")
                            .size(px(12.0))
                            .text_color(muted),
                    )
                    .into_any_element(),
            );
        }
        if is_lit {
            lit_curves.push(curve);
        } else {
            curves.push(curve);
        }
    }
    if curves.is_empty() && lit_curves.is_empty() {
        return (None, controls);
    }
    let color = cx.theme().muted_foreground;
    let lit_color = cx.cate().app.accent;
    let layer = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            // GPUI's stroked path uses a 16-bit vertex buffer. Batch nearby
            // work without making one dense canvas exhaust the shared path.
            for (curves, color) in [(&curves, color), (&lit_curves, lit_color)] {
                for batch in curves.chunks(32) {
                    paint_curves(bounds, batch, color, window);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element();
    (Some(layer), controls)
}

impl WorkspaceCanvas {
    /// Lists the panels `panel` on `node` can connect to (legacy
    /// "Connect to…" and the grip's click).
    pub(super) fn open_connection_targets(
        &mut self,
        node: &NodeId,
        panel: PanelId,
        at: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.arrangement_open = false;
        self.dock_state.connection_menu = Some(ConnectionMenu::Targets {
            epoch,
            node: node.clone(),
            panel,
            at,
        });
        cx.notify();
    }

    fn open_connection_options(
        &mut self,
        id: &RelationId,
        at: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.dock_state.connection_menu = Some(ConnectionMenu::Options {
            epoch,
            id: id.clone(),
            at,
        });
        cx.notify();
    }

    pub(super) fn close_connection_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dock_state.connection_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    /// The panels on this canvas's other nodes that `source` can connect
    /// to: they take part in relations and are not connected to it yet.
    fn connection_targets(&self, node: &NodeId, source: &PanelId) -> Vec<(PanelId, String)> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        for (other, entry) in &canvas.nodes {
            if other == node {
                continue;
            }
            let mut panels = Vec::new();
            collect_panels(&entry.dock, &mut panels);
            for panel in panels {
                let Some(record) = self.document.panels.get(&panel) else {
                    continue;
                };
                if record.kind.takes_part_in_relations()
                    && self.document.relation_between(source, &panel).is_none()
                {
                    let title = if record.title.is_empty() {
                        panel.as_str().to_owned()
                    } else {
                        record.title.clone()
                    };
                    targets.push((panel, title));
                }
            }
        }
        targets
    }

    /// Connects `from` to `to`, through `sides` when a drop chose them. A
    /// pair shares one connection, so a pair already connected either way
    /// is updated instead.
    pub(super) fn connect_panels(
        &mut self,
        from: PanelId,
        to: PanelId,
        sides: Option<(cate_model::Side, cate_model::Side)>,
    ) {
        let Some(id) = new_relation_id() else {
            return;
        };
        let relation = Relation {
            from,
            to,
            from_side: sides.map(|(from, _)| from),
            to_side: sides.map(|(_, to)| to),
            waypoint: None,
        };
        self.send_relation_change(id, None, Some(relation));
    }

    pub(super) fn remove_connection(&mut self, id: &RelationId) {
        if let Some(relation) = self.document.relations.get(id).cloned() {
            self.send_relation_change(id.clone(), Some(relation), None);
        }
    }

    /// Queues the change; the confirmed document shows its outcome.
    fn send_relation_change(
        &mut self,
        id: RelationId,
        expected: Option<Relation>,
        replacement: Option<Relation>,
    ) {
        let (Some(epoch), Some(canvas)) = (self.editable_epoch().cloned(), self.canvas.clone())
        else {
            return;
        };
        let (reply, _) = oneshot::channel();
        let request = Request::Relation {
            folder: self.folder.clone(),
            change: Box::new(RelationChange {
                epoch,
                canvas,
                id,
                expected,
                replacement,
            }),
            reply,
        };
        self.layout_send_failed = self.requests.try_send(request).is_err();
    }

    pub(super) fn render_connection_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.dock_state.connection_menu.as_ref()?;
        let (epoch, at) = match menu {
            ConnectionMenu::Targets { epoch, at, .. }
            | ConnectionMenu::Options { epoch, at, .. } => (epoch, *at),
        };
        if Some(epoch) != self.editable_epoch() {
            return None;
        }
        let items: Vec<(String, bool, ConnectionPick)> = match menu {
            ConnectionMenu::Targets { node, panel, .. } => {
                let targets = self.connection_targets(node, panel);
                if targets.is_empty() {
                    vec![(
                        "No panels available to connect".to_owned(),
                        false,
                        ConnectionPick::None,
                    )]
                } else {
                    targets
                        .into_iter()
                        .map(|(target, title)| {
                            (title, true, ConnectionPick::Connect(panel.clone(), target))
                        })
                        .collect()
                }
            }
            ConnectionMenu::Options { id, .. } => vec![(
                "Remove connection".to_owned(),
                true,
                ConnectionPick::Remove(id.clone()),
            )],
        };
        let theme = &cx.cate().app;
        let (text, disabled, hover) = (theme.text_primary, theme.text_muted, theme.hover);
        let (border, surface) = (theme.border_subtle, theme.surface[1]);
        let mut list = div()
            .id("canvas-connection-menu")
            .role(Role::Menu)
            .aria_label("Connection Menu")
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
                view.close_connection_menu(cx);
            }));
        for (index, (label, enabled, pick)) in items.into_iter().enumerate() {
            let mut row = div()
                .id(("canvas-connection-menu-item", index))
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .h(px(ROW_HEIGHT))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .text_color(if enabled { text } else { disabled })
                .truncate()
                .child(label);
            if enabled {
                row = row
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.dock_state.connection_menu = None;
                        match &pick {
                            ConnectionPick::Connect(from, to) => {
                                view.connect_panels(from.clone(), to.clone(), None)
                            }
                            ConnectionPick::Remove(id) => view.remove_connection(id),
                            ConnectionPick::None => {}
                        }
                        cx.notify();
                    }));
            }
            list = list.child(row);
        }
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

enum ConnectionPick {
    Connect(PanelId, PanelId),
    Remove(RelationId),
    None,
}

fn new_relation_id() -> Option<RelationId> {
    let mut nonce = [0u8; 16];
    cate_foundation::fill_random(&mut nonce).ok()?;
    RelationId::new(format!("relation-{:032x}", u128::from_le_bytes(nonce))).ok()
}

fn paint_curves(
    bounds: Bounds<Pixels>,
    curves: &[ConnectionCurve],
    color: Hsla,
    window: &mut Window,
) {
    // A neutral curve with an arrowhead at its target.
    let screen = |at: Point| bounds.origin + point(px(at.x as f32), px(at.y as f32));
    let mut path = PathBuilder::stroke(px(1.5));
    for curve in curves {
        path.move_to(screen(curve.start));
        for [a, b, end] in curve.segments {
            path.cubic_bezier_to(screen(end), screen(a), screen(b));
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
    let mut arrows = PathBuilder::fill();
    for curve in curves {
        let [tip, left, right] = curve.arrow;
        arrows.move_to(screen(tip));
        arrows.line_to(screen(left));
        arrows.line_to(screen(right));
        arrows.close();
    }
    if let Ok(arrows) = arrows.build() {
        window.paint_path(arrows, color);
    }
}
