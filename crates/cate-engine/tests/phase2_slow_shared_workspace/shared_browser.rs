use super::*;
use cate_model::{BrowserPanelState, BrowserTabOperation};
use cate_protocol::{DocumentMutation, OperationKey};
use std::net::SocketAddr;
use tokio::net::TcpStream;

fn browser(id: &PanelId, url: &str) -> Operation {
    Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Browser,
            title: "Shared browser".into(),
            canvas: None,
            worktree: None,
            fields: [("url".into(), serde_json::Value::String(url.into()))].into(),
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("shared-browser").unwrap(),
        },
    }
}

fn tabs(snapshot: &DocumentSnapshot, id: &PanelId) -> BrowserPanelState {
    BrowserPanelState::from_panel(&snapshot.document.panels[id]).unwrap()
}

async fn share_browser_tab_edits(delay_second_client: bool) {
    let mut workspace = Workspace::start().await;
    let mut bridge = JoinSet::new();
    let other_name = if delay_second_client {
        let endpoint = workspace._fixture.root().join("browser-delay.sock");
        lagged_socket(&endpoint, workspace.config.runtime.socket(), &mut bridge);
        workspace.b = desktop("browser-b-delayed", 83, endpoint);
        synchronized(&mut workspace.b, 0).await;
        "browser-b-delayed"
    } else {
        "document-b"
    };
    let author = ClientId::new("document-a").unwrap();
    let other = ClientId::new(other_name).unwrap();
    let panel = PanelId::new("browser-panel").unwrap();
    let home = "http://127.0.0.1:4173/browser-home";
    let second = "http://127.0.0.1:4173/browser-second";
    let navigated = "http://127.0.0.1:4173/browser-navigated";
    submit(&mut workspace.a, browser(&panel, home));
    let first = tabs(&workspace.converge(1).await, &panel);
    assert_eq!(first.active_tab, 1);
    assert_eq!(first.tabs.len(), 1);
    assert_eq!(first.tabs[0].url, home);

    let edit = |operation| Operation::EditBrowser {
        id: panel.clone(),
        operation,
    };
    submit(
        &mut workspace.a,
        edit(BrowserTabOperation::Open {
            url: Some(second.into()),
        }),
    );
    let opened_snapshot = workspace.converge(2).await;
    assert_eq!(
        opened_snapshot.client_counters,
        [(author.clone(), 2)].into()
    );
    let opened = tabs(&opened_snapshot, &panel);
    assert_eq!(opened.active_tab, 2);
    assert!(
        opened
            .tabs
            .iter()
            .map(|tab| (tab.id, tab.url.as_str()))
            .eq([(1, home), (2, second)])
    );

    submit(
        &mut workspace.b,
        edit(BrowserTabOperation::Navigate {
            tab: 2,
            expected_navigation: 0,
            url: navigated.into(),
        }),
    );
    let changed = tabs(&workspace.converge(3).await, &panel);
    assert_eq!(changed.tabs[1].url, navigated);
    assert_eq!(changed.tabs[1].navigation, 1);
    assert_eq!(changed.tabs[0], opened.tabs[0]);

    submit(
        &mut workspace.b,
        edit(BrowserTabOperation::SetPinned {
            tab: 1,
            pinned: true,
        }),
    );
    let pinned = tabs(&workspace.converge(4).await, &panel);
    assert_eq!(pinned.active_tab, 2);
    assert!(pinned.tabs[0].pinned);
    assert!(!pinned.tabs[1].pinned);

    submit(
        &mut workspace.b,
        edit(BrowserTabOperation::Select { tab: 1 }),
    );
    let selected_snapshot = workspace.converge(5).await;
    assert_eq!(
        selected_snapshot.client_counters,
        [(author, 2), (other, 3)].into()
    );
    let selected = tabs(&selected_snapshot, &panel);
    assert_eq!(selected.active_tab, 1);
    assert_eq!(selected.tabs, pinned.tabs);

    submit(
        &mut workspace.a,
        edit(BrowserTabOperation::Close { tab: 2 }),
    );
    let closed = tabs(&workspace.converge(6).await, &panel);
    assert_eq!(closed.active_tab, 1);
    assert_eq!(closed.tabs.as_slice(), &selected.tabs[..1]);

    workspace.finish().await;
    bridge.shutdown().await;
}

#[tokio::test]
async fn browser_tab_edits_are_shared_between_two_direct_local_clients() {
    share_browser_tab_edits(false).await;
}

#[tokio::test]
async fn browser_tab_edits_are_shared_when_one_client_has_link_latency() {
    share_browser_tab_edits(true).await;
}

async fn read_fixture_page(url: &str) -> String {
    let (authority, route) = url
        .strip_prefix("http://")
        .and_then(|address| address.split_once('/'))
        .expect("workspace file should have a runtime HTTP resource URL");
    let address: SocketAddr = authority.parse().unwrap();
    assert!(address.ip().is_loopback());
    timeout(WAIT, async {
        let mut connection = TcpStream::connect(address).await.unwrap();
        connection
            .write_all(format!("GET /{route} HTTP/1.0\r\nHost: {authority}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).await.unwrap();
        let (headers, page) = response.split_once("\r\n\r\n").unwrap();
        assert_eq!(headers.split_ascii_whitespace().nth(1), Some("200"));
        page.to_owned()
    })
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "gap: shared-browser-file-origin-is-unavailable"]
async fn a_workspace_file_tab_serves_its_bytes_from_a_fresh_runtime_origin_after_restart() {
    let mut workspace = Workspace::start().await;
    let path = workspace
        .config
        .runtime
        .workspace()
        .join("browser-fixture.html");
    let page = "<h1>Private Browser restart fixture</h1>";
    fs::write(&path, page).unwrap();
    let file_url = format!("file://{}", path.display());
    let panel = PanelId::new("private-file-tab").unwrap();
    let before = workspace.running.owner.snapshot().await.unwrap();
    let result = workspace
        .running
        .owner
        .apply(DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("workspace-file-browser").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![browser(&panel, &file_url)],
                discard: Default::default(),
            },
        })
        .await;
    let ack = result.expect("the runtime must admit a Browser tab on its own workspace file");
    let opened = workspace.converge(ack.sequence).await;
    let old_url = tabs(&opened, &panel).tabs[0].url.clone();
    assert_eq!(read_fixture_page(&old_url).await, page);

    workspace.running.finish().await;
    tokio::join!(
        observe_disconnect(&mut workspace.a),
        observe_disconnect(&mut workspace.b)
    );
    workspace.running = Serving::start(&workspace.config).await;
    workspace.a.retry().unwrap();
    workspace.b.retry().unwrap();
    let restarted = workspace.running.owner.snapshot().await.unwrap();
    let restored = workspace.converge(restarted.sequence).await;
    assert_ne!(restored.epoch, before.epoch);
    let new_url = tabs(&restored, &panel).tabs[0].url.clone();
    assert_ne!(new_url, old_url);
    assert_eq!(read_fixture_page(&new_url).await, page);
    workspace.finish().await;
}
