use super::*;

#[test]
#[ignore = "gap: files-folder-context-menu-paste"]
fn destination_folder_context_menu_offers_paste_for_cross_workspace_clipboard() {
    let path = |value: &str| FilePath::Utf8(value.into());
    let root = path(".");
    let folder = path("dir");
    let row = RowMenu {
        parent: root.clone(),
        name: folder.clone(),
        kind: FileEntryKind::Directory,
        at: Point::default(),
        targets: vec![EntryTarget {
            parent: root,
            name: folder.clone(),
            kind: FileEntryKind::Directory,
        }],
    };
    let snapshot = FilesSnapshot {
        listing_pending: false,
        entry_actions_allowed: true,
        page: Some(Arc::new(ListedDirectory {
            listing: 1,
            page: 1,
            entries: vec![FileEntry {
                name: folder,
                kind: FileEntryKind::Directory,
            }],
            complete: true,
        })),
        ..FilesSnapshot::default()
    };
    let without_clipboard = FilesPane::new(Arc::new(snapshot.clone()), |_| {});
    let offered = without_clipboard.menu_items(&row);
    assert!(
        offered.contains(&RowMenuItem::Rename),
        "the destination row is live"
    );
    assert!(!offered.iter().any(|item| item.label().starts_with("Paste")));

    let with_clipboard = FilesPane::new(
        Arc::new(FilesSnapshot {
            paste_file: Some((7, vec![path("from-other-workspace.ts")])),
            ..snapshot
        }),
        |_| {},
    );
    let offered = with_clipboard.menu_items(&row);
    assert!(
        offered.iter().any(|item| item.label().starts_with("Paste")),
        "a folder context menu must expose Paste when another workspace copied an eligible file: {offered:?}",
    );
}
