use super::{BrowserCanvasDemand, PageWork, PullOutcome, selected_url};
use cate_model::{
    BROWSER_NEW_TAB_URL, Batch, BrowserPanelState, BrowserTabOperation, Document, Operation, Panel,
    PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::browser_data_rpc::{PageAction, PageOperationOutcome, PagePoint};
use std::collections::BTreeSet;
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
            target: PlacementTarget::window(WindowId::main()),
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
            scale: 1000,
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
            scale: 1000,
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
                target: PlacementTarget::window(WindowId::main()),
            }))
            .unwrap();
        while confirmed_url(&connection, &original).as_deref() != Some(initial) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        let mut peer = LocalDocumentSession::new(ClientId::new("page-host-peer").unwrap());
        peer.enable_trust().unwrap();
        peer.connect_to(
            crate::native_ui::worker::lifecycle_test::served(&paths),
            ClientDeclaration {
                kind: Default::default(),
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
        let after_peer = BrowserCanvasDemand {
            navigation: 1,
            generation: 2,
            ..original.clone()
        };
        while confirmed_url(&connection, &after_peer).as_deref() != Some(peer_url) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        // The peer's receipt can be ahead of its document, so the sequence is
        // read where the change has arrived.
        let peer_seq = connection
            .client()
            .unwrap()
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .sequence;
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
        // Asked for changes only, not loaded again.
        assert_eq!(work.refresh.take_due(now), Some(true));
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

#[test]
fn a_new_active_tab_accepts_a_click_only_after_its_own_first_frame() {
    let (mut document, mut first) = browser();
    let first_url = "http://localhost:9000/first";
    let second_url = "http://localhost:9000/second";
    apply(
        &mut document,
        Operation::EditBrowser {
            id: first.panel.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: first.tab,
                expected_navigation: first.navigation,
                url: first_url.into(),
            },
        },
    );
    first.navigation += 1;
    let state = BrowserPanelState::from_panel(&document.panels[&first.panel]).unwrap();
    assert_eq!(state.active_tab, first.tab);
    assert_eq!(selected_url(&state, &first), Some(first_url));
    let now = Instant::now();
    let click = PageAction::Click {
        at: PagePoint { x: 25, y: 30 },
        options: Default::default(),
    };
    let mut work = PageWork::default();
    work.observe(Some((&first, first_url)), now);
    work.refresh.finish(&first, PullOutcome::Frame, now);
    assert_eq!(work.drive(1, &first, first_url, click.clone()), None);

    apply(
        &mut document,
        Operation::EditBrowser {
            id: first.panel.clone(),
            operation: BrowserTabOperation::Open {
                opener: None,
                url: Some(second_url.into()),
            },
        },
    );
    let state = BrowserPanelState::from_panel(&document.panels[&first.panel]).unwrap();
    let active = state
        .tabs
        .iter()
        .find(|tab| tab.id == state.active_tab)
        .unwrap();
    let second = BrowserCanvasDemand {
        tab: active.id,
        navigation: active.navigation,
        generation: first.generation + 1,
        ..first.clone()
    };
    assert_ne!(second.tab, first.tab);
    let url = selected_url(&state, &second).unwrap();
    assert_eq!(url, second_url);
    work.observe(Some((&second, url)), now);
    assert_eq!(work.settled, [(1, PageOperationOutcome::Stale)]);
    work.refresh.finish(&first, PullOutcome::Frame, now);
    assert_eq!(
        work.drive(2, &second, url, click.clone()),
        Some(PageOperationOutcome::NoRenderer)
    );
    assert!(work.driven.is_none());

    work.refresh.finish(&second, PullOutcome::Frame, now);
    assert_eq!(
        work.drive(3, &first, first_url, click.clone()),
        Some(PageOperationOutcome::NoRenderer)
    );
    assert_eq!(work.drive(4, &second, url, click.clone()), None);
    let queued = work.driven.unwrap();
    assert_eq!(
        (queued.id, queued.demand, queued.url, queued.action),
        (4, second, second_url.into(), click)
    );
}

#[test]
#[ignore = "gap: browser-parked-page-operation-staging"]
fn a_parked_browser_page_can_be_staged_for_an_operation() {
    let (mut document, mut demand) = browser();
    let url = "http://localhost:9000/parked";
    apply(
        &mut document,
        Operation::EditBrowser {
            id: demand.panel.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: demand.tab,
                expected_navigation: demand.navigation,
                url: url.into(),
            },
        },
    );
    demand.navigation += 1;
    let state = BrowserPanelState::from_panel(&document.panels[&demand.panel]).unwrap();
    assert_eq!(selected_url(&state, &demand), Some(url));
    let now = Instant::now();
    let click = PageAction::Click {
        at: PagePoint { x: 25, y: 30 },
        options: Default::default(),
    };
    let mut work = PageWork::default();
    work.observe(Some((&demand, url)), now);
    work.refresh.finish(&demand, PullOutcome::Frame, now);
    assert_eq!(work.drive(1, &demand, url, click.clone()), None);
    assert_eq!(work.driven.take().unwrap().demand, demand);

    work.observe(None, now);
    let parked = work.drive(2, &demand, url, click);
    assert_eq!(
        parked, None,
        "the worker must stage the already loaded page for the parked operation"
    );
    assert_eq!(work.driven.unwrap().demand, demand);
}

#[tokio::test]
async fn confirmed_browser_views_admit_only_their_shown_web_tab() {
    use super::{BrowserPages, confirmed_url, document_owner};
    use crate::native_ui::worker::lifecycle_test::fixture_device;
    use cate_client::{DocumentConnectionState, TrustState};
    use cate_desktop::DesktopWorkspaceConnection;
    use cate_test_support::TestRun;
    use std::{fs, path::Path, time::Duration};
    use tokio::{sync::mpsc, time::timeout};

    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let worktree = fixture.root().join("w");
        fs::create_dir(&worktree).unwrap();
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let workspaces = device.workspaces();
        let local = workspaces.open(&worktree).await.unwrap();
        let mut connection = DesktopWorkspaceConnection::Local(Box::new(local));
        let (_, start) = browser();
        let visible = BTreeSet::from([start.panel.clone()]);
        let (frames, mut updates) = mpsc::channel(2);
        let mut pages = BrowserPages::default();

        pages
            .reconcile(
                workspaces,
                &mut connection,
                std::slice::from_ref(&start),
                &visible,
                None,
                Some(&frames),
                false,
                None,
            )
            .await;
        assert!(pages.pages.is_empty(), "no confirmed Browser snapshot");
        assert!(updates.try_recv().is_err());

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

        let first = BrowserCanvasDemand {
            navigation: 1,
            generation: 2,
            ..start.clone()
        };
        let second = BrowserCanvasDemand {
            tab: start.tab + 1,
            navigation: 0,
            generation: 3,
            ..first.clone()
        };
        let initial_url = "http://127.0.0.1:4173/visible";
        let peer_url = "http://127.0.0.1:4173/other";
        let panel_id = start.panel.clone();
        let submit = |connection: &mut DesktopWorkspaceConnection, operations| {
            connection
                .client_mut()
                .unwrap()
                .submit(Batch {
                    operations,
                    discard: Default::default(),
                })
                .unwrap();
        };
        submit(
            &mut connection,
            vec![Operation::CreatePanel {
                id: panel_id.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }],
        );
        loop {
            let client = connection.client_mut().unwrap();
            let confirmed = client.session().core().projection().unwrap().confirmed();
            if let Some(panel) = confirmed.document.panels.get(&panel_id) {
                let state = BrowserPanelState::from_panel(panel).unwrap();
                assert_eq!(state.tabs[0].url, BROWSER_NEW_TAB_URL);
                break;
            }
            client.step().await.unwrap();
        }
        pages
            .reconcile(
                workspaces,
                &mut connection,
                std::slice::from_ref(&start),
                &visible,
                None,
                Some(&frames),
                false,
                None,
            )
            .await;
        assert!(
            pages.pages.is_empty(),
            "the native Start tab has no guest demand"
        );

        let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
            id: panel_id.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: start.tab,
                expected_navigation,
                url: url.into(),
            },
        };
        submit(
            &mut connection,
            vec![
                navigate(0, initial_url),
                Operation::EditBrowser {
                    id: panel_id.clone(),
                    operation: BrowserTabOperation::Open {
                        opener: None,
                        url: Some(peer_url.into()),
                    },
                },
            ],
        );
        while confirmed_url(&connection, &second).as_deref() != Some(peer_url) {
            connection.client_mut().unwrap().step().await.unwrap();
        }
        assert_eq!(
            confirmed_url(&connection, &first).as_deref(),
            Some(initial_url)
        );

        // Another tab is in the confirmed snapshot, but this Canvas shows the first tab.
        pages
            .reconcile(
                workspaces,
                &mut connection,
                std::slice::from_ref(&first),
                &visible,
                None,
                Some(&frames),
                false,
                None,
            )
            .await;
        assert_eq!(pages.pages.len(), 1);
        assert!(pages.is_current(&first, std::slice::from_ref(&first), None));
        assert!(!pages.is_current(&second, std::slice::from_ref(&second), None));
        pages
            .reconcile(
                workspaces,
                &mut connection,
                std::slice::from_ref(&second),
                &visible,
                None,
                Some(&frames),
                false,
                None,
            )
            .await;
        assert!(pages.is_current(&second, std::slice::from_ref(&second), None));
        assert!(!pages.is_current(&first, std::slice::from_ref(&first), None));

        let returned = BrowserCanvasDemand {
            navigation: 2,
            generation: 4,
            ..first
        };
        submit(&mut connection, vec![navigate(1, BROWSER_NEW_TAB_URL)]);
        loop {
            let client = connection.client_mut().unwrap();
            let confirmed = client.session().core().projection().unwrap().confirmed();
            let state =
                BrowserPanelState::from_panel(&confirmed.document.panels[&panel_id]).unwrap();
            if state.tabs[0].navigation == returned.navigation {
                assert_eq!(state.tabs[0].url, BROWSER_NEW_TAB_URL);
                break;
            }
            client.step().await.unwrap();
        }
        pages
            .reconcile(
                workspaces,
                &mut connection,
                std::slice::from_ref(&returned),
                &visible,
                None,
                Some(&frames),
                false,
                None,
            )
            .await;
        assert!(
            pages.pages.is_empty(),
            "returning to Start withdraws the web demand"
        );
        assert!(updates.try_recv().is_err());

        drop(connection);
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })
    .await
    .expect("isolated Browser View admission deadline");
}
