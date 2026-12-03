use cate_model::{FilePath, text_splice};

#[test]
fn legacy_text_changes_use_the_smallest_single_replacement() {
    for (before, after, expected) in [
        ("abc", "abc", (3, 0, "")),
        ("hello world", "hello brave world", (6, 0, "brave ")),
        ("aXc", "aYYc", (1, 1, "YY")),
        ("aaa", "aa", (2, 1, "")),
        ("a界🙂z", "a畀🙂z", (1, 3, "畀")),
    ] {
        let actual = text_splice(before, after);
        assert_eq!(actual, expected);
        let (start, removed, insert) = actual;
        assert_eq!(
            format!("{}{insert}{}", &before[..start], &before[start + removed..]),
            after
        );
    }
}

#[test]
fn joining_workspace_entries_preserves_the_runtime_path_encoding() {
    let name = FilePath::Utf8("b #?%.ts".into());
    let windows = |path: &str| FilePath::WindowsUtf16(path.encode_utf16().collect());
    for (parent, expected) in [
        (
            FilePath::Utf8("src".into()),
            FilePath::Utf8("src/b #?%.ts".into()),
        ),
        (
            FilePath::UnixBytes(b"src-\xff".to_vec()),
            FilePath::UnixBytes(b"src-\xff/b #?%.ts".to_vec()),
        ),
        (windows("src"), windows("src/b #?%.ts")),
        (windows("."), windows("b #?%.ts")),
    ] {
        assert!(expected.is_relative_file());
        assert_eq!(parent.join_name(&name), Some(expected));
    }
}
