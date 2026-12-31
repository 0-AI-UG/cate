//! The screen-space grid shared by Canvas and Welcome.

use crate::native_ui::design::CateTheme;
use cate_desktop::CanvasGridStyle;
use cate_model::{Point, canvas::grid_screen_step};
use gpui_kit::{AnyElement, Bounds, IntoElement, Styled, canvas, fill, point, px, size};

/// First line position at or after the scene edge for a camera origin.
fn first_line(origin: f64, zoom: f64, step: f64) -> f64 {
    (-origin * zoom).rem_euclid(step)
}

pub(in crate::native_ui) fn render(
    origin: Point,
    zoom: f64,
    style: CanvasGridStyle,
    percent: u8,
    theme: &CateTheme,
) -> Option<AnyElement> {
    let color = match style {
        CanvasGridStyle::Dots => theme.app.grid_dot,
        CanvasGridStyle::Lines => theme.app.grid_line,
        CanvasGridStyle::None => return None,
    }
    .opacity(f32::from(percent) / 100.0);
    let step = grid_screen_step(zoom)?;
    let (first_x, first_y) = (
        first_line(origin.x, zoom, step) as f32,
        first_line(origin.y, zoom, step) as f32,
    );
    let step = step as f32;
    Some(
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<gpui_kit::Pixels>, (), window, _| {
                let (width, height) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
                if style == CanvasGridStyle::Dots {
                    // Legacy paints a one-point radius dot at each cell's center.
                    let mut y = (first_y + step / 2.0).rem_euclid(step) - step;
                    while y < height + 1.0 {
                        let mut x = (first_x + step / 2.0).rem_euclid(step) - step;
                        while x < width + 1.0 {
                            if x > -1.0 && y > -1.0 {
                                let mut dot = fill(
                                    Bounds::new(
                                        point(
                                            bounds.origin.x + px(x - 1.0),
                                            bounds.origin.y + px(y - 1.0),
                                        ),
                                        size(px(2.0), px(2.0)),
                                    ),
                                    color,
                                );
                                dot.corner_radii = px(1.0).into();
                                window.paint_quad(dot);
                            }
                            x += step;
                        }
                        y += step;
                    }
                    return;
                }
                let mut x = first_x;
                while x < width {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.origin.x + px(x), bounds.origin.y),
                            size(px(1.0), bounds.size.height),
                        ),
                        color,
                    ));
                    x += step;
                }
                let mut y = first_y;
                while y < height {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.origin.x, bounds.origin.y + px(y)),
                            size(bounds.size.width, px(1.0)),
                        ),
                        color,
                    ));
                    y += step;
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_follow_the_camera_origin() {
        assert_eq!(first_line(0.0, 1.0, 20.0), 0.0);
        // The camera moved 5 units right, so lines shift 5 points left.
        assert_eq!(first_line(5.0, 1.0, 20.0), 15.0);
        assert_eq!(first_line(-5.0, 2.0, 40.0), 10.0);
    }

    #[test]
    fn a_pan_keeps_the_grid_in_phase_across_the_full_scene() {
        for zoom in [0.25, 0.65, 1.0, 1.23, 1.0007812499] {
            let step = grid_screen_step(zoom).unwrap();
            let mut reference_step = 20.0 * zoom;
            while reference_step < 16.0 {
                reference_step *= 2.0;
            }
            assert_eq!(step, reference_step);
            for (x, y) in [
                (19.99, -20.01),
                (20.01, -19.99),
                (-100_023.0, 999_999.0),
                (-100_023.5, 99_999.25),
                (0.5, -0.5),
            ] {
                for (offset, extent) in [(x, 800.0), (y, 600.0)] {
                    // Convert the legacy screen offset to our camera origin.
                    let first = first_line(-offset / zoom, zoom, step);
                    assert!((0.0..step).contains(&first));
                    let periods = (first - offset) / step;
                    assert!((periods - periods.round()).abs() < 1e-8);
                    let last = first + ((extent - first) / step).ceil() * step - step;
                    assert!(last < extent && last + step >= extent - 1e-8);
                }
            }
        }
    }
}
