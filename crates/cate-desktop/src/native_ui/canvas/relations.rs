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
