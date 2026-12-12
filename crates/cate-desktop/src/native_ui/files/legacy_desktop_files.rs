use super::*;
use std::{cell::RefCell, rc::Rc};

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

fn page(listing: u64, entries: &[(&str, FileEntryKind)]) -> Arc<ListedDirectory> {
    Arc::new(ListedDirectory {
        listing,
        page: 1,
        entries: entries
            .iter()
            .map(|(name, kind)| FileEntry {
                name: path(name),
                kind: *kind,
            })
            .collect(),
        complete: true,
    })
}

fn workspace_tree() -> FilesSnapshot {
    let (directory, file) = (FileEntryKind::Directory, FileEntryKind::File);
    FilesSnapshot {
        page: Some(page(
            1,
            &[
                ("src", directory),
                ("empty", directory),
                ("README.md", file),
            ],
        )),
        cached: [(path("src"), page(2, &[("a.ts", file), ("util", directory)]))].into(),
        expanded: [(path("src"), path(".")), (path("empty"), path("."))].into(),
        ..Default::default()
    }
}

#[test]
fn legacy_tree_arrows_select_visible_rows_and_navigate_folders() {
    use TreeKey::{Collapse, Expand, Next, Previous};
    use TreeNav::Move;

    let tree = workspace_tree();
    let rows = tree.visible_rows();
    assert_eq!(
        rows.iter().map(|row| row.path.clone()).collect::<Vec<_>>(),
        ["src", "src/a.ts", "src/util", "empty", "README.md"].map(path)
    );
    let navigate = |key, current: Option<&str>| {
        tree_nav(key, &rows, current.map(path).as_ref(), |row| {
            tree.is_expanded(&row.path)
        })
    };
    for (key, selected, expected) in [
        (Next, Some("src"), Some(Move(1))),
        (Next, Some("README.md"), Some(Move(4))),
        (Previous, Some("src/util"), Some(Move(1))),
        (Previous, Some("src"), Some(Move(0))),
        (Next, None, Some(Move(0))),
        (Previous, None, Some(Move(4))),
        (Next, Some("gone"), Some(Move(0))),
        (Expand, Some("src/util"), Some(TreeNav::Expand(2))),
        (Expand, Some("src"), Some(Move(1))),
        (Expand, Some("README.md"), None),
        (Expand, Some("empty"), None),
        (Collapse, Some("src"), Some(TreeNav::Collapse(0))),
        (Collapse, Some("src/util"), Some(Move(0))),
        (Collapse, Some("src/a.ts"), Some(Move(0))),
        (Collapse, Some("README.md"), None),
    ] {
        assert_eq!(
            navigate(key, selected),
            expected,
            "{key:?} from {selected:?}"
        );
    }
}

#[test]
fn legacy_tree_return_toggles_folders_and_opens_files() {
    let tree = Arc::new(workspace_tree());
    let rows = tree.visible_rows();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&actions);
    let mut pane = FilesPane::new(Arc::clone(&tree), move |action| {
        captured.borrow_mut().push(action);
    });

    for selected in ["src", "src/util", "src/a.ts"] {
        let Some(TreeNav::Activate(index)) =
            tree_nav(TreeKey::Open, &rows, Some(&path(selected)), |row| {
                tree.is_expanded(&row.path)
            })
        else {
            panic!("Return did not activate {selected}");
        };
        let row = rows[index].clone();
        pane.activate(row.parent, row.page, row.path, row.kind);
    }
    let actions = actions.borrow();
    assert!(matches!(
        actions.as_slice(),
        [FilesAction::Collapse(src), FilesAction::Expand(util), FilesAction::OpenFile(file)]
            if src == &path("src") && util == &path("src/util") && file == &path("src/a.ts")
    ));
    assert_eq!(tree_nav(TreeKey::Open, &rows, None, |_| false), None);
}

#[test]
fn legacy_tree_navigation_is_inert_without_any_rows() {
    for key in [
        TreeKey::Next,
        TreeKey::Previous,
        TreeKey::Expand,
        TreeKey::Collapse,
        TreeKey::Open,
    ] {
        assert_eq!(tree_nav(key, &[], None, |_| false), None, "{key:?}");
    }
}

#[test]
#[ignore = "gap: files-tree-selection-is-not-reported-or-restored"]
fn native_tree_reports_its_selection_and_restores_it_with_the_expanded_tree() {
    let tree = Arc::new(workspace_tree());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&actions);
    let mut pane = FilesPane::new(Arc::clone(&tree), move |action| {
        captured.borrow_mut().push(action);
    });
    let selected = path("src/a.ts");
    assert!(pane.snapshot.is_expanded(&path("src")));
    assert_eq!(pane.selection, []);
    assert!(pane.select(&selected, false, false));
    assert_eq!(pane.selection, std::slice::from_ref(&selected));
    assert_eq!(pane.cursor.as_ref(), Some(&selected));
    assert_eq!(pane.selection_targets().len(), 1);
    assert_eq!(pane.snapshot.expanded, tree.expanded);

    let restored = FilesPane::new(Arc::clone(&tree), |_| {});
    assert_eq!(restored.snapshot.expanded, tree.expanded);
    assert_eq!(
        (actions.borrow().len(), restored.selection),
        (1, vec![selected]),
        "selection should be reported to the owner and survive reopening with the same tree state"
    );
}

#[test]
fn cached_expanded_tree_stays_visible_during_live_folder_refresh() {
    let mut tree = workspace_tree();
    let root_page = tree.page.take().unwrap();
    tree.cached.insert(path("."), root_page);
    tree.directory = path("src");
    tree.listing_pending = true;
    let pane = FilesPane::new(Arc::new(tree.clone()), |_| {});
    assert_eq!(pane.status_kind(), None);
    assert!(
        tree.visible_rows()
            .iter()
            .any(|row| row.path == path("src/a.ts"))
    );

    tree.page = Some(page(3, &[("replacement.ts", FileEntryKind::File)]));
    tree.listing_pending = false;
    let shown: Vec<_> = tree
        .visible_rows()
        .into_iter()
        .map(|row| row.path)
        .collect();
    assert!(shown.contains(&path("src/replacement.ts")));
    assert!(!shown.contains(&path("src/a.ts")));
}

#[test]
fn files_status_reports_a_failure_then_clears_after_a_successful_retry() {
    let retrying = FilesSnapshot::default();
    let failed = FilesSnapshot {
        listing_pending: false,
        listing_error: Some("Could not list this folder (connection lost).".into()),
        ..Default::default()
    };
    let recovered = FilesSnapshot {
        listing_pending: false,
        page: Some(page(1, &[("file.ts", FileEntryKind::File)])),
        ..Default::default()
    };
    let error = "Could not list this folder (connection lost).".to_owned();
    for (snapshot, expected) in [
        (failed, Some(FilesStatus::LoadFailed(&error))),
        (retrying, Some(FilesStatus::Loading)),
        (recovered, None),
    ] {
        let pane = FilesPane::new(Arc::new(snapshot), |_| {});
        assert_eq!(pane.status_kind(), expected);
    }
}
