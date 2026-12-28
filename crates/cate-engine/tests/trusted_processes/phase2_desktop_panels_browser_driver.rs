use super::*;
use cate_model::{
    Batch, BrowserTabOperation, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{Reply, RpcMethod, browser_data_rpc::PageAction, external_api as api};

struct BrowserCallerFixture {
    _root: TestRun,
    config: EngineConfig,
    owner: ScreenPeer,
    caller: ScreenPeer,
    panel: PanelId,
    session: cate_protocol::terminal_rpc::SessionId,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<cate_engine::LocalServeReport>>,
}

impl BrowserCallerFixture {
    async fn start() -> Self {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut peer, &epoch, &["unmounted-browser-caller"]).await;
        let browser = PanelId::new("unmounted-browser").unwrap();
        let created = panel_change(
            &mut peer,
            &epoch,
            2,
            1,
            Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: browser.clone(),
                        panel: Panel {
                            kind: PanelKind::Browser,
                            title: "Unmounted fixture browser".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::window(cate_model::WindowId::main()),
                    },
                    Operation::EditBrowser {
                        id: browser.clone(),
                        operation: BrowserTabOperation::Navigate {
                            tab: 1,
                            expected_navigation: 0,
                            url: "https://fixture.invalid/unmounted".into(),
                        },
                    },
                ],
                discard: Default::default(),
            },
        )
        .await;
        assert!(matches!(
            created,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("unmounted-browser-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let allow = cate_protocol::cli_rpc::CliPolicy {
            enabled: true,
            ..cate_protocol::cli_rpc::CliPolicy::default()
        };
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let caller = caller_peer(&config, token, false).await;
        Self {
            _root: fixture,
            config,
            owner: peer,
            caller,
            panel: browser,
            session,
            shutdown,
            serving,
        }
    }

    async fn close(self) {
        drop((self.caller, self.owner));
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap().unwrap();
    }
}

#[test]
#[ignore = "gap: browser-page-waits-for-renderer"]
fn browser_page_operation_on_a_tab_that_never_mounts_reports_no_renderer() {
    run(async {
        let mut fixture = BrowserCallerFixture::start().await;
        let browser = fixture.panel.clone();
        let session = fixture.session.clone();
        let request = api::BrowserDriveRequest {
            tab: None,
            target: Some(browser.as_str().to_owned()),
            action: PageAction::Reload,
        };
        let started = tokio::time::Instant::now();
        let reply = timeout(
            Duration::from_secs(8),
            fixture.caller.call::<api::BrowserDrive>(&request),
        )
        .await;
        let elapsed = started.elapsed();

        fixture.close().await;

        let reply = reply.expect("an unmounted Browser request must settle within its deadline");
        let Reply::Ok(value) = reply else {
            panic!("the authorized Browser command must report a typed refusal: {reply:?}");
        };
        let refused = api::BrowserDrive::decode_output(value).unwrap();
        assert!(refused.matches(&request));
        assert_eq!(refused.caller, session);
        assert!(
            matches!(
                &refused.outcome,
                api::BrowserDriveOutcome::Refused {
                    panel,
                    tab: 1,
                    reason: api::BrowserDriveRefusal::NoRenderer,
                } if panel.id == browser
            ),
            "an exact tab that never mounts must report NoRenderer after waiting (elapsed {elapsed:?}): {refused:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(100),
            "the request must allow a renderer to mount before it settles: {elapsed:?}"
        );
    });
}

#[test]
fn cancelling_a_held_browser_action_retires_its_driver_receipt() {
    use cate_protocol::{
        Message, RpcErrorCode,
        browser_data_rpc::{
            DrivenPage, DrivenPages, NextPageOperation, PageOperationOutcome, PageOperationReport,
            PagePoint, ReportPageOperation,
        },
    };
    use cate_transport::Frame;

    run(async {
        let mut fixture = BrowserCallerFixture::start().await;
        let mut driver = browser_peer(&fixture.config, 102, "pageDriver").await;
        let page = DrivenPage {
            panel: fixture.panel.clone(),
            tab: 1,
            navigation: 1,
        };
        let request = api::BrowserDriveRequest {
            tab: None,
            target: Some(fixture.panel.as_str().into()),
            action: PageAction::Click {
                at: PagePoint { x: 20, y: 20 },
                options: Default::default(),
            },
        };
        let poll = driver
            .send::<NextPageOperation>(&DrivenPages {
                pages: vec![page.clone()],
                parked: Vec::new(),
            })
            .await;
        // A separate control request fences declaration on the same connection.
        let _ = caption_snapshot(&mut driver).await;
        let command = fixture.caller.send::<api::BrowserDrive>(&request).await;
        let delivered = timeout(Duration::from_secs(3), driver.receive(poll))
            .await
            .expect("the real runtime must deliver the held click");
        let Reply::Ok(value) = delivered else {
            panic!("the held click was not delivered: {delivered:?}");
        };
        let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
        assert_eq!(operation.page, page);
        assert_eq!(operation.action, request.action);

        fixture
            .caller
            .write
            .enqueue(&Frame::Control(Message::Cancel { id: command }))
            .unwrap();
        fixture.caller.write.flush().await.unwrap();
        let cancelled = fixture.caller.receive(command).await;
        assert!(
            matches!(&cancelled, Reply::Error(error) if error.code == RpcErrorCode::Cancelled),
            "the waiting caller must receive the cancellation: {cancelled:?}"
        );
        let late = driver
            .call::<ReportPageOperation>(&PageOperationReport {
                id: operation.id,
                outcome: PageOperationOutcome::Done,
            })
            .await;
        assert!(
            matches!(&late, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized),
            "a canceled click still admitted a late driver success: {late:?}"
        );

        let next_poll = driver
            .send::<NextPageOperation>(&DrivenPages {
                pages: vec![page],
                parked: Vec::new(),
            })
            .await;
        let next_command = fixture.caller.send::<api::BrowserDrive>(&request).await;
        let next_reply = timeout(Duration::from_secs(3), driver.receive(next_poll))
            .await
            .expect("the fresh click must reach the driver");
        let Reply::Ok(value) = next_reply else {
            panic!("the same driver must still receive a fresh click after cancellation");
        };
        let next = NextPageOperation::decode_output(value).unwrap().unwrap();
        assert_ne!(next.id, operation.id);
        assert_eq!(next.page, operation.page);
        assert_eq!(next.action, request.action);
        assert!(matches!(
            driver
                .call::<ReportPageOperation>(&PageOperationReport {
                    id: next.id,
                    outcome: PageOperationOutcome::Done,
                })
                .await,
            Reply::Ok(_)
        ));
        assert!(matches!(
            fixture.caller.receive(next_command).await,
            Reply::Ok(_)
        ));
        drop(driver);
        fixture.close().await;
    });
}
