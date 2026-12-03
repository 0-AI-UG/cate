use super::{FilePath, RowMenuItem, clipboard_text, within};
use crate::native_ui::{editor_preview_resources::image_format, repository::file_path_label};

#[test]
fn file_ancestry_matches_whole_segments_in_the_runtime_encoding() {
    let text = |path: &str| FilePath::Utf8(path.into());
    let unix = |path: &[u8]| FilePath::UnixBytes(path.to_vec());
    let windows = |path: &str| FilePath::WindowsUtf16(path.encode_utf16().collect());
    for (parent, child, similar) in [
        (text("a/b"), text("a/b/c"), text("a/bcd")),
        (unix(b"a/\xff"), unix(b"a/\xff/c"), unix(b"a/\xffcd")),
        (windows("a"), windows(r"a\b"), windows("ab")),
    ] {
        assert!(within(&child, &parent));
        assert!(!within(&similar, &parent));
        assert!(within(&child, &text(".")));
    }
}

#[test]
fn display_keeps_the_file_path_and_recognizes_uppercase_image_suffixes() {
    let image = FilePath::Utf8("assets/B.PNG".into());
    let code = FilePath::Utf8("src/b.ts".into());
    assert_eq!(file_path_label(&image), "assets/B.PNG");
    assert_eq!(file_path_label(&code), "src/b.ts");
    assert_eq!(image_format(&image), Some(image::ImageFormat::Png));
    assert_eq!(image_format(&code), None);
}

#[test]
#[ignore = "gap: Copy Path joins a Windows workspace root with POSIX separators"]
fn copy_absolute_path_uses_windows_separators_for_a_windows_workspace() {
    let path = clipboard_text(
        RowMenuItem::CopyPath,
        Some(r"C:\r"),
        &FilePath::WindowsUtf16("src".encode_utf16().collect()),
        &FilePath::WindowsUtf16("a.ts".encode_utf16().collect()),
    );
    assert_eq!(path.as_deref(), Some(r"C:\r\src\a.ts"));
}
