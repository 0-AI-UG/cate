use std::sync::Arc;
use webrender_api::{
    ColorU, FontInstanceFlags, FontInstanceKey, FontKey, FontRenderMode, IdNamespace,
    NativeFontHandle, units::DevicePoint,
};
use wr_glyph_rasterizer::{
    BaseFontInstance, FontInstance, GlyphKey, SubpixelDirection, platform::font::FontContext,
};

fn main() {
    let namespace = IdNamespace(0);
    let key = FontKey::new(namespace, 0);
    let mut context = FontContext::new();
    context.add_native_font(
        &key,
        NativeFontHandle {
            name: "Helvetica".into(),
            path: String::new(),
        },
    );
    let index = context
        .get_glyph_index(key, 'A')
        .expect("system font glyph A");
    let base = BaseFontInstance::new(
        FontInstanceKey::new(namespace, 1),
        key,
        32.0,
        None,
        None,
        Vec::new(),
    );
    let font = FontInstance::new(
        Arc::new(base),
        ColorU::new(0, 0, 0, 255),
        FontRenderMode::Alpha,
        FontInstanceFlags::empty(),
    );
    let key = GlyphKey::new(
        index,
        DevicePoint::new(0.0, 0.0),
        SubpixelDirection::Horizontal,
    );
    let glyph = context
        .rasterize_glyph(&font, &key)
        .expect("native system glyph raster");
    assert!(glyph.width > 0 && glyph.height > 0);
    let populated_bytes = glyph.bytes.iter().filter(|byte| **byte != 0).count();
    assert!(populated_bytes > 0);
    println!(
        "CoreText glyph index {index}, {}x{}, {} bytes, {populated_bytes} nonzero",
        glyph.width,
        glyph.height,
        glyph.bytes.len(),
    );
}
