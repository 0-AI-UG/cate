use super::*;
use cate_client::{ConnectionFailure, ReconnectState};
use cate_desktop::{LocalDocumentSession, LocalReconnectProgress, LocalReconnectSession};
use cate_model::{Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget};
use cate_protocol::{
    DocumentRpcResult, Reply, RpcMethod, VersionInfo,
    browser_data_rpc::{DrivenPage, DrivenPages, PageAction, PageOperationOutcome},
    cli_rpc::CliPolicy,
    external_api as api,
};
use cate_transport::{LocalListener, NegotiatedConnection};

async fn attach_driver(driver: &mut LocalReconnectSession) {
    driver.retry().unwrap();
    timeout(Duration::from_secs(3), async {
        while !matches!(driver.state(), ReconnectState::Live { .. }) {
            driver.step().await.unwrap();
        }
    })
    .await
    .expect("workspace driver did not attach");
}

async fn route(
    driver: &mut LocalReconnectSession,
    caller: &mut ScreenPeer,
    page: &DrivenPage,
    text: &str,
) -> u64 {
    assert!(driver.declare_driven_browser_pages(DrivenPages {
        pages: vec![page.clone()],
    }));
    let action = PageAction::Type { text: text.into() };
    let request = api::BrowserDriveRequest {
        target: None,
        action: action.clone(),
    };
    let response = async {
        loop {
            let Reply::Ok(raw) = caller.call::<api::BrowserDrive>(&request).await else {
                panic!("runtime refused the admitted Browser caller");
            };
            let reply = api::BrowserDrive::decode_output(raw).unwrap();
            assert!(reply.matches(&request));
            match reply.outcome {
                api::BrowserDriveOutcome::Refused {
                    reason: api::BrowserDriveRefusal::NoDriver,
                    ..
                } => sleep(Duration::from_millis(5)).await,
                done => break done,
            }
        }
    };
    tokio::pin!(response);
    timeout(Duration::from_secs(5), async {
        let mut delivered = None;
        loop {
            tokio::select! {
                response = &mut response => {
                    let api::BrowserDriveOutcome::Done { panel, tab, navigation, .. } = response else {
                        panic!("surface action did not complete: {response:?}");
                    };
                    assert_eq!((panel.id, tab, navigation), (page.panel.clone(), page.tab, page.navigation));
                    return delivered.expect("the driver reported an observed operation");
                }
                step = driver.step() => {
                    step.unwrap();
                    if let Some(operation) = driver.take_browser_page_operation() {
                        assert_eq!(operation.page, *page);
                        assert_eq!(operation.action, action);
                        assert!(delivered.replace(operation.id).is_none());
                        assert!(driver.report_browser_page_operation(
                            operation.id, PageOperationOutcome::Done
                        ));
                    }
                }
            }
        }
    })
    .await
    .expect("authenticated page operation deadline")
}

#[test]
fn the_same_page_driver_routes_requests_after_wire_replacement_and_reconnect() {
    run(async {
        let (fixture, config) = config();
        cate_foundation::prepare_private_directory(config.runtime.directory()).unwrap();
        let mismatched = LocalListener::bind(&config.runtime.socket()).unwrap();
        let mut declaration = screen_declaration(108);
        declaration.features.push("pageDriver".into());
        let mut driver = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("legacy-surface-driver").unwrap()),
            config.runtime.socket(),
            declaration.clone(),
        );
        let incompatible = async {
            let stream = mismatched.accept().await.unwrap();
            let mut version = VersionInfo::default();
            version.compatibility += 1;
            let handshake = NegotiatedConnection::accept(
                stream,
                version,
                tokio::time::Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap();
            assert_eq!(handshake.peer_client(), Some(&declaration));
            assert_ne!(
                handshake.compatibility(),
                cate_protocol::Compatibility::Compatible
            );
        };
        let open = async {
            assert_eq!(
                driver.step().await.unwrap(),
                LocalReconnectProgress::AttemptStarted
            );
            assert_eq!(
                driver.step().await.unwrap(),
                LocalReconnectProgress::ConnectionFailed
            );
            assert_eq!(
                driver.state(),
                ReconnectState::Blocked {
                    reason: ConnectionFailure::Incompatible
                }
            );
        };
        tokio::join!(incompatible, open);
        drop(mismatched);

        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(109), false).await;
        create_caller_panels(&mut peer, &epoch, &["surface-caller"]).await;
        let browser = PanelId::new("surface-browser").unwrap();
        assert!(matches!(
            panel_change(
                &mut peer,
                &epoch,
                2,
                1,
                Batch {
                    operations: vec![Operation::CreatePanel {
                        id: browser.clone(),
                        panel: Panel {
                            kind: PanelKind::Browser,
                            title: "Browser".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Tab {
                            stack: DockId::new("main").unwrap(),
                            index: 1
                        },
                    }],
                    discard: Default::default(),
                }
            )
            .await,
            DocumentRpcResult::Value(_)
        ));

        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("surface-authenticated-caller");
        caller_wire_launch(&mut peer, session, &marker).await;
        let token = captured_caller(&marker, &config).await;
        let policy = CliPolicy {
            enabled: true,
            control: true,
            ..CliPolicy::default()
        };
        assert!(matches!(change_cli(&mut peer, &policy).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        let page = DrivenPage {
            panel: browser,
            tab: 1,
            navigation: 0,
        };

        attach_driver(&mut driver).await;
        let first = route(&mut driver, &mut caller, &page, "first surface request").await;
        attach_driver(&mut driver).await;
        let second = route(&mut driver, &mut caller, &page, "second surface request").await;
        assert!(second > first);

        drop((caller, peer, driver));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
