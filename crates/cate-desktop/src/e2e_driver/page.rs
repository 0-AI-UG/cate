//! The web page GPUI drew, read from the frame it hands to the GPU, so also
//! while the display sleeps.

use super::colors;
use cate_desktop::e2e_channel::driver::DrawnPicture;
use cate_desktop::e2e_channel::driver::PAGES_DRAWN;
use gpui_kit::{PaintSurface, ScaledPixels, Window, point};
use objc2_app_kit::NSWindow;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA,
};
use std::sync::atomic::Ordering;

/// The page at this point of the window with its color there.
pub(super) fn drawn(
    window: &NSWindow,
    at: (f64, f64),
) -> Result<Option<(DrawnPicture, String)>, String> {
    colors::read(window, |window| page_at(window, at))?
}

/// The whole picture of the page at this point.
pub(super) fn png(window: &NSWindow, at: (f64, f64)) -> Result<Vec<u8>, String> {
    colors::read(window, |window| {
        let page = surface(window, at).ok_or("no page is drawn there")?;
        encode(&page.image_buffer)
    })?
}

fn page_at(window: &Window, (x, y): (f64, f64)) -> Result<Option<(DrawnPicture, String)>, String> {
    let scale = window.scale_factor();
    let points = |value: ScaledPixels| f64::from(value.0 / scale);
    let at = point(
        ScaledPixels(x as f32 * scale),
        ScaledPixels(y as f32 * scale),
    );
    let Some(page) = surface(window, (x, y)) else {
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
            pages_drawn: PAGES_DRAWN.load(Ordering::Relaxed),
        },
        color,
    )))
}

/// The solid areas GPUI draws after the page at this point, translucent ones
/// too.
pub(super) fn over(window: &NSWindow, at: (f64, f64)) -> Result<Vec<String>, String> {
    super::colors::read(window, |window| over_at(window, at))?
}

fn over_at(window: &Window, (x, y): (f64, f64)) -> Result<Vec<String>, String> {
    let scale = window.scale_factor();
    let at = point(
        ScaledPixels(x as f32 * scale),
        ScaledPixels(y as f32 * scale),
    );
    let page = surface(window, (x, y)).ok_or("no page is drawn there")?;
    let mut over: Vec<_> = (window.rendered_scene().quads.iter())
        .filter(|quad| quad.order > page.order)
        .filter(|quad| {
            quad.bounds
                .intersect(&quad.content_mask.bounds)
                .contains(&at)
        })
        .filter_map(|quad| Some((quad.order, quad.background.as_solid()?)))
        .filter(|(_, color)| color.a > 0.0)
        .collect();
    over.sort_by_key(|(order, _)| *order);
    let color = |(_, color): (_, gpui_kit::Hsla)| format!("#{:08x}", u32::from(color.to_rgb()));
    Ok(over.into_iter().map(color).collect())
}

fn surface(window: &Window, (x, y): (f64, f64)) -> Option<&PaintSurface> {
    let scale = window.scale_factor();
    let at = point(
        ScaledPixels(x as f32 * scale),
        ScaledPixels(y as f32 * scale),
    );
    window.rendered_scene().surfaces.iter().rev().find(|page| {
        page.bounds
            .intersect(&page.content_mask.bounds)
            .contains(&at)
    })
}

fn encode(buffer: &CVPixelBuffer) -> Result<Vec<u8>, String> {
    let (width, height) = (
        CVPixelBufferGetWidth(buffer),
        CVPixelBufferGetHeight(buffer),
    );
    let mut pixels = Vec::with_capacity(width * height * 3);
    read(buffer, |base, stride| {
        for row in 0..height {
            // SAFETY: Each row holds `width` pixels of four bytes.
            let row = unsafe { std::slice::from_raw_parts(base.add(row * stride), width * 4) };
            for pixel in row.as_chunks::<4>().0 {
                pixels.extend([pixel[2], pixel[1], pixel[0]]);
            }
        }
    })?;
    let mut png = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut png,
        &pixels,
        width as u32,
        height as u32,
        image::ExtendedColorType::Rgb8,
        image::ImageFormat::Png,
    )
    .map_err(|error| error.to_string())?;
    Ok(png.into_inner())
}

fn color(buffer: &CVPixelBuffer, column: usize, row: usize) -> Result<String, String> {
    let [blue, green, red, _] = read(buffer, |base, stride| {
        // SAFETY: The caller keeps the pixel inside its rows and columns of
        // four bytes.
        unsafe { base.add(row * stride + column * 4).cast::<[u8; 4]>().read() }
    })?;
    Ok(format!("#{red:02x}{green:02x}{blue:02x}"))
}

/// Gives the first byte and the length of a row, while the buffer is locked.
fn read<T>(
    buffer: &CVPixelBuffer,
    pixels: impl FnOnce(*const u8, usize) -> T,
) -> Result<T, String> {
    if CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA {
        return Err("the page picture has an unknown pixel format".into());
    }
    // SAFETY: The buffer stays locked for reading around the access.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return Err("the page picture is not readable".into());
        }
        let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
        let read = (!base.is_null()).then(|| pixels(base, CVPixelBufferGetBytesPerRow(buffer)));
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        read.ok_or_else(|| "the page picture has no pixels".into())
    }
}
