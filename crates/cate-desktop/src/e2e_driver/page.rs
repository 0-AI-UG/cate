//! The web page GPUI drew, read from the frame it hands to the GPU, so also
//! while the display sleeps.

use super::colors;
use cate_desktop::e2e_channel::driver::DrawnPicture;
use gpui_kit::{ScaledPixels, Window, point};
use objc2_app_kit::NSWindow;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA,
};

/// The page at this point of the window with its color there.
pub(super) fn drawn(
    window: &NSWindow,
    at: (f64, f64),
) -> Result<Option<(DrawnPicture, String)>, String> {
    colors::read(window, |window| page_at(window, at))?
}

fn page_at(window: &Window, (x, y): (f64, f64)) -> Result<Option<(DrawnPicture, String)>, String> {
    let scale = window.scale_factor();
    let points = |value: ScaledPixels| f64::from(value.0 / scale);
    let at = point(
        ScaledPixels(x as f32 * scale),
        ScaledPixels(y as f32 * scale),
    );
    let scene = window.rendered_scene();
    let Some(page) = scene.surfaces.iter().rev().find(|page| {
        page.bounds
            .intersect(&page.content_mask.bounds)
            .contains(&at)
    }) else {
        return Ok(None);
    };
    let (origin, size) = (page.bounds.origin, page.bounds.size);
    let fraction = |at: ScaledPixels, origin: ScaledPixels, extent: ScaledPixels| {
        f64::from((at.0 - origin.0) / extent.0)
    };
    let buffer = &*page.image_buffer;
    let (width, height) = (
        CVPixelBufferGetWidth(buffer),
        CVPixelBufferGetHeight(buffer),
    );
    let column = (fraction(at.x, origin.x, size.width) * width as f64) as usize;
    let row = (fraction(at.y, origin.y, size.height) * height as f64) as usize;
    let color = color(buffer, column.min(width - 1), row.min(height - 1))?;
    Ok(Some((
        DrawnPicture {
            x: points(origin.x),
            y: points(origin.y),
            width: points(size.width),
            height: points(size.height),
            pixels: (width as i32, height as i32),
        },
        color,
    )))
}

fn color(buffer: &CVPixelBuffer, column: usize, row: usize) -> Result<String, String> {
    if CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA {
        return Err("the page picture has an unknown pixel format".into());
    }
    // SAFETY: The buffer stays locked for reading around the access, and the
    // caller keeps the pixel inside its rows and columns of four bytes.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return Err("the page picture is not readable".into());
        }
        let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
        let pixel = (!base.is_null()).then(|| {
            base.add(row * CVPixelBufferGetBytesPerRow(buffer) + column * 4)
                .cast::<[u8; 4]>()
                .read()
        });
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        let [blue, green, red, _] = pixel.ok_or("the page picture has no pixels")?;
        Ok(format!("#{red:02x}{green:02x}{blue:02x}"))
    }
}
