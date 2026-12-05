use super::*;
use cate_client::WorkspaceSearchConnection;
use cate_desktop::LocalDocumentSession;
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, file_rpc::search::Search};
use cate_test_support::TestRun;

#[test]
fn clearing_search_returns_to_the_same_directory_and_retires_its_result() {
    let run = TestRun::new().unwrap();
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("files-search-fixture").unwrap()),
        run.root().join("runtime.sock"),
        ClientDeclaration {
            public_key: vec![1],
            name: "Files search fixture".into(),
            features: vec![],
        },
    );
    let mut searches = WorkspaceSearchConnection::default();
    searches.attach().unwrap();
    let id = searches
        .search(
            &mut cate_client::WorkspaceSearchIds::default(),
            Search {
                query: "file".into(),
                mode: SearchMode::Path,
                case_sensitive: true,
                max_matches: 8,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
                is_regex: false,
                whole_word: false,
                includes: Vec::new(),
            },
        )
        .unwrap();
    let mut search = FilesSearchSnapshot::new(SearchMode::Path, Some(id), None);
    search.matches.push(SearchMatch {
        path: FilePath::Utf8("file.txt".into()),
        kind: FileEntryKind::File,
        content: None,
    });
    let listing = Arc::new(ListedDirectory {
        listing: 1,
        page: 1,
        entries: vec![],
        complete: true,
    });
    let mut files = FilesSession {
        epoch: Some(EpochId::new("session").unwrap()),
        search: Some(id),
        browser: Some(Arc::new(FilesSnapshot {
            page: Some(Arc::clone(&listing)),
            search: Some(search),
            ..Default::default()
        })),
        ..FilesSession::new(FilesView::new(1))
    };
    let mut generation = 0;
    files.browse_action(&mut client, FilesAction::CancelSearch, &mut generation);
    assert!(matches!(
        files.screen(),
        FilesScreen::Browse(snapshot)
            if snapshot.search.is_none()
                && snapshot.page.as_ref().is_some_and(|page| Arc::ptr_eq(page, &listing))
    ));
    assert!(files.search.is_none());

    files.browse_action(
        &mut client,
        FilesAction::OpenSearchMatch {
            search: id,
            index: 0,
        },
        &mut generation,
    );
    assert_eq!(generation, 0, "the previous result opened after clearing");
}

#[test]
#[ignore = "gap: Files clipboard only permits pasting into another workspace"]
fn copied_files_remain_available_in_the_workspace_that_copied_them() {
    let run = TestRun::new().unwrap();
    let workspace = DesktopWorkspace::Local(run.root().join("project"));
    let epoch = EpochId::new("copy").unwrap();
    let name = FilePath::Utf8("a.ts".into());
    let clipboard = FileClipboard {
        revision: 1,
        copied: Some(CopiedFiles {
            workspace: workspace.clone(),
            epoch: epoch.clone(),
            files: vec![(name.clone(), b"original".to_vec())],
        }),
    };
    let available = clipboard
        .available_in(&workspace, Some(&epoch))
        .expect("copy must be eligible to paste into a folder of the same workspace");
    assert_eq!(available.files, [(name, b"original".to_vec())]);
}
