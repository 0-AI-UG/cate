use super::{WorkspaceCanvas, bind_button_action};
use cate_desktop::{CanvasRelation, ConnectionCurve};
use cate_model::{Point, RelationKind};
use gpui_kit::{
    AnyElement, Bounds, Context, Hsla, IntoElement, PathBuilder, Pixels, Window, canvas,
    component::{ActiveTheme, button::Button},
    div, point,
    prelude::*,
    px,
};

pub(super) fn kind_label(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Use => "Use",
        RelationKind::Context => "Context",
        RelationKind::Verify => "Verify",
        RelationKind::Trigger => "Trigger",
    }
}

pub(super) fn render<'a>(
    relations: impl Iterator<Item = CanvasRelation<'a>>,
    width: f64,
    height: f64,
    editable: bool,
    cx: &Context<WorkspaceCanvas>,
) -> (Option<AnyElement>, Vec<AnyElement>) {
    let mut curves = Vec::new();
    let mut labels = Vec::new();
    for CanvasRelation {
        id,
        relation,
        curve,
    } in relations
    {
        let Point { x, y } = curve.midpoint;
        if (0.0..width).contains(&x) && (0.0..height).contains(&y) {
            let label = relation
                .label
                .as_deref()
                .filter(|label| !label.trim().is_empty())
                .unwrap_or(kind_label(relation.kind));
            let content = if editable {
                let id = id.clone();
                bind_button_action(
                    Button::new(format!("edit-canvas-relation-{}", id.as_str()))
                        .label(label.to_owned())
                        .max_w(px(180.0)),
                    cx,
                    move |view, window, cx| {
                        cx.stop_propagation();
                        view.edit_relation(&id, window, cx);
                    },
                )
                .into_any_element()
            } else {
                div()
                    .px_1()
                    .rounded_sm()
                    .bg(cx.theme().background)
                    .text_color(cx.theme().foreground)
                    .text_xs()
                    .truncate()
                    .child(label.to_owned())
                    .into_any_element()
            };
            labels.push(
                div()
                    .id(format!("canvas-relation-{}", id.as_str()))
                    .absolute()
                    .left(px(x as f32 + 5.0))
                    .top(px(y as f32 + 4.0))
                    .max_w(px(180.0))
                    .child(content)
                    .into_any_element(),
            );
        }
        curves.push(curve);
    }
    if curves.is_empty() {
        return (None, labels);
    }
    let color = cx.theme().muted_foreground;
    let layer = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            // GPUI's stroked path uses a 16-bit vertex buffer. Batch nearby
            // work without making one dense canvas exhaust the shared path.
            for batch in curves.chunks(32) {
                paint_curves(bounds, batch, color, window);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element();
    (Some(layer), labels)
}

fn paint_curves(
    bounds: Bounds<Pixels>,
    curves: &[ConnectionCurve],
    color: Hsla,
    window: &mut Window,
) {
    let screen = |at: Point| bounds.origin + point(px(at.x as f32), px(at.y as f32));
    let mut path = PathBuilder::stroke(px(1.5));
    for curve in curves {
        path.move_to(screen(curve.start));
        for [a, b, end] in curve.segments {
            path.cubic_bezier_to(screen(end), screen(a), screen(b));
        }
        let [_, control, tip] = curve.segments[1];
        let dx = control.x - tip.x;
        let dy = control.y - tip.y;
        let length = dx.hypot(dy);
        if length > 0.0 {
            let (x, y) = (dx / length, dy / length);
            path.move_to(screen(Point {
                x: tip.x + 8.0 * x - 4.0 * y,
                y: tip.y + 8.0 * y + 4.0 * x,
            }));
            path.line_to(screen(tip));
            path.line_to(screen(Point {
                x: tip.x + 8.0 * x + 4.0 * y,
                y: tip.y + 8.0 * y - 4.0 * x,
            }));
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_desktop::CanvasViewport;
    use cate_model::{
        Canvas, CanvasNode, Dock, DockId, Document, NodeId, Panel, PanelId, PanelKind, Rect,
        Relation, RelationId,
    };

    #[test]
    #[ignore = "gap: canvas-browser-relation-findings-label"]
    fn a_browser_to_terminal_context_relation_labels_its_findings() {
        let browser = PanelId::new("source-browser").unwrap();
        let terminal = PanelId::new("destination-terminal").unwrap();
        let panel = |kind, title: &str| Panel {
            kind,
            title: title.into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let mut document = Document::default();
        document
            .panels
            .insert(browser.clone(), panel(PanelKind::Browser, "Browser"));
        document
            .panels
            .insert(terminal.clone(), panel(PanelKind::Terminal, "Agent"));
        let relation = Relation {
            from: browser.clone(),
            to: terminal.clone(),
            kind: RelationKind::Context,
            label: None,
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        let id = RelationId::new("page-findings").unwrap();
        document.relations.insert(id.clone(), relation);
        let node = |name, panel, x| {
            (
                NodeId::new(name).unwrap(),
                CanvasNode {
                    creation: 0,
                    rect: Rect {
                        x,
                        y: 0.0,
                        width: 400.0,
                        height: 300.0,
                    },
                    dock: Dock::Stack {
                        id: DockId::new(name).unwrap(),
                        panels: vec![panel],
                    },
                },
            )
        };
        let canvas = Canvas {
            nodes: [
                node("browser", browser.clone(), 0.0),
                node("agent", terminal.clone(), 500.0),
            ]
            .into_iter()
            .collect(),
        };
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1000.0, 500.0).unwrap();
        let relations: Vec<_> = viewport.visible_relations(&canvas, &document).collect();
        let [projected] = relations.as_slice() else {
            panic!("expected exactly one projected Browser-to-Terminal relation");
        };
        assert_eq!(projected.id, &id);
        assert_eq!(projected.relation.from, browser);
        assert_eq!(projected.relation.to, terminal);
        let label = kind_label(projected.relation.kind);
        assert!(
            label.contains("Send findings to"),
            "the Browser-to-Terminal context chip has the generic label {label:?}"
        );
    }
}
