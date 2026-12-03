//! Reproducible macOS application icon generated from the pinned brand logo.
//!
//! The layout follows the legacy generator: the logo spans 60% of the icon
//! width, centered on the dark application background.

use crate::Result;
use resvg::{tiny_skia, usvg};

pub(crate) const SOURCE: &str = "assets/brand/cate-logo.svg";
/// ICNS element types for PNG payloads and their pixel sizes.
const ELEMENTS: [(&[u8; 4], u32); 10] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic13", 256),
    (b"ic08", 256),
    (b"ic14", 512),
    (b"ic09", 512),
    (b"ic10", 1024),
];

fn render(tree: &usvg::Tree, size: u32) -> Result<Vec<u8>> {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("invalid icon size")?;
    pixmap.fill(tiny_skia::Color::from_rgba8(0x1e, 0x1e, 0x24, 0xff));
    let logo = tree.size();
    let width = (size as f32 * 0.6).round();
    let height = (width * logo.height() / logo.width()).round();
    let scale = (width / logo.width()).min(height / logo.height());
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
        ((size as f32 - width) / 2.0).floor(),
        ((size as f32 - height) / 2.0).floor(),
    );
    resvg::render(tree, transform, &mut pixmap.as_mut());
    Ok(pixmap.encode_png()?)
}

/// Encode the ICNS container for the given logo SVG bytes.
pub(crate) fn icns(svg: &[u8]) -> Result<Vec<u8>> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default())?;
    let mut body = Vec::new();
    for (kind, size) in ELEMENTS {
        let png = render(&tree, size)?;
        body.extend_from_slice(kind);
        body.extend_from_slice(&u32::try_from(png.len() + 8)?.to_be_bytes());
        body.extend_from_slice(&png);
    }
    let mut icns = b"icns".to_vec();
    icns.extend_from_slice(&u32::try_from(body.len() + 8)?.to_be_bytes());
    icns.extend_from_slice(&body);
    Ok(icns)
}

/// Generate the icon from the checkout's pinned logo and check its pinned digest.
pub(crate) fn app_icon() -> Result<Vec<u8>> {
    let svg = std::fs::read(crate::root().join(SOURCE))?;
    let icns = icns(&svg)?;
    let expected = crate::json_file("config/macos-release.json")?["app_icon_sha256"]
        .as_str()
        .ok_or("config/macos-release.json lacks app_icon_sha256")?
        .to_owned();
    let actual = cate_foundation::sha256_hex(&icns);
    if actual != expected {
        return Err(format!(
            "generated app icon {actual} differs from the pinned {expected}; review the logo or renderer change and update config/macos-release.json"
        )
        .into());
    }
    Ok(icns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_generation_is_reproducible_and_matches_its_pin() {
        let first = app_icon().unwrap();
        let svg = std::fs::read(crate::root().join(SOURCE)).unwrap();
        assert_eq!(icns(&svg).unwrap(), first);
        assert_eq!(&first[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(first[4..8].try_into().unwrap()) as usize,
            first.len()
        );
        // Every element is a PNG of the declared size.
        let mut offset = 8;
        for (kind, size) in ELEMENTS {
            assert_eq!(&first[offset..offset + 4], kind);
            let length = u32::from_be_bytes(first[offset + 4..offset + 8].try_into().unwrap());
            let png = &first[offset + 8..offset + length as usize];
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), size);
            assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), size);
            offset += length as usize;
        }
        assert_eq!(offset, first.len());
        let changed = String::from_utf8(svg)
            .unwrap()
            .replacen("fill=\"white\"", "fill=\"red\"", 1);
        assert_ne!(icns(changed.as_bytes()).unwrap(), first);
    }
}
