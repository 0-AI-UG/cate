//! The pictures GPUI drew, read from the frame it hands to the GPU, so also
//! while the display sleeps. A picture is known by its size in pixels.

use super::colors;
use cate_desktop::e2e_channel::driver::DrawnPicture;
use gpui_kit::Window;
use objc2_app_kit::NSWindow;

/// Every picture in the window but those lying whole behind one opaque area.
pub(super) fn drawn(window: &NSWindow) -> Result<Vec<DrawnPicture>, String> {
    colors::read(window, pictures_in)
}

fn pictures_in(window: &Window) -> Vec<DrawnPicture> {
    let points = |value: gpui_kit::ScaledPixels| f64::from(value.0 / window.scale_factor());
    let scene = window.rendered_scene();
    let covers = |order, part: &gpui_kit::Bounds<_>| {
        scene.quads.iter().any(|quad| {
            quad.order > order
                && quad
                    .background
                    .as_solid()
                    .is_some_and(|color| color.is_opaque())
                && quad
                    .bounds
                    .intersect(&quad.content_mask.bounds)
                    .intersect(part)
                    == *part
        })
    };
    let pictures = scene.polychrome_sprites.iter().filter_map(|sprite| {
        let part = sprite.bounds.intersect(&sprite.content_mask.bounds);
        let visible = sprite.opacity > 0.0 && !part.is_empty() && !covers(sprite.order, &part);
        visible.then(|| DrawnPicture {
            x: points(sprite.bounds.origin.x),
            y: points(sprite.bounds.origin.y),
            width: points(sprite.bounds.size.width),
            height: points(sprite.bounds.size.height),
            pixels: (
                sprite.tile.bounds.size.width.0,
                sprite.tile.bounds.size.height.0,
            ),
            pages_drawn: 0,
        })
    });
    pictures.collect()
}
