//! The screen-space canvas grid, drawn as one-point lines that move with the
//! camera. Ported from the legacy CanvasGrid "lines" style.

use cate_model::{Point, canvas::grid_screen_step};
use gpui_kit::{AnyElement, Bounds, Hsla, IntoElement, Styled, canvas, fill, point, px, size};

/// First line position at or after the scene edge for a camera origin.
fn first_line(origin: f64, zoom: f64, step: f64) -> f64 {
    (-origin * zoom).rem_euclid(step)
}

pub(super) fn render(origin: Point, zoom: f64, color: Hsla) -> Option<AnyElement> {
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
}
