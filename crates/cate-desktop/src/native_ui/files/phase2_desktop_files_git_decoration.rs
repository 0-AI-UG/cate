use super::{Workspace, advance};
use crate::native_ui::{
    files::FilesAction,
    repository::{combined::CombinedRepository, file_path_label},
};
use cate_protocol::{
    file_rpc::{FileEntryKind, FilePath},
    repository_rpc::{ChangeKind, CombinedStatusRequest},
};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let output = git_command(root, args);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_command(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn unix(name: &str) -> FilePath {
    FilePath::UnixBytes(name.as_bytes().to_vec())
}

#[tokio::test]
async fn parsed_git_changes_keep_working_precedence_and_staged_fallback() {
    let workspace = Workspace::start(&[
        (".gitignore", b"ignored.txt\n"),
        ("src/modified.txt", b"base\n"),
        ("src/staged.txt", b"base\n"),
        ("src/partly-modified.txt", b"base\n"),
        ("src/deleted.txt", b"base\n"),
        ("src/working-deleted.txt", b"base\n"),
        ("src/old.txt", b"rename this exact text\n"),
        ("src/clean.txt", b"base\n"),
    ])
    .await;
    let root = workspace.paths.workspace();
    let baseline = [
        ".gitignore",
        "src/modified.txt",
        "src/staged.txt",
        "src/partly-modified.txt",
        "src/deleted.txt",
        "src/working-deleted.txt",
        "src/old.txt",
        "src/clean.txt",
    ];
    let mut add = vec!["add", "--"];
    add.extend(baseline);
    git(root, &["init", "-b", "main"]);
    git(root, &add);
    let mut commit = vec!["commit", "-m", "baseline", "--"];
    commit.extend(baseline);
    git(root, &commit);
    for (name, body) in [
        ("src/modified.txt", "working\n"),
        ("src/staged.txt", "staged\n"),
        ("src/partly-modified.txt", "staged half\n"),
        ("src/added.txt", "new staged file\n"),
        ("src/mixed.txt", "new staged and working file\n"),
        ("src/untracked.txt", "untracked\n"),
        ("ignored.txt", "ignored\n"),
    ] {
        fs::write(root.join(name), body).unwrap();
    }
    git(
        root,
        &[
            "add",
            "--",
            "src/staged.txt",
            "src/partly-modified.txt",
            "src/added.txt",
            "src/mixed.txt",
        ],
    );
    fs::write(
        root.join("src/mixed.txt"),
        "working edit to staged addition\n",
    )
    .unwrap();
    fs::write(root.join("src/partly-modified.txt"), "working half\n").unwrap();
    git(root, &["rm", "--", "src/deleted.txt"]);
    fs::remove_file(root.join("src/working-deleted.txt")).unwrap();
    git(root, &["mv", "--", "src/old.txt", "src/renamed.txt"]);
    git(root, &["check-ignore", "--", "ignored.txt"]);

    let (mut client, mut files) = workspace.open(true).await;
    let status = client
        .repository_combined_status(&CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
        })
        .await
        .unwrap();
    assert!(status.repository_present && status.head.is_some() && status.valid());
    let mut rows = CombinedRepository::default();
    let inventory = rows.replace_inventory(status);
    for (name, staged, working, effective) in [
        (
            "modified.txt",
            None,
            Some(ChangeKind::Modified),
            ChangeKind::Modified,
        ),
        (
            "staged.txt",
            Some(ChangeKind::Modified),
            None,
            ChangeKind::Modified,
        ),
        (
            "partly-modified.txt",
            Some(ChangeKind::Modified),
            Some(ChangeKind::Modified),
            ChangeKind::Modified,
        ),
        (
            "mixed.txt",
            Some(ChangeKind::Added),
            Some(ChangeKind::Modified),
            ChangeKind::Modified,
        ),
        (
            "added.txt",
            Some(ChangeKind::Added),
            None,
            ChangeKind::Added,
        ),
        (
            "deleted.txt",
            Some(ChangeKind::Deleted),
            None,
            ChangeKind::Deleted,
        ),
        (
            "working-deleted.txt",
            None,
            Some(ChangeKind::Deleted),
            ChangeKind::Deleted,
        ),
        (
            "renamed.txt",
            Some(ChangeKind::Renamed),
            None,
            ChangeKind::Renamed,
        ),
        (
            "untracked.txt",
            None,
            Some(ChangeKind::Untracked),
            ChangeKind::Untracked,
        ),
    ] {
        let relative = format!("src/{name}");
        let path = FilePath::Utf8(relative.clone());
        let row = rows.rows.get(&path).unwrap_or_else(|| {
            panic!(
                "missing {path:?} in {:?}",
                rows.rows.keys().collect::<Vec<_>>()
            )
        });
        assert_eq!(
            row.staged.as_ref().map(|status| status.kind),
            staged,
            "{name}"
        );
        assert_eq!(
            row.working.as_ref().map(|status| status.kind),
            working,
            "{name}"
        );
        assert_eq!(row.label(), relative);
        assert_eq!(
            inventory.iter().find(|row| row.path == path).unwrap().kind,
            effective,
            "{name}"
        );
    }
    let path = |name: &str| FilePath::Utf8(name.into());
    let rename = rows.rows[&path("src/renamed.txt")].staged.as_ref().unwrap();
    assert_eq!(rename.previous_path, Some(path("src/old.txt")));
    assert!(!rows.rows.contains_key(&path("src/clean.txt")));
    assert!(!rows.rows.contains_key(&path("ignored.txt")));
    assert!(!rows.rows.contains_key(&path("src/old.txt")));
    assert_eq!(inventory.len(), 9);

    let mut editor_generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Expand(unix("src")),
        &mut editor_generation,
    );
    let shown = advance(&mut files, &mut client, |view| {
        view.directory == unix("src") && view.page.is_some() && !view.listing_pending
    })
    .await;
    for entry in ["src/modified.txt", "src/clean.txt", "src/untracked.txt"] {
        assert_eq!(
            shown.entry_parent(&unix(entry), FileEntryKind::File),
            Some(unix("src"))
        );
    }
    workspace.stop(client).await;
}

#[tokio::test]
async fn files_outside_a_repository_keep_normal_listing_rows_without_git_status() {
    let workspace = Workspace::start(&[("plain.txt", b"standalone\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let status = client
        .repository_combined_status(&CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
        })
        .await
        .unwrap();
    assert!(status.valid());
    assert!(!status.repository_present);
    let mut repository = CombinedRepository::default();
    assert!(repository.replace_inventory(status).is_empty());
    let view = advance(&mut files, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;
    workspace.stop(client).await;
    assert_eq!(
        view.entry_parent(&unix("plain.txt"), FileEntryKind::File),
        Some(FilePath::Utf8(".".into()))
    );
}

#[tokio::test]
async fn a_real_unmerged_git_index_reaches_the_desktop_as_conflicted() {
    let workspace = Workspace::start(&[("conflict.txt", b"base\n")]).await;
    let root = workspace.paths.workspace();
    git(root, &["init", "-b", "main"]);
    let commit = |message| {
        git(root, &["add", "--", "conflict.txt"]);
        git(root, &["commit", "-m", message, "--", "conflict.txt"]);
    };
    commit("baseline");
    git(root, &["switch", "-c", "side"]);
    fs::write(root.join("conflict.txt"), "side\n").unwrap();
    commit("side");
    git(root, &["switch", "main"]);
    fs::write(root.join("conflict.txt"), "main\n").unwrap();
    commit("main");
    let result = git_command(root, &["merge", "--no-edit", "side"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(
        !git_command(root, &["ls-files", "-u", "--", "conflict.txt"])
            .stdout
            .is_empty()
    );

    let (mut client, _) = workspace.open(true).await;
    let status = client.repository_status().await.unwrap();
    workspace.stop(client).await;
    assert!(status.repository_present);
    assert!(
        status.changes.iter().any(|change| {
            change.path == FilePath::Utf8("conflict.txt".into())
                && change.kind == ChangeKind::Conflicted
        }),
        "{:?}",
        status.changes
    );
}

#[test]
fn repository_render_labels_preserve_forward_slashes_for_runtime_paths() {
    let windows = |name: &str| FilePath::WindowsUtf16(name.encode_utf16().collect());
    let unix_child = unix("src/lib").join_name(&unix("a.ts")).unwrap();
    let win_child = windows("src/lib").join_name(&windows("a.ts")).unwrap();
    assert_eq!(file_path_label(&unix_child), "src/lib/a.ts");
    assert_eq!(file_path_label(&win_child), "src/lib/a.ts");
    assert!(unix_child.is_relative_file() && win_child.is_relative_file());
    for parent in [unix(".."), windows("..")] {
        assert!(
            !parent
                .join_name(&FilePath::Utf8("outside.ts".into()))
                .unwrap()
                .is_relative_file()
        );
    }
}

#[tokio::test]
async fn native_files_locates_nested_git_changes_and_both_mixed_status_orders() {
    let tracked = [
        "src/lib/a.ts",
        "src/before/z-tracked.ts",
        "src/after/a-tracked.ts",
        "clean/kept.ts",
    ];
    let contents = tracked.map(|path| (path, b"base\n".as_slice()));
    let workspace = Workspace::start(&contents).await;
    let root = workspace.paths.workspace();
    git(root, &["init", "-b", "main"]);
    let mut add = vec!["add", "--"];
    add.extend(tracked);
    git(root, &add);
    let mut commit = vec!["commit", "-m", "baseline", "--"];
    commit.extend(tracked);
    git(root, &commit);
    for path in &tracked[..3] {
        fs::write(root.join(path), b"a tracked edit\n").unwrap();
    }
    fs::create_dir(root.join("fresh")).unwrap();
    for path in [
        "src/before/a-fresh.ts",
        "src/after/z-fresh.ts",
        "fresh/new.ts",
    ] {
        fs::write(root.join(path), b"a new file\n").unwrap();
    }

    let (mut client, mut files) = workspace.open(true).await;
    let status = client
        .repository_combined_status(&CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
        })
        .await
        .unwrap();
    assert!(status.valid() && status.repository_present);
    let inventory = CombinedRepository::default().replace_inventory(status);
    let statuses_under = |directory: &str| {
        inventory
            .iter()
            .filter_map(|row| {
                let label = file_path_label(&row.path);
                let (parent, name) = label.rsplit_once('/')?;
                (parent == directory).then(|| (name.to_owned(), row.kind))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        statuses_under("src/lib"),
        [("a.ts".into(), ChangeKind::Modified)]
    );
    assert_eq!(
        statuses_under("src/before"),
        [
            ("a-fresh.ts".into(), ChangeKind::Untracked),
            ("z-tracked.ts".into(), ChangeKind::Modified),
        ]
    );
    assert_eq!(
        statuses_under("src/after"),
        [
            ("a-tracked.ts".into(), ChangeKind::Modified),
            ("z-fresh.ts".into(), ChangeKind::Untracked),
        ]
    );
    assert_eq!(
        statuses_under("fresh"),
        [("new.ts".into(), ChangeKind::Untracked)]
    );
    assert!(statuses_under("clean").is_empty());

    let mut generation = 0;
    for (folder, child) in [
        ("src", "src/lib"),
        ("src/lib", "src/lib/a.ts"),
        ("src/before", "src/before/z-tracked.ts"),
        ("src/after", "src/after/z-fresh.ts"),
        ("fresh", "fresh/new.ts"),
        ("clean", "clean/kept.ts"),
    ] {
        let folder = unix(folder);
        files.browse_action(
            &mut client,
            FilesAction::Expand(folder.clone()),
            &mut generation,
        );
        let view = advance(&mut files, &mut client, |view| {
            view.directory == folder && view.page.is_some() && !view.listing_pending
        })
        .await;
        let kind = if child == "src/lib" {
            FileEntryKind::Directory
        } else {
            FileEntryKind::File
        };
        assert_eq!(view.entry_parent(&unix(child), kind), Some(folder));
        assert_eq!(
            view.entry_parent(&unix("src"), FileEntryKind::Directory),
            Some(FilePath::Utf8(".".into()))
        );
    }
    workspace.stop(client).await;
}

#[test]
fn native_themes_provide_distinct_modified_and_untracked_git_tints() {
    let themes = crate::native_ui::design::catalog();
    for (id, modified, untracked) in [
        ("graphite", 0xc9a24b, 0xb0b8c4),
        ("one-dark-pro-flat", 0xe5c07b, 0x98c379),
    ] {
        let theme = themes.iter().find(|theme| theme.id == id).unwrap();
        assert_eq!(
            theme.app.git_modified,
            gpui_kit::rgb(modified).into(),
            "{id}"
        );
        assert_eq!(
            theme.app.git_untracked,
            gpui_kit::rgb(untracked).into(),
            "{id}"
        );
    }
}
