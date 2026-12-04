use super::{BrowserCanvasDemand, PageWork, PullOutcome, selected_url};
use cate_model::{
    BROWSER_NEW_TAB_URL, Batch, BrowserPanelState, BrowserTabOperation, DockId, Document,
    Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use tokio::time::Instant;

fn browser() -> (Document, BrowserCanvasDemand) {
    let panel = PanelId::new("delayed-browser").unwrap();
    let mut document = Document::default();
    apply(
        &mut document,
        Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Browser,
                title: "Browser".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("browser-stack").unwrap(),
            },
        },
    );
    let state = BrowserPanelState::from_panel(&document.panels[&panel]).unwrap();
    (
        document,
        BrowserCanvasDemand {
            attachment: 1,
            panel,
            tab: state.active_tab,
            navigation: 0,
            generation: 1,
            width: 640,
            height: 480,
        },
    )
}

fn apply(document: &mut Document, operation: Operation) {
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
}

#[test]
fn navigation_received_before_mount_starts_the_current_generation_on_mount() {
    let (mut document, mut demand) = browser();
    let now = Instant::now();
    let mut page = PageWork::default();
    let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
        id: demand.panel.clone(),
        operation: BrowserTabOperation::Navigate {
            tab: demand.tab,
            expected_navigation,
            url: url.into(),
        },
    };
    apply(&mut document, navigate(0, "https://first.example/"));
    apply(&mut document, navigate(1, "https://latest.example/"));
    page.observe(None, now);
    assert_eq!(page.refresh.take_due(now), None);

    let state = BrowserPanelState::from_panel(&document.panels[&demand.panel]).unwrap();
    let stale = BrowserCanvasDemand {
        navigation: 1,
        ..demand.clone()
    };
    assert_eq!(selected_url(&state, &stale), None);
    demand.navigation = 2;
    let url = selected_url(&state, &demand).unwrap();
    assert_eq!(url, "https://latest.example/");
    page.observe(Some((&demand, url)), now);
    assert_eq!(page.refresh.demand.as_ref(), Some(&demand));
    assert!(!page.refresh.finish(&stale, PullOutcome::Frame, now));
    assert_eq!(page.refresh.take_due(now), Some(false));
    assert_eq!(page.refresh.take_due(now), None);
}

#[test]
#[ignore = "gap: browser-readiness-blank-guest"]
fn the_browser_worker_can_admit_the_exact_blank_tab_for_a_ready_request() {
    let (document, demand) = browser();
    let state = BrowserPanelState::from_panel(&document.panels[&demand.panel]).unwrap();
    assert_eq!(state.tabs[0].url, BROWSER_NEW_TAB_URL);
    assert_eq!(state.tabs[0].id, demand.tab);
    assert_eq!(state.tabs[0].navigation, demand.navigation);
    // The demand is explicit here. Merely displaying the new-tab UI never
    // submits a browser viewport demand for this interior address.
    assert_eq!(
        selected_url(&state, &demand),
        Some("about:blank"),
        "the browser worker cannot currently schedule a guest for the new-tab URL"
    );
}

#[tokio::test]
async fn following_a_peer_navigation_does_not_repeat_it_and_only_the_current_local_offer_is_adopted()
 {
    use super::{
        Navigation, NavigationFocus, NavigationStep, PagePull, confirmed_url, document_owner,
    };
    use crate::native_ui::worker::lifecycle_test::fixture_device;
    use cate_client::{DocumentConnectionState, TrustState};
    use cate_desktop::{DesktopWorkspaceConnection, LocalDocumentSession};
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_model::{ClientId, EpochId};
    use cate_protocol::ClientDeclaration;
    use cate_test_support::TestRun;
    use std::{collections::BTreeSet, fs, path::Path, time::Duration};
    use tokio::time::timeout;

    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let worktree = fixture.root().join("w");
        fs::create_dir(&worktree).unwrap();
        let data = fixture.root().join("d");
        let paths = WorkspacePaths::new(&worktree, &DataPaths::new(&data).unwrap()).unwrap();
        let mut device = fixture_device(fixture.root(), data).await;
        let workspaces = device.workspaces();
        let selected = workspaces.open(&worktree).await.unwrap();
        let mut connection = DesktopWorkspaceConnection::Local(Box::new(selected));
        while document_owner(&connection).is_none() {
            let client = connection.client_mut().unwrap();
            if client.session().core().state() == DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                client.decide_trust(true).unwrap();
            }
            connection.step(workspaces.host()).await.unwrap();
        }
        let owner = document_owner(&connection).unwrap();
        let panel = PanelId::new("page-host-browser").unwrap();
        let initial = "http://127.0.0.1:4173/initial";
        let peer_url = "http://127.0.0.1:4173/followed";
        let local_url = "http://127.0.0.1:4173/local-link";
        let batch = |operation| Batch {
            operations: vec![operation],
            discard: Default::default(),
        };
        let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
            id: panel.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: 1,
                expected_navigation,
                url: url.into(),
            },
        };
        let original = BrowserCanvasDemand {
            attachment: 1,
            panel: panel.clone(),
            tab: 1,
            navigation: 0,
            generation: 1,
            width: 640,
            height: 480,
        };
        connection
            .client_mut()
            .unwrap()
            .submit(batch(Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("url".into(), serde_json::json!(initial))]
                        .into_iter()
                        .collect(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("page-host").unwrap(),
                },
            }))
            .unwrap();
        while confirmed_url(&connection, &original).as_deref() != Some(initial) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        let mut peer = LocalDocumentSession::new(ClientId::new("page-host-peer").unwrap());
        peer.enable_trust().unwrap();
        peer.connect(
            &paths.socket(),
            ClientDeclaration {
                public_key: vec![17],
                name: "Private Browser peer".into(),
                features: vec!["canvas".into()],
            },
        )
        .await
        .unwrap();
        while !peer.workspace_ready() {
            peer.step().await.unwrap();
        }
        let peer_edit = peer.submit(batch(navigate(0, peer_url))).unwrap();
        while !peer
            .core()
            .projection()
            .unwrap()
            .exact_edit_accepted(peer_edit)
        {
            peer.step().await.unwrap();
        }
        let peer_seq = peer.core().projection().unwrap().confirmed().sequence;
        let after_peer = BrowserCanvasDemand {
            navigation: 1,
            generation: 2,
            ..original.clone()
        };
        while confirmed_url(&connection, &after_peer).as_deref() != Some(peer_url) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        let focus = NavigationFocus {
            attachment: 1,
            panel: Some(panel.clone()),
            viewed: BTreeSet::from([panel.clone()]),
        };
        let captured = |demand: &BrowserCanvasDemand, url: &str| PagePull {
            demand: demand.clone(),
            url: url.to_owned(),
            owner: owner.clone(),
            focus: Some(focus.clone()),
        };
        let pending_ids = |connection: &DesktopWorkspaceConnection| {
            connection
                .client()
                .unwrap()
                .session()
                .core()
                .projection()
                .unwrap()
                .pending()
                .map(|edit| edit.id)
                .collect::<Vec<_>>()
        };
        let before_echo = pending_ids(&connection);
        let mut work = PageWork::default();
        let now = Instant::now();
        work.observe(Some((&original, initial)), now);
        assert_eq!(work.refresh.take_due(now), Some(false));
        work.observe(Some((&after_peer, peer_url)), now);
        assert_eq!(work.refresh.take_due(now), Some(false));
        for (offered, target) in [
            (captured(&original, initial), local_url),
            (captured(&after_peer, peer_url), peer_url),
            (
                PagePull {
                    owner: (owner.0, EpochId::new("retired-workspace").unwrap()),
                    ..captured(&after_peer, peer_url)
                },
                local_url,
            ),
        ] {
            work.navigation = Some(Navigation::Offered(offered, target.into()));
            assert!(matches!(
                work.navigation_step(&mut connection, Some(&after_peer), Some(&focus), true),
                NavigationStep::Continue
            ));
        }
        let current = connection
            .client()
            .unwrap()
            .session()
            .core()
            .projection()
            .unwrap();
        assert_eq!(current.confirmed().sequence, peer_seq);
        assert_eq!(pending_ids(&connection), before_echo);

        work.navigation = Some(Navigation::Offered(
            captured(&after_peer, peer_url),
            local_url.into(),
        ));
        assert!(matches!(
            work.navigation_step(&mut connection, Some(&after_peer), Some(&focus), true),
            NavigationStep::Wait
        ));
        let Some(Navigation::Awaiting(queued)) = &work.navigation else {
            panic!("the local link did not submit")
        };
        let edit = queued.edit;
        let local = BrowserCanvasDemand {
            navigation: 2,
            generation: 3,
            ..after_peer.clone()
        };
        assert!(matches!(
            work.navigation_step(&mut connection, Some(&local), Some(&focus), true),
            NavigationStep::Wait
        ));
        while confirmed_url(&connection, &local).as_deref() != Some(local_url) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        let NavigationStep::Adopt(visit) =
            work.navigation_step(&mut connection, Some(&local), Some(&focus), true)
        else {
            panic!("the runtime-confirmed local link should adopt exactly once")
        };
        assert_eq!(visit.edit, edit);
        assert_eq!(visit.previous_navigation, 1);
        assert_eq!(visit.tab, local.tab);
        assert_eq!(visit.url, local_url);
        let before_echo = pending_ids(&connection);
        work.navigation = Some(Navigation::Offered(
            captured(&local, local_url),
            local_url.into(),
        ));
        assert!(matches!(
            work.navigation_step(&mut connection, Some(&local), Some(&focus), true),
            NavigationStep::Continue
        ));
        let current = connection
            .client()
            .unwrap()
            .session()
            .core()
            .projection()
            .unwrap();
        assert_eq!(current.confirmed().sequence, peer_seq + 1);
        assert_eq!(pending_ids(&connection), before_echo);

        work.observe(Some((&local, local_url)), now);
        work.refresh.finish(&local, PullOutcome::Frame, now);
        work.observe(Some((&local, local_url)), now);
        assert_eq!(work.refresh.take_due(now), None);
        connection
            .client_mut()
            .unwrap()
            .submit(batch(navigate(local.navigation, local_url)))
            .unwrap();
        let same_address = BrowserCanvasDemand {
            navigation: 3,
            generation: 4,
            ..local
        };
        while confirmed_url(&connection, &same_address).as_deref() != Some(local_url) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        work.observe(Some((&same_address, local_url)), now);
        assert_eq!(work.refresh.take_due(now), Some(false));
        assert_eq!(
            connection
                .client()
                .unwrap()
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .sequence,
            peer_seq + 2
        );
        drop((peer, connection));
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })
    .await
    .expect("isolated Browser navigation provenance deadline");
}
