use super::{DesktopWorkspace, FileEntryKind, FilePath, FilesAction, Workspace, advance};
use std::fs;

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
