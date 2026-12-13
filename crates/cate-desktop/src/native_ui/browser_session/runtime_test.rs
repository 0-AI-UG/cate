use super::*;
use crate::native_ui::layout_session::{PageZoom, edit_browser_panel, zoom_browser_page};
use cate_client::{DocumentConnectionState, HistoryChange, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    BrowserPanelState, BrowserZoom, ClientId, DockId, Panel, PanelId, PanelKind, PlacementTarget,
    WindowId,
};
use cate_protocol::{ClientDeclaration, browser_data_rpc::BrowserPage};
use cate_test_support::{FixtureProcess, TestRun};
use std::{collections::BTreeMap, fs, path::Path, process::Command, time::Duration};

#[tokio::test]
async fn browser_panel_star_history_tab_and_bookmarks_follow_the_runtime() {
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
            LocalDocumentSession::new(ClientId::new("browser-data").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![8],
                name: "Browser data fixture".into(),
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
        let id = PanelId::new("browser").unwrap();
        let page = "http://localhost:5173/dev?tab=1";
        let visited = "https://history.example.test/path";
        edit_browser_panel(
            Some(&mut client),
            &epoch,
            Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: BTreeMap::from([("url".into(), serde_json::json!(page))]),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("browser").unwrap(),
                },
            },
        )
        .unwrap();
        let tab = loop {
            let tab = client
                .session()
                .core()
                .projection()
                .and_then(|projection| projection.confirmed().document.panels.get(&id).cloned())
                .and_then(|panel| BrowserPanelState::from_panel(&panel).ok())
                .and_then(|state| state.tabs.into_iter().next());
            if let Some(tab) = tab {
                break tab;
            }
            client.step().await.unwrap();
        };
        assert_eq!(tab.url, page);
        // The zoom keys and the Browser menu send this edit.
        let mut zoom_page = |change| {
            let edit = zoom_browser_page(Some(&mut client), &epoch, id.clone(), change);
            edit.unwrap().is_some()
        };
        assert!(!zoom_page(PageZoom::Reset), "a page at 100% has no reset");
        // No press waits until the runtime confirms the one before it.
        for change in [PageZoom::In, PageZoom::In, PageZoom::In, PageZoom::Out] {
            assert!(zoom_page(change));
        }
        let zoom = BrowserZoom::default().step(true).step(true);
        let confirmed_zoom = |client: &LocalReconnectSession| {
            let projection = client.session().core().projection()?;
            let panel = projection.confirmed().document.panels.get(&id)?;
            Some(BrowserPanelState::from_panel(panel).ok()?.zoom)
        };
        while confirmed_zoom(&client) != Some(zoom) {
            client.step().await.unwrap();
        }
        let target = BrowserBookmarkTarget {
            epoch: epoch.clone(),
            panel: id.clone(),
            tab: tab.id,
            navigation: tab.navigation,
            url: tab.url.clone(),
        };

        let mut session = BrowserSession::default();
        session.reconcile(&mut client);
        // The star adds the page, then removes the same bookmark.
        session.toggle_bookmark(&mut client, target.clone());
        assert!(session.bookmark_busy);
        while session.bookmark_busy || !session.data().bookmarked(page) {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }
        // A stale target cannot change the bookmark.
        session.toggle_bookmark(
            &mut client,
            BrowserBookmarkTarget {
                navigation: tab.navigation + 1,
                ..target.clone()
            },
        );
        assert!(!session.bookmark_busy);
        session.toggle_bookmark(&mut client, target);
        while session.bookmark_busy || session.data().bookmarked(page) {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }

        // The History tab searches, removes and clears.
        client.submit_browser_history_change(HistoryChange::Record(BrowserPage {
            url: visited.into(),
            title: "Prior visit".into(),
        }));
        session.show_history(&mut client, Some(String::new()));
        let shown = |session: &BrowserSession| {
            session
                .data()
                .history
                .as_ref()
                .is_some_and(|rows| rows.iter().any(|row| row.url == visited))
        };
        while !shown(&session) {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }
        assert!(!session.data().history_filtered);
        session.show_history(&mut client, Some("matches nothing".into()));
        while !session.data().history_filtered
            || session
                .data()
                .history
                .as_ref()
                .is_none_or(|rows| !rows.is_empty())
        {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }
        session.show_history(&mut client, Some(String::new()));
        while !shown(&session) {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }
        session.change_history(
            &mut client,
            HistoryChange::Remove(BrowserUrl {
                url: visited.into(),
            }),
        );
        assert!(session.history_busy);
        while session.history_busy || shown(&session) {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }
        session.change_history(&mut client, HistoryChange::Clear);
        while session.history_busy {
            client.step().await.unwrap();
            session.reconcile(&mut client);
        }
        session.show_history(&mut client, None);
        session.reconcile(&mut client);
        assert!(session.data().history.is_none());

        let pid = rustix::process::Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
        assert!(runtime.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}
