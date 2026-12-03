//! The daily per-agent chart (legacy `UsageChart`): layered smooth area
//! series measured from zero, a 1/2/5 scale and a hover readout.

use super::summary::{Metric, Summary, micros_to_usd, nice_scale};
use crate::native_ui::{agent_spawn::agent_logo, design::ActiveCateTheme};
use cate_model::AgentProvider;
use gpui_kit::{
    AnyElement, App, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Window, canvas, div, img,
    point, prelude::*, px, rgb,
};

const PLOT_HEIGHT: f32 = 224.0;
const PLOT_TOP: f32 = 8.0;
const TICK_COUNT: u32 = 4;

/// The legacy series colour of an agent.
pub(super) fn agent_color(provider: AgentProvider, cx: &App) -> Hsla {
    let theme = &cx.cate().app;
    match provider {
        AgentProvider::Codex => theme.text_primary,
        AgentProvider::ClaudeCode => rgb(0xd97757).into(),
        AgentProvider::Grok => theme.canvas.blend(theme.text_primary.opacity(0.72)),
        AgentProvider::OpenCode => rgb(0x5b9cf5).into(),
        AgentProvider::Kiro => rgb(0x9046ff).into(),
        AgentProvider::Pi => rgb(0xe8a33d).into(),
        AgentProvider::Cursor => theme.text_secondary,
    }
}

/// One value per day per active agent, in the metric's display unit.
fn series(summary: &Summary, metric: Metric) -> Vec<Vec<f64>> {
    (0..summary.agents.len())
        .map(|agent| {
            summary
                .daily
                .iter()
                .map(|day| {
                    let value = metric.of(&day[agent]);
                    match metric {
                        Metric::Cost => micros_to_usd(value),
                        Metric::Tokens => value as f64,
                    }
                })
                .collect()
        })
        .collect()
}

/// Shape-preserving cubic tangents that cannot overshoot spiky usage.
fn monotone_tangents(points: &[(f32, f32)]) -> Vec<f32> {
    let n = points.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let slopes: Vec<f32> = points
        .windows(2)
        .map(|pair| {
            let dx = pair[1].0 - pair[0].0;
            if dx == 0.0 {
                0.0
            } else {
                (pair[1].1 - pair[0].1) / dx
            }
        })
        .collect();
    let mut t = vec![0.0; n];
    t[0] = slopes[0];
    t[n - 1] = slopes[n - 2];
    for i in 1..n - 1 {
        t[i] = if slopes[i - 1] * slopes[i] <= 0.0 {
            0.0
        } else {
            (slopes[i - 1] + slopes[i]) / 2.0
        };
    }
    for i in 0..n - 1 {
        if slopes[i] == 0.0 {
            t[i] = 0.0;
            t[i + 1] = 0.0;
            continue;
        }
        let a = t[i] / slopes[i];
        let b = t[i + 1] / slopes[i];
        let m = a * a + b * b;
        if m > 9.0 {
            let s = 3.0 / m.sqrt();
            t[i] = s * a * slopes[i];
            t[i + 1] = s * b * slopes[i];
        }
    }
    t
}

fn curve(path: &mut PathBuilder, points: &[(f32, f32)], origin: gpui_kit::Point<Pixels>) {
    let at = |x: f32, y: f32| origin + point(px(x), px(y));
    let t = monotone_tangents(points);
    for i in 0..points.len().saturating_sub(1) {
        let (from, to) = (points[i], points[i + 1]);
        let dx = to.0 - from.0;
        path.cubic_bezier_to(
            at(to.0, to.1),
            at(from.0 + dx / 3.0, from.1 + t[i] * dx / 3.0),
            at(to.0 - dx / 3.0, to.1 - t[i + 1] * dx / 3.0),
        );
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    values: &[Vec<f64>],
    colors: &[Hsla],
    max: f64,
    ticks: &[f64],
    grid: Hsla,
    window: &mut Window,
) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    let to_y = |value: f64| {
        if max <= 0.0 {
            height
        } else {
            height - (value / max) as f32 * (height - PLOT_TOP)
        }
    };
    for tick in ticks {
        let mut line = PathBuilder::stroke(px(1.0));
        let y = to_y(*tick).min(height - 0.5);
        line.move_to(bounds.origin + point(px(0.0), px(y)));
        line.line_to(bounds.origin + point(px(width), px(y)));
        if let Ok(line) = line.build() {
            window.paint_path(line, grid);
        }
    }
    // Heavier series first so a lighter one is not buried; fills before
    // strokes so no area covers another series' line.
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| {
        let total = |index: usize| values[index].iter().sum::<f64>();
        total(*b).total_cmp(&total(*a))
    });
    let columns = values.first().map_or(0, Vec::len);
    if columns == 0 {
        return;
    }
    let step = width / columns as f32;
    let points = |series: &[f64]| -> Vec<(f32, f32)> {
        series
            .iter()
            .enumerate()
            .map(|(index, value)| ((index as f32 + 0.5) * step, to_y(*value)))
            .collect()
    };
    for &index in &order {
        let points = points(&values[index]);
        let mut area = PathBuilder::fill();
        area.move_to(bounds.origin + point(px(points[0].0), px(height)));
        area.line_to(bounds.origin + point(px(points[0].0), px(points[0].1)));
        curve(&mut area, &points, bounds.origin);
        area.line_to(bounds.origin + point(px(points[points.len() - 1].0), px(height)));
        area.close();
        if let Ok(area) = area.build() {
            window.paint_path(area, colors[index].opacity(0.12));
        }
    }
    for &index in &order {
        let points = points(&values[index]);
        let mut line = PathBuilder::stroke(px(2.0));
        line.move_to(bounds.origin + point(px(points[0].0), px(points[0].1)));
        curve(&mut line, &points, bounds.origin);
        if let Ok(line) = line.build() {
            window.paint_path(line, colors[index]);
        }
    }
}

/// The chart, with `hover` the hovered day index and `on_hover` the setter.
pub(super) fn render(
    summary: &Summary,
    metric: Metric,
    hover: Option<usize>,
    on_hover: impl Fn(Option<usize>, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = &cx.cate().app;
    let values = series(summary, metric);
    let peak = values.iter().flatten().copied().fold(0.0_f64, f64::max);
    let (max, ticks) = nice_scale(peak, TICK_COUNT);
    let colors: Vec<Hsla> = summary
        .agents
        .iter()
        .map(|(agent, _)| agent_color(*agent, cx))
        .collect();
    let days = summary.days.len();
    let label_top = |tick: f64| {
        if max <= 0.0 {
            PLOT_HEIGHT
        } else {
            PLOT_HEIGHT - (tick / max) as f32 * (PLOT_HEIGHT - PLOT_TOP)
        }
    };
    let axis = div()
        .relative()
        .h(px(PLOT_HEIGHT))
        .w(px(56.0))
        .flex_none()
        .children(ticks.iter().map(|tick| {
            div()
                .absolute()
                .right_0()
                .top(px(label_top(*tick) - 7.0))
                .text_size(px(10.0))
                .text_color(theme.text_muted)
                .child(if *tick == 0.0 {
                    "0".to_owned()
                } else {
                    metric.format(*tick)
                })
        }));
    let grid = theme.border_subtle;
    let painted = {
        let (values, colors, ticks) = (values.clone(), colors.clone(), ticks.clone());
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                paint(bounds, &values, &colors, max, &ticks, grid, window);
            },
        )
        .absolute()
        .inset_0()
    };
    let hover_targets = div()
        .absolute()
        .inset_0()
        .flex()
        .children((0..days).map(|day| {
            let on_hover = on_hover.clone();
            div()
                .id(("usage-chart-day", day))
                .flex_1()
                .h_full()
                .when(hover == Some(day), |column| {
                    column.child(
                        div()
                            .mx_auto()
                            .mt(px(PLOT_TOP))
                            .w(px(1.0))
                            .h(px(PLOT_HEIGHT - PLOT_TOP))
                            .bg(theme.text_muted),
                    )
                })
                // Entering a day selects it; leaving the plot clears it, so
                // the order of neighbouring days' events cannot.
                .on_hover(move |hovered, window, cx| {
                    if *hovered {
                        on_hover(Some(day), window, cx);
                    }
                })
        }));
    let tooltip = hover.filter(|day| *day < days).map(|day| {
        let row = &summary.daily[day];
        let total: u64 = row.iter().map(|totals| metric.of(totals)).sum();
        let shown = |value: u64| match metric {
            Metric::Cost => metric.format(micros_to_usd(value)),
            Metric::Tokens => metric.format(value as f64),
        };
        let fraction = (day as f32 + 0.5) / days as f32;
        let tip = div()
            .absolute()
            .top(px(PLOT_TOP + 4.0))
            .min_w(px(144.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .shadow_lg()
            .px(px(10.0))
            .py(px(8.0))
            .text_size(px(12.0))
            .child(
                div()
                    .mb_1()
                    .text_color(theme.text_muted)
                    .child(summary.slot_label(day)),
            )
            .children(summary.agents.iter().zip(row).map(|((agent, _), totals)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_color(theme.text_muted)
                            .child(img(agent_logo(*agent)).size(px(12.0)).flex_none())
                            .child(agent.definition().display_name),
                    )
                    .child(
                        div()
                            .text_color(theme.text_primary)
                            .child(shown(metric.of(totals))),
                    )
            }))
            .child(
                div()
                    .mt_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .justify_between()
                    .gap_3()
                    .child(div().text_color(theme.text_muted).child("Total"))
                    .child(div().text_color(theme.text_primary).child(shown(total))),
            );
        // Keep the readout on the side with room.
        if fraction <= 0.5 {
            tip.left(gpui_kit::relative(fraction)).ml(px(12.0))
        } else {
            tip.right(gpui_kit::relative(1.0 - fraction)).mr(px(12.0))
        }
    });
    let plot = div()
        .id("usage-chart")
        .relative()
        .flex_1()
        .h(px(PLOT_HEIGHT))
        .child(painted)
        .child(hover_targets)
        .children(tooltip)
        .on_hover({
            let on_hover = on_hover.clone();
            move |hovered, window, cx| {
                if !hovered {
                    on_hover(None, window, cx);
                }
            }
        });
    let label = |index: Option<usize>| {
        div().child(index.map_or_else(String::new, |index| {
            summary.slot_label(index).to_uppercase()
        }))
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().flex().gap_2().child(axis).child(plot))
        .child(
            div()
                .flex()
                .justify_between()
                .pl(px(64.0))
                .text_size(px(10.0))
                .text_color(theme.text_muted)
                .child(label((days > 0).then_some(0)))
                .child(label((days > 0).then_some(days / 2)))
                .child(label(days.checked_sub(1))),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tangents_flatten_at_turning_points_and_do_not_overshoot() {
        let t = monotone_tangents(&[(0.0, 10.0), (1.0, 0.0), (2.0, 10.0)]);
        assert_eq!(t[1], 0.0);
        let flat = monotone_tangents(&[(0.0, 5.0), (1.0, 5.0), (2.0, 0.0)]);
        assert_eq!(flat[0], 0.0);
        assert_eq!(flat[1], 0.0);
        assert_eq!(monotone_tangents(&[(0.0, 1.0)]), vec![0.0]);
    }
}
