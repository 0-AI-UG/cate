use super::{FilePath, RowMenuItem, within};
use crate::native_ui::{editor_preview_resources::image_format, repository::file_path_label};

/// The clipboard text in a tree that shows the workspace folder.
fn clipboard_text(
    item: RowMenuItem,
    root: Option<&str>,
    parent: &FilePath,
    name: &FilePath,
) -> Option<String> {
    super::clipboard_text(item, root, &FilePath::Utf8(".".into()), parent, name)
}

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

#[test]
fn native_files_drag_preserves_row_order_and_omits_empty_or_opaque_terminal_text() {
    use super::{EntryTarget, FileEntryKind, FilesPane, FilesSnapshot};
    use crate::native_ui::terminal_paths::shell_words;
    use gpui_kit::EntityId;
    use std::sync::Arc;

    let source = EntityId::from(7u64);
    let mut pane = FilesPane::new(
        Arc::new(FilesSnapshot {
            root_path: Some("/work/My Repo".into()),
            ..FilesSnapshot::default()
        }),
        |_| {},
    );
    let row = |name| EntryTarget {
        parent: FilePath::Utf8("src".into()),
        name,
        kind: FileEntryKind::File,
    };
    let rows = vec![
        row(FilePath::Utf8("a b#?%.ts".into())),
        row(FilePath::Utf8("ünïcode.md".into())),
    ];
    let drag = pane.files_drag(rows.clone(), source);
    let paths = drag.paths().unwrap();
    assert_eq!(
        paths,
        [
            "/work/My Repo/src/a b#?%.ts",
            "/work/My Repo/src/ünïcode.md"
        ]
    );
    assert_eq!(
        shell_words(paths.iter().map(String::as_str)).as_deref(),
        Some("'/work/My Repo/src/a b#?%.ts' '/work/My Repo/src/ünïcode.md'")
    );
    let empty = pane.files_drag(Vec::new(), source);
    assert_eq!(
        empty
            .paths()
            .and_then(|paths| shell_words(paths.iter().map(String::as_str))),
        None
    );
    let opaque = pane.files_drag(
        [
            rows[0].clone(),
            row(FilePath::UnixBytes(b"opaque-\xff.md".to_vec())),
        ]
        .into(),
        source,
    );
    assert!(opaque.paths().is_none());

    pane.snapshot = Arc::new(FilesSnapshot::default());
    assert!(pane.files_drag(rows, source).paths().is_none());
}

#[test]
#[ignore = "gap: file-ref-native-drag-uri-list"]
fn native_files_row_drag_can_offer_a_portable_uri_to_text_targets() {
    use super::{EntryTarget, FileEntryKind, FilesPane, FilesSnapshot};
    use gpui_kit::EntityId;
    use std::sync::Arc;

    let pane = FilesPane::new(
        Arc::new(FilesSnapshot {
            root_path: Some("/r".into()),
            ..FilesSnapshot::default()
        }),
        |_| {},
    );
    let drag = pane.files_drag(
        vec![EntryTarget {
            parent: FilePath::Utf8(".".into()),
            name: FilePath::Utf8("a.ts".into()),
            kind: FileEntryKind::File,
        }],
        EntityId::from(7u64),
    );
    let offered = drag.paths().unwrap();
    assert_eq!(
        offered,
        ["cate-file://w/r/a.ts"],
        "the native file drag currently offers paths without a portable workspace URI"
    );
}
