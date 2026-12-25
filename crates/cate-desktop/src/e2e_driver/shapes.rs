//! The areas, shadows, lines and letters GPUI drew, read from the frame it hands to the
//! GPU, so also while the display sleeps. They are not checked for cover.

use super::colors;
use cate_desktop::e2e_channel::driver::{DrawnShape, ShapeKind};
use gpui_kit::{Bounds, Hsla, ScaledPixels, Window};
use objc2_app_kit::NSWindow;

pub(super) fn drawn(window: &NSWindow) -> Result<Vec<DrawnShape>, String> {
    colors::read(window, shapes_in)
}

/// The visible letters and plain icons, in the order they were drawn.
pub(super) fn letters(window: &NSWindow) -> Result<Vec<DrawnShape>, String> {
    colors::read(window, |window| {
        let scene = window.rendered_scene();
        let plain = scene.monochrome_sprites.iter();
        let plain = plain.map(|letter| {
            let mask = letter.content_mask.bounds;
            (letter.order, letter.bounds, mask, letter.color)
        });
        let smoothed = scene.subpixel_sprites.iter();
        let smoothed = smoothed.map(|letter| {
            let mask = letter.content_mask.bounds;
            (letter.order, letter.bounds, mask, letter.color)
        });
        let mut letters: Vec<_> = plain.chain(smoothed).collect();
        letters.sort_by_key(|(order, ..)| *order);
        letters
            .into_iter()
            .filter_map(|(_, bounds, mask, color)| {
                shape(window, ShapeKind::Letter, bounds, mask, color)
            })
            .collect()
    })
}

fn shape(
    window: &Window,
    kind: ShapeKind,
    bounds: Bounds<ScaledPixels>,
    mask: Bounds<ScaledPixels>,
    color: Hsla,
) -> Option<DrawnShape> {
    let points = |value: ScaledPixels| f64::from(value.0 / window.scale_factor());
    let seen = bounds.intersect(&mask);
    (color.a > 0.0 && !seen.is_empty()).then(|| DrawnShape {
        kind,
        x: points(seen.origin.x),
        y: points(seen.origin.y),
        width: points(seen.size.width),
        height: points(seen.size.height),
        color: format!("#{:08x}", u32::from(color.to_rgb())),
    })
}

fn shapes_in(window: &Window) -> Vec<DrawnShape> {
    let scene = window.rendered_scene();
    let shape = |kind, bounds, mask, color| shape(window, kind, bounds, mask, color);
    let areas = scene.quads.iter().filter_map(|quad| {
        let color = quad.background.as_solid()?;
        shape(
            ShapeKind::Area,
            quad.bounds,
            quad.content_mask.bounds,
            color,
        )
    });
    let shadows = scene.shadows.iter().filter_map(|shadow| {
        let mask = shadow.content_mask.bounds;
        shape(ShapeKind::Shadow, shadow.bounds, mask, shadow.color)
    });
    let paths = scene.paths.iter().filter_map(|path| {
        let color = path.color.as_solid()?;
        shape(
            ShapeKind::Path,
            path.bounds,
            path.content_mask.bounds,
            color,
        )
    });
    shadows.chain(areas).chain(paths).collect()
}
