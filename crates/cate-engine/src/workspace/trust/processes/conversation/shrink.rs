//! An image at the size a chat previews it, so a phone does not wait for a
//! whole screenshot. Best effort: a small file, another format, or one that
//! cannot be read goes as it is.

use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, Limits,
    codecs::{jpeg, png},
    imageops,
};
use std::{
    io::Cursor,
    sync::{Mutex, PoisonError},
};

/// Files up to this size are sent whole.
const SMALL_BYTES: usize = 150 * 1024;
/// Larger ones are not decoded: four bytes each.
const MAX_PIXELS: u64 = 50_000_000;
const QUALITY: u8 = 80;

/// One at a time: a chat asks for all its images at once.
static SHRINKING: Mutex<()> = Mutex::new(());

/// `bytes` with a longer side of at most `max_pixels`, when that is smaller.
/// Blocking.
pub(super) fn shrink(bytes: Vec<u8>, max_pixels: u32) -> Vec<u8> {
    if bytes.len() <= SMALL_BYTES || max_pixels == 0 {
        return bytes;
    }
    let _one = SHRINKING.lock().unwrap_or_else(PoisonError::into_inner);
    match smaller(&bytes, max_pixels) {
        Some(small) if small.len() < bytes.len() => small,
        _ => bytes,
    }
}

fn smaller(bytes: &[u8], max_pixels: u32) -> Option<Vec<u8>> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Png => scaled(
            png::PngDecoder::with_limits(Cursor::new(bytes), limits()).ok()?,
            max_pixels,
        ),
        ImageFormat::Jpeg => {
            let mut decoder = jpeg::JpegDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits()).ok()?;
            scaled(decoder, max_pixels)
        }
        _ => None,
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 8);
    limits
}

fn scaled(mut decoder: impl ImageDecoder, max_pixels: u32) -> Option<Vec<u8>> {
    let (width, height) = decoder.dimensions();
    let longer = width.max(height);
    if longer <= max_pixels || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    // A photo's EXIF says which way up it is, its profile what its colors are.
    let exif = decoder.exif_metadata().ok().flatten();
    let profile = decoder.icc_profile().ok().flatten();
    let side = |side: u32| {
        let scaled = (u64::from(side) * u64::from(max_pixels)).div_ceil(u64::from(longer));
        u32::try_from(scaled).unwrap_or(max_pixels).max(1)
    };
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let small = imageops::thumbnail(&image.into_rgba8(), side(width), side(height));
    let mut out = Vec::new();
    if small.pixels().all(|pixel| pixel.0[3] == 255) {
        let mut encoder = jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY);
        if let Some(exif) = exif {
            encoder.set_exif_metadata(exif).ok()?;
        }
        if let Some(profile) = profile {
            encoder.set_icc_profile(profile).ok()?;
        }
        DynamicImage::ImageRgba8(small)
            .into_rgb8()
            .write_with_encoder(encoder)
            .ok()?;
    } else {
        small
            .write_with_encoder(png::PngEncoder::new(&mut out))
            .ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    /// Noise, which does not compress: over the size that is sent whole.
    fn noise(width: u32, height: u32, alpha: u8) -> RgbaImage {
        let mut seed = 1u32;
        RgbaImage::from_fn(width, height, |_, _| {
            let mut next = || {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) as u8
            };
            image::Rgba([next(), next(), next(), alpha])
        })
    }

    fn png(width: u32, height: u32, alpha: u8) -> Vec<u8> {
        let mut out = Vec::new();
        noise(width, height, alpha)
            .write_with_encoder(png::PngEncoder::new(&mut out))
            .unwrap();
        out
    }

    #[test]
    fn a_large_image_comes_small_and_keeps_its_shape_transparency_and_way_up() {
        let small = shrink(png(1200, 600, 255), 300);
        assert_eq!(image::guess_format(&small).unwrap(), ImageFormat::Jpeg);
        let read = image::load_from_memory(&small).unwrap();
        assert_eq!((read.width(), read.height()), (300, 150));

        let small = shrink(png(800, 800, 128), 200);
        assert_eq!(image::guess_format(&small).unwrap(), ImageFormat::Png);
        let read = image::load_from_memory(&small).unwrap().into_rgba8();
        assert_eq!((read.width(), read.get_pixel(0, 0).0[3]), (200, 128));

        // Turned a quarter, as a phone's camera says it.
        let exif = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        let mut photo = Vec::new();
        let mut encoder = jpeg::JpegEncoder::new_with_quality(&mut photo, 90);
        encoder.set_exif_metadata(exif.clone()).unwrap();
        DynamicImage::ImageRgba8(noise(1000, 800, 255))
            .into_rgb8()
            .write_with_encoder(encoder)
            .unwrap();
        let small = shrink(photo, 200);
        let mut decoder = jpeg::JpegDecoder::new(Cursor::new(&small)).unwrap();
        assert_eq!(decoder.dimensions(), (200, 160));
        assert_eq!(decoder.exif_metadata().unwrap(), Some(exif));
    }

    #[test]
    fn what_is_small_damaged_or_of_another_format_goes_whole() {
        let mut damaged = png(400, 400, 255);
        damaged.truncate(200_000);
        for file in [
            png(20, 20, 255),
            png(400, 400, 255),
            damaged,
            vec![7; 200_000],
        ] {
            assert_eq!(shrink(file.clone(), 400), file);
        }
        let mut damaged = png(400, 400, 255);
        damaged.truncate(200_000);
        assert_eq!(shrink(damaged.clone(), 100), damaged);
    }
}
