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
#[ignore = "gap: native-copy-windows-path-separators"]
fn copy_absolute_path_uses_windows_separators_for_a_windows_workspace() {
    let path = clipboard_text(
        RowMenuItem::CopyPath,
        Some(r"C:\r"),
        &FilePath::WindowsUtf16("src".encode_utf16().collect()),
        &FilePath::WindowsUtf16("a.ts".encode_utf16().collect()),
    );
    assert_eq!(path.as_deref(), Some(r"C:\r\src\a.ts"));
}

#[test]
fn listed_paths_display_their_relative_name_and_outside_labels_keep_full_paths() {
    let parent = FilePath::UnixBytes(b"a".to_vec());
    let name = FilePath::UnixBytes(b"b.ts".to_vec());
    assert_eq!(
        clipboard_text(RowMenuItem::CopyRelativePath, Some("/r"), &parent, &name).as_deref(),
        Some("a/b.ts")
    );
    let outside = FilePath::UnixBytes(b"/elsewhere/b.ts".to_vec());
    assert_eq!(file_path_label(&outside), "/elsewhere/b.ts");
    assert_eq!(
        image_format(&FilePath::UnixBytes(b"/a/B.PNG".to_vec())),
        Some(image::ImageFormat::Png)
    );
    assert_eq!(image_format(&outside), None);

    let wide = |path: &str| FilePath::WindowsUtf16(path.encode_utf16().collect());
    assert_eq!(
        clipboard_text(
            RowMenuItem::CopyName,
            None,
            &wide("Users/foo"),
            &wide("proj")
        )
        .as_deref(),
        Some("proj")
    );
    assert_eq!(
        clipboard_text(
            RowMenuItem::CopyRelativePath,
            Some(r"C:\r"),
            &wide("a"),
            &wide("b.ts"),
        )
        .as_deref(),
        Some("a/b.ts")
    );
}

#[test]
#[ignore = "gap: paths-absolute-parent-and-join-style"]
fn absolute_parents_and_joins_keep_the_runtime_root_and_separator() {
    use super::parent_folder;

    let wide = |path: &str| FilePath::WindowsUtf16(path.encode_utf16().collect());
    let unix = |path: &[u8]| FilePath::UnixBytes(path.to_vec());
    assert_eq!(parent_folder(&wide(r"C:\p\a.ts")), wide(r"C:\p"));
    assert_eq!(parent_folder(&unix(b"/srv/app/a.ts")), unix(b"/srv/app"));
    assert_eq!(parent_folder(&unix(b"a.ts")), FilePath::Utf8(".".into()));

    let absolute = |root, path: FilePath| {
        clipboard_text(
            RowMenuItem::CopyPath,
            Some(root),
            &FilePath::Utf8(".".into()),
            &path,
        )
    };
    assert_eq!(
        absolute("/srv/app", unix(b"b.ts")).as_deref(),
        Some("/srv/app/b.ts")
    );
    assert_eq!(absolute("/", unix(b"b.ts")).as_deref(), Some("/b.ts"));

    assert_eq!(
        (
            parent_folder(&wide(r"C:\a.ts")),
            parent_folder(&unix(b"/a.ts")),
            absolute(r"C:\p", wide("b.ts")),
        ),
        (wide(r"C:\"), unix(b"/"), Some(r"C:\p\b.ts".into())),
        "absolute parent and clipboard output must preserve drive and Unix roots"
    );
}
