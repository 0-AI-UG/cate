use super::*;
use crate::native_ui::browser_library::HistoryRow;
use cate_client::{BookmarkChange, DocumentConnectionState, HistoryChange, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    BrowserPanelState, ClientId, DockId, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration,
    browser_data_rpc::{BookmarkDraft, BrowserPage},
    browser_history_rpc::HistoryQuery,
};
use cate_test_support::{FixtureProcess, TestRun};
use std::{collections::BTreeMap, fs, path::Path, process::Command, time::Duration};

fn bookmark_row(session: &BrowserSession, url: &str) -> Option<LibraryRow> {
    let BrowserScreen::Open(snapshot) = session.screen() else {
        return None;
    };
    let rows = snapshot.bookmarks.as_ref()?;
    let index = rows.iter().position(|item| item.url == url)?;
    Some(LibraryRow::Bookmark(Arc::clone(rows), index))
}

fn history_row(session: &BrowserSession, url: &str) -> Option<HistoryRow> {
    let BrowserScreen::Open(snapshot) = session.screen() else {
        return None;
    };
    let rows = snapshot.history.as_ref()?;
    let index = rows.iter().position(|item| item.url == url)?;
    Some(HistoryRow {
        rows: Arc::clone(rows),
        index,
    })
}

#[tokio::test]
async fn browser_library_opens_displayed_entries_after_runtime_confirmation() {
    tokio::time::timeout(Duration::from_secs(25), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        let data = fixture.root().join("d");
        fs::create_dir(&workspace).unwrap();
        let paths = WorkspacePaths::new(&workspace, &DataPaths::new(&data).unwrap()).unwrap();
        let engine =
            std::env::var_os("CATE_TEST_ENGINE").expect("inject the current fixture engine");
        let mut runtime = FixtureProcess::spawn(
            Command::new(engine)
                .arg("serve")
                .arg(&workspace)
                .arg("--data-root")
                .arg(&data),
        )
        .unwrap();
        assert_eq!(
            runtime.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("library-open").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![8],
                name: "Library fixture".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        while client.session().core().state() != DocumentConnectionState::Live
            || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
        {
            client.step().await.unwrap();
        }
        client.decide_trust(true).unwrap();
        while !client.session().workspace_ready() {
            client.step().await.unwrap();
        }
        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        let id = PanelId::new("library-browser").unwrap();
        let bookmark = "http://localhost:5173/dev?tab=1";
        let other_bookmark = "http://localhost:5173/other";
        let history = "https://history.example.test/path";
        let create = |url: &str| Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                kind: PanelKind::Browser,
                title: "Browser".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::from([("url".into(), serde_json::json!(url))]),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("browser").unwrap(),
            },
        };
        let mut library = BrowserSession::default();
        library.reconcile(&mut client);
        library.open(&mut client, Section::Bookmarks);
        for (url, title) in [
            (other_bookmark, "Other saved page"),
            (bookmark, "Development server"),
        ] {
            library.act(
                &mut client,
                BrowserLibraryAction::ChangeBookmark(BookmarkChange::Add(BookmarkDraft {
                    url: url.into(),
                    title: title.into(),
                })),
            );
            while bookmark_row(&library, url).is_none() || library.bookmark_busy {
                client.step().await.unwrap();
                library.reconcile(&mut client);
            }
        }
        let page = bookmark_row(&library, bookmark).unwrap();
        let LibraryRow::Bookmark(rows, index) = &page else {
            panic!("the selected Library entry must be a bookmark");
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[*index].title, "Development server");
        assert_eq!(rows[*index].url, bookmark);
        library.act(
            &mut client,
            BrowserLibraryAction::ShowHistory(HistoryQuery { query: String::new(), limit: 10 }),
        );
        assert!(
            library
                .open_page(
                    Some(&mut client),
                    epoch.clone(),
                    page.clone(),
                    create(bookmark)
                )
                .is_err()
        );
        library.act(&mut client, BrowserLibraryAction::ShowBookmarks);
        assert!(
            library
                .open_page(
                    Some(&mut client),
                    epoch.clone(),
                    page.clone(),
                    create(other_bookmark)
                )
                .is_err()
        );
        library
            .open_page(Some(&mut client), epoch.clone(), page, create(bookmark))
            .unwrap();
        assert!(matches!(library.screen(), BrowserScreen::Open(rows) if rows.open_page_pending));
        while !matches!(library.screen(), BrowserScreen::Closed) {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        let confirmed = |client: &LocalReconnectSession| {
            BrowserPanelState::from_panel(
                &client
                    .session()
                    .core()
                    .projection()
                    .unwrap()
                    .confirmed()
                    .document
                    .panels[&id],
            )
            .unwrap()
        };
        assert_eq!(confirmed(&client).tabs[0].url, bookmark);

        library.open(&mut client, Section::Bookmarks);
        library.act(
            &mut client,
            BrowserLibraryAction::ChangeHistory(HistoryChange::Record(BrowserPage {
                url: history.into(),
                title: "Prior visit".into(),
            })),
        );
        library.act(
            &mut client,
            BrowserLibraryAction::ShowHistory(HistoryQuery {
                query: String::new(),
                limit: 10,
            }),
        );
        while history_row(&library, history).is_none() {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        let retired = history_row(&library, history).unwrap();
        library.act(
            &mut client,
            BrowserLibraryAction::ShowHistory(HistoryQuery {
                query: "Prior visit".into(),
                limit: 10,
            }),
        );
        library.act(
            &mut client,
            BrowserLibraryAction::BookmarkHistoryRow(retired.clone()),
        );
        assert!(!library.bookmark_busy);
        while history_row(&library, history).is_none() {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        let current = history_row(&library, history).unwrap();
        library.act(
            &mut client,
            BrowserLibraryAction::BookmarkHistoryRow(current.clone()),
        );
        assert!(library.bookmark_busy);
        while !matches!(library.screen(), BrowserScreen::Open(rows)
            if rows.bookmarks.as_ref().is_some_and(|bookmarks|
                bookmarks.iter().any(|bookmark| bookmark.url == history && bookmark.title == "Prior visit")))
        {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        let open = Operation::EditBrowser {
            id: id.clone(),
            operation: BrowserTabOperation::Open {
                url: Some(history.into()),
            },
        };
        assert!(
            library
                .open_page(
                    Some(&mut client),
                    epoch.clone(),
                    LibraryRow::History(retired),
                    open.clone(),
                )
                .is_err()
        );
        library
            .open_page(Some(&mut client), epoch, LibraryRow::History(current), open)
            .unwrap();
        assert!(matches!(library.screen(), BrowserScreen::Open(rows) if rows.open_page_pending));
        while !matches!(library.screen(), BrowserScreen::Closed) {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        assert_eq!(
            confirmed(&client)
                .tabs
                .into_iter()
                .map(|tab| tab.url)
                .collect::<Vec<_>>(),
            [bookmark, history]
        );

        library.open(&mut client, Section::Bookmarks);
        let clear = || BrowserLibraryAction::ChangeHistory(HistoryChange::Clear);
        let query = |query: &str| {
            BrowserLibraryAction::ShowHistory(HistoryQuery {
                query: query.into(),
                limit: 10,
            })
        };
        library.act(&mut client, clear());
        library.act(&mut client, query(""));
        while !matches!(library.screen(), BrowserScreen::Open(rows) if rows.history.is_some()) {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        assert!(history_row(&library, history).is_some());
        library.act(&mut client, query("matches nothing"));
        library.reconcile(&mut client);
        while !matches!(library.screen(), BrowserScreen::Open(rows)
            if rows.history_filtered && rows.history.as_deref().is_some_and(Vec::is_empty))
        {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        assert!(matches!(library.screen(), BrowserScreen::Open(rows) if rows.can_clear_history()));
        library.act(&mut client, clear());
        library.reconcile(&mut client);
        assert!(matches!(library.screen(), BrowserScreen::Open(rows)
            if rows.history_busy && !rows.can_clear_history()));
        while matches!(library.screen(), BrowserScreen::Open(rows) if rows.history_busy) {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        assert!(matches!(library.screen(), BrowserScreen::Open(rows) if rows.history_change_error.is_none()));
        library.act(&mut client, query(""));
        library.reconcile(&mut client);
        while !matches!(library.screen(), BrowserScreen::Open(rows)
            if rows.history.is_some() && rows.bookmarks.is_some())
        {
            client.step().await.unwrap();
            library.reconcile(&mut client);
        }
        assert!(matches!(library.screen(), BrowserScreen::Open(rows)
            if rows.history.as_deref().is_some_and(Vec::is_empty)
                && !rows.can_clear_history()));
        assert!(bookmark_row(&library, bookmark).is_some());

        let pid = rustix::process::Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
        assert!(runtime.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}
