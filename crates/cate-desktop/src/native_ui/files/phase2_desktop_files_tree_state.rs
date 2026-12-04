use super::{DesktopWorkspace, FileEntryKind, FilePath, FilesAction, Workspace, advance};
use std::{fs, sync::Arc, time::Duration};
use tokio::time::timeout;

fn path(name: &str) -> FilePath {
    FilePath::UnixBytes(name.as_bytes().to_vec())
}

#[tokio::test]
async fn expanding_and_collapsing_a_live_tree_publishes_separate_workspace_snapshots() {
    let workspace = Workspace::start(&[("a/x.ts", b"child\n"), ("other.ts", b"sibling\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let root = workspace.paths.workspace();
    let a = path("a");
    let selected = path("a/x.ts");
    files.show_root(&DesktopWorkspace::Local(root.to_owned()));
    let initial = advance(&mut files, &mut client, |view| {
        !view.listing_pending && view.page.is_some()
    })
    .await;
    assert_eq!(initial.root_path.as_deref(), root.to_str());
    assert!(initial.expanded.is_empty());
    assert!(
        initial
            .entry_parent(&selected, FileEntryKind::File)
            .is_none()
    );

    let mut generation = 0;
    files.browse_action(&mut client, FilesAction::Expand(a.clone()), &mut generation);
    let expanded = advance(&mut files, &mut client, |view| {
        !view.listing_pending
            && view.entry_parent(&selected, FileEntryKind::File) == Some(a.clone())
    })
    .await;
    assert_eq!(expanded.root_path, initial.root_path);
    assert_eq!(expanded.expanded.len(), 1);
    assert_eq!(expanded.expanded[&a], initial.directory);
    assert!(initial.expanded.is_empty());

    let new_file = path("a/new.ts");
    fs::write(root.join("a/new.ts"), "fresh listing\n").unwrap();
    files.browse_action(&mut client, FilesAction::Refresh, &mut generation);
    let refreshed = advance(&mut files, &mut client, |view| {
        !view.listing_pending
            && view.entry_parent(&new_file, FileEntryKind::File) == Some(a.clone())
    })
    .await;
    assert_eq!(refreshed.expanded, expanded.expanded);
    assert_eq!(
        refreshed.entry_parent(&selected, FileEntryKind::File),
        Some(a.clone())
    );
    assert!(
        expanded
            .entry_parent(&new_file, FileEntryKind::File)
            .is_none()
    );

    files.browse_action(
        &mut client,
        FilesAction::Collapse(a.clone()),
        &mut generation,
    );
    let collapsed = advance(&mut files, &mut client, |view| {
        !view.listing_pending && view.directory == initial.directory
    })
    .await;
    assert_eq!(collapsed.root_path, initial.root_path);
    assert!(collapsed.expanded.is_empty());
    assert!(
        collapsed
            .entry_parent(&selected, FileEntryKind::File)
            .is_none()
    );
    assert_eq!(
        expanded.entry_parent(&selected, FileEntryKind::File),
        Some(a)
    );
    assert_eq!(generation, 0, "tree navigation does not allocate an Editor");
    workspace.stop(client).await;
}

#[tokio::test]
#[ignore = "gap: files-explorer-refresh-only-watches-active-directory"]
async fn membership_changes_refresh_an_expanded_directory_without_taking_focus() {
    let workspace = Workspace::start(&[
        ("a/old.ts", b"remove this\n"),
        ("a/keep.ts", b"change contents\n"),
        ("b/other.ts", b"unaffected\n"),
    ])
    .await;
    let (mut client, mut files) = workspace.open(true).await;
    let root = workspace.paths.workspace();
    let a = path("a");
    let b = path("b");
    let old = path("a/old.ts");
    let new = path("a/new.ts");
    let mut generation = 0;

    files.browse_action(&mut client, FilesAction::Expand(a.clone()), &mut generation);
    advance(&mut files, &mut client, |view| {
        !view.listing_pending && view.entry_parent(&old, FileEntryKind::File) == Some(a.clone())
    })
    .await;
    files.browse_action(&mut client, FilesAction::Expand(b.clone()), &mut generation);
    let baseline = advance(&mut files, &mut client, |view| {
        !view.listing_pending && view.directory == b && view.page.is_some()
    })
    .await;
    assert!(baseline.expanded.contains_key(&a));
    assert!(baseline.expanded.contains_key(&b));
    assert_eq!(
        baseline.entry_parent(&old, FileEntryKind::File),
        Some(a.clone())
    );

    fs::write(root.join("a/keep.ts"), b"new contents\n").unwrap();
    fs::write(root.join("a/new.ts"), b"new member\n").unwrap();
    fs::remove_file(root.join("a/old.ts")).unwrap();
    let neighboring_root = root.with_file_name("p-neighbor");
    fs::create_dir(&neighboring_root).unwrap();
    fs::write(neighboring_root.join("unrelated.ts"), b"outside\n").unwrap();
    let refreshed = timeout(
        Duration::from_secs(3),
        advance(&mut files, &mut client, |view| {
            view.entry_parent(&new, FileEntryKind::File) == Some(a.clone())
                && view.entry_parent(&old, FileEntryKind::File).is_none()
        }),
    )
    .await;

    // Verify that the changed directory is reachable and the intended change
    // appears when it is focused, independently of background revalidation.
    files.browse_action(&mut client, FilesAction::Focus(a.clone()), &mut generation);
    advance(&mut files, &mut client, |view| {
        !view.listing_pending
            && view.directory == a
            && view.entry_parent(&new, FileEntryKind::File) == Some(a.clone())
            && view.entry_parent(&old, FileEntryKind::File).is_none()
    })
    .await;
    workspace.stop(client).await;

    let refreshed =
        refreshed.expect("expanded a must observe its create and delete while b is focused");
    assert_eq!(refreshed.directory, b);
    assert!(Arc::ptr_eq(
        baseline.page.as_ref().unwrap(),
        refreshed.page.as_ref().unwrap()
    ));
}

#[tokio::test]
#[ignore = "gap: files-explorer-refresh-only-keeps-the-latest-directory"]
async fn expanding_five_directories_before_refresh_settles_populates_each_one() {
    let workspace = Workspace::start(&[
        ("a/old.ts", b"replaced while expanding\n"),
        ("b/member.ts", b"b\n"),
        ("c/member.ts", b"c\n"),
        ("d/member.ts", b"d\n"),
        ("e/member.ts", b"e\n"),
    ])
    .await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    let folders = ["a", "b", "c", "d", "e"];
    for folder in folders {
        files.browse_action(
            &mut client,
            FilesAction::Expand(path(folder)),
            &mut generation,
        );
    }
    let root = workspace.paths.workspace();
    fs::rename(root.join("a/old.ts"), root.join("a/member.ts")).unwrap();

    let latest = advance(&mut files, &mut client, |view| {
        !view.listing_pending
            && view.entry_parent(&path("e/member.ts"), FileEntryKind::File) == Some(path("e"))
    })
    .await;
    assert!(
        folders
            .iter()
            .all(|folder| latest.expanded.contains_key(&path(folder)))
    );

    let settled = timeout(
        Duration::from_secs(3),
        advance(&mut files, &mut client, |view| {
            folders.iter().all(|folder| {
                view.entry_parent(&path(&format!("{folder}/member.ts")), FileEntryKind::File)
                    == Some(path(folder))
            })
        }),
    )
    .await;
    workspace.stop(client).await;

    let settled = settled
        .expect("every expanded folder must publish its listing even after later expansions");
    assert!(
        settled
            .entry_parent(&path("a/old.ts"), FileEntryKind::File)
            .is_none()
    );
}
