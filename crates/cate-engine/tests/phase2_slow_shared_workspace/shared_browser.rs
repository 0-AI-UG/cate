use super::*;
use cate_model::{BrowserPanelState, BrowserTabOperation, BrowserViewport};
use cate_protocol::{
    DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc::{Apply, DocumentRpcResult},
};
use cate_transport::{Frame, NegotiatedConnection};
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

#[tokio::test]
async fn a_passive_native_browser_observer_sees_one_navigation_per_requested_page() {
    let mut workspace = Workspace::start().await;
    let panel = PanelId::new("watched-browser").unwrap();
    let pages = [
        "http://127.0.0.1:4173/w0",
        "http://127.0.0.1:4173/w1",
        "http://127.0.0.1:4173/w2",
    ];
    submit(&mut workspace.a, browser(&panel, pages[0]));
    let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
        id: panel.clone(),
        operation: BrowserTabOperation::Navigate {
            tab: 1,
            expected_navigation,
            url: url.into(),
        },
    };
    for (navigation, url) in pages.into_iter().enumerate() {
        let navigation = navigation as u64;
        if navigation > 0 {
            submit(&mut workspace.a, navigate(navigation - 1, url));
        }
        let snapshot = workspace.converge(navigation + 1).await;
        let passive = tabs(&snapshot, &panel);
        assert_eq!(passive.active_tab, 1);
        assert_eq!(passive.tabs.len(), 1);
        assert_eq!(passive.tabs[0].id, 1);
        assert_eq!(passive.tabs[0].url, url);
        assert_eq!(passive.tabs[0].navigation, navigation);
        assert_eq!(
            snapshot.client_counters,
            [(ClientId::new("document-a").unwrap(), navigation + 1)].into()
        );

        if navigation > 0 {
            let stale = workspace
                .running
                .owner
                .apply(DocumentMutation {
                    epoch: snapshot.epoch.clone(),
                    base_sequence: snapshot.sequence,
                    key: OperationKey {
                        client: ClientId::new("stale-observer-navigation").unwrap(),
                        counter: 1,
                    },
                    batch: Batch {
                        operations: vec![navigate(navigation - 1, url)],
                        discard: Default::default(),
                    },
                })
                .await;
            assert!(matches!(
                stale,
                Err(DocumentCommandError::InvalidBatch(reason))
                    if reason == "browser navigation changed"
            ));
            assert_eq!(workspace.converge(navigation + 1).await, snapshot);
        }
    }
    workspace.finish().await;
}

#[tokio::test]
async fn both_native_clients_converge_on_viewport_changes_and_reject_invalid_geometry() {
    let mut workspace = Workspace::start().await;
    let panel = PanelId::new("browser-viewport").unwrap();
    submit(
        &mut workspace.a,
        browser(&panel, "http://127.0.0.1:4173/viewport"),
    );
    let first = workspace.converge(1).await;
    assert_eq!(tabs(&first, &panel).viewport, BrowserViewport::Compact);
    let viewport = |expected, viewport| Operation::EditBrowser {
        id: panel.clone(),
        operation: BrowserTabOperation::SetViewport { expected, viewport },
    };
    submit(
        &mut workspace.b,
        viewport(BrowserViewport::Compact, BrowserViewport::Mobile),
    );
    let mobile = workspace.converge(2).await;
    let mobile_state = tabs(&mobile, &panel);
    assert_eq!(mobile_state.viewport, BrowserViewport::Mobile);
    assert_eq!(mobile_state.viewport.dimensions(), Some((390, 844)));

    let invalid = workspace
        .running
        .owner
        .apply(DocumentMutation {
            epoch: mobile.epoch.clone(),
            base_sequence: mobile.sequence,
            key: OperationKey {
                client: ClientId::new("invalid-browser-viewport").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![viewport(
                    BrowserViewport::Mobile,
                    BrowserViewport::Custom {
                        width: 0,
                        height: 844,
                    },
                )],
                discard: Default::default(),
            },
        })
        .await;
    assert!(
        matches!(invalid, Err(DocumentCommandError::InvalidBatch(reason)) if reason == "invalid browser viewport dimensions")
    );
    assert_eq!(workspace.converge(2).await, mobile);

    submit(
        &mut workspace.a,
        viewport(BrowserViewport::Mobile, BrowserViewport::Compact),
    );
    let restored = tabs(&workspace.converge(3).await, &panel);
    assert_eq!(restored, tabs(&first, &panel));
    workspace.finish().await;
}

#[tokio::test]
async fn the_shared_browser_accepts_valid_page_zoom_and_rejects_out_of_range_zoom() {
    let mut workspace = Workspace::start().await;
    let panel = PanelId::new("browser-page-zoom").unwrap();
    submit(
        &mut workspace.a,
        browser(&panel, "http://127.0.0.1:4173/zoom"),
    );
    let first = workspace.converge(1).await;

    let connection = NegotiatedConnection::connect_client(
        connect_local(&workspace.config.runtime.socket())
            .await
            .unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![84],
            name: "browser zoom fixture".into(),
            features: vec!["canvas".into()],
        },
        tokio::time::Instant::now() + WAIT,
    )
    .await
    .unwrap();
    let (mut reader, mut writer) = connection.into_parts();
    let mut replies = Vec::new();
    for (wire, zoom) in [(1, 9.0), (2, 1.5)] {
        // The wire request can carry an out-of-range factor even though the
        // public BrowserZoom constructor rejects it.
        let mut message = Apply::request(
            wire,
            &DocumentMutation {
                epoch: first.epoch.clone(),
                base_sequence: first.sequence,
                key: OperationKey {
                    client: ClientId::new("shared-browser-zoom").unwrap(),
                    counter: 1,
                },
                batch: Batch {
                    operations: vec![Operation::EditBrowser {
                        id: panel.clone(),
                        operation: BrowserTabOperation::Select { tab: 1 },
                    }],
                    discard: Default::default(),
                },
            },
        )
        .unwrap();
        let Message::Request { ref mut params, .. } = message else {
            unreachable!()
        };
        params["batch"]["operations"][0]["operation"] =
            serde_json::json!({"kind": "setZoom", "zoom": zoom});
        writer.enqueue(&Frame::Control(message)).unwrap();
        writer.flush().await.unwrap();
        let Some(Frame::Control(Message::Response { id, reply })) =
            timeout(WAIT, reader.next_frame()).await.unwrap().unwrap()
        else {
            panic!("the native document route lost the zoom reply")
        };
        assert_eq!(id, wire);
        let applied = match &reply {
            Reply::Ok(value) => matches!(
                Apply::decode_output(value.clone()).unwrap(),
                DocumentRpcResult::Value(_)
            ),
            Reply::Error(_) => false,
        };
        replies.push((applied, reply));
        if wire == 1 {
            assert!(!applied, "zoom 9 is above the native page range");
            assert_eq!(workspace.converge(1).await, first);
        }
    }
    drop((reader, writer));
    if replies[1].0 {
        let updated = workspace.converge(2).await;
        assert_eq!(tabs(&updated, &panel).zoom.factor(), 1.5);
    } else {
        assert_eq!(workspace.converge(1).await, first);
    }
    workspace.finish().await;
    assert!(
        replies[1].0,
        "zoom 1.5 should be admitted, while zoom 9 must be rejected; observed {replies:?}"
    );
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
