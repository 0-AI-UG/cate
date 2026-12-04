use super::*;
use cate_model::{
    Batch, BrowserTabOperation, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod,
    browser_data_rpc::{
        DrivenPage, DrivenPages, NextPageOperation, PageAction, PageOperationOutcome,
        PageOperationReport, ReportPageOperation,
    },
    external_api as api, presence_rpc as presence,
};

const PANEL: &str = "workspace-browser";
const SOURCE: &str = "http://localhost:4173/parked";
const OTHER: &str = "http://localhost:4173/foreground";

#[test]
fn parking_one_workspace_retires_its_browser_route_without_borrowing_another_driver() {
    run(async {
        let source = Workspace::start(SOURCE).await;
        let other = Workspace::start(OTHER).await;
        assert_ne!(
            source.config.runtime.workspace(),
            other.config.runtime.workspace()
        );
        assert_eq!(source.page, other.page);
        let mut source_owner = ScreenPeer::open(&source.config, Some(93), false).await;
        let mut other_owner = ScreenPeer::open(&other.config, Some(93), false).await;
        let browser = source.page.panel.clone();
        let other_focus = PanelId::new("workspace-terminal").unwrap();
        report_presence(&mut source_owner, Some(&browser)).await;
        report_presence(&mut other_owner, Some(&other_focus)).await;

        let mut source_driver = browser_peer(&source.config, 94, "pageDriver").await;
        let mut other_driver = browser_peer(&other.config, 94, "pageDriver").await;
        let mut source_caller = caller_peer(&source.config, source.token.clone(), false).await;
        let mut other_caller = caller_peer(&other.config, other.token.clone(), false).await;
        let request = api::BrowserDriveRequest {
            target: Some(PANEL.into()),
            action: PageAction::Reload,
        };
        let source_poll = source_driver
            .send::<NextPageOperation>(&source.pages())
            .await;
        let other_poll = other_driver.send::<NextPageOperation>(&other.pages()).await;

        let (source_result, retired_operation, _, other_result) = tokio::join!(
            drive_when_declared(&mut source_caller, &request),
            async {
                let operation = read_operation(&mut source_driver, source_poll, &source.page).await;
                let id = source_driver
                    .send::<NextPageOperation>(&DrivenPages { pages: vec![] })
                    .await;
                assert!(id > source_poll);
                let mut report = report_presence_request(None);
                report.report = 2;
                assert!(matches!(
                    source_owner.call::<presence::Update>(&report).await,
                    Reply::Ok(_)
                ));
                operation.id
            },
            async {
                let operation = read_operation(&mut other_driver, other_poll, &other.page).await;
                assert!(matches!(
                    other_driver
                        .call::<ReportPageOperation>(&PageOperationReport {
                            id: operation.id,
                            outcome: PageOperationOutcome::Done,
                        })
                        .await,
                    Reply::Ok(_)
                ));
            },
            drive_when_declared(&mut other_caller, &request),
        );
        assert!(
            matches!(
                source_result,
                api::BrowserDriveOutcome::Refused {
                    reason: api::BrowserDriveRefusal::NoRenderer,
                    tab: 1,
                    ..
                }
            ),
            "the parked workspace's held operation returned {source_result:?}"
        );
        assert!(matches!(
            other_result,
            api::BrowserDriveOutcome::Done {
                tab: 1,
                navigation: 1,
                ..
            }
        ));

        assert!(matches!(
            source_driver.call::<ReportPageOperation>(&PageOperationReport {
                id: retired_operation,
                outcome: PageOperationOutcome::Done,
            }).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        let parked_result = drive(&mut source_caller, &request).await;
        assert!(matches!(
            parked_result,
            api::BrowserDriveOutcome::Refused {
                reason: api::BrowserDriveRefusal::NoDriver,
                ..
            }
        ));
        assert_eq!(current_focus(&mut source_owner).await, None);
        assert_eq!(current_focus(&mut other_owner).await, Some(other_focus));

        source_caller.next += 1;
        let request_id = source_caller.next;
        source_caller
            .write
            .enqueue(&cate_transport::Frame::Control(
                cate_protocol::Message::Request {
                    id: request_id,
                    method: api::BrowserDrive::SPEC.name.into(),
                    params: serde_json::json!({"target": PANEL, "action": {"kind": "screenshot"}}),
                },
            ))
            .unwrap();
        source_caller.write.flush().await.unwrap();
        assert!(
            matches!(source_caller.receive(request_id).await, Reply::Error(error)
            if error.code == RpcErrorCode::InvalidRequest)
        );
        drop((
            source_owner,
            other_owner,
            source_driver,
            other_driver,
            source_caller,
            other_caller,
        ));
        source.stop().await;
        other.stop().await;
    });
}

struct Workspace {
    _fixture: cate_test_support::TestRun,
    config: EngineConfig,
    stop: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<cate_engine::LocalServeReport>>,
    token: cate_protocol::CallerToken,
    page: DrivenPage,
}

impl Workspace {
    async fn start(url: &str) -> Self {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, closed) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = closed.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(92), false).await;
        create_caller_panels(&mut owner, &epoch, &["workspace-terminal"]).await;
        let panel = PanelId::new(PANEL).unwrap();
        let batch = Batch {
            operations: vec![
                Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Workspace Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: 1,
                    },
                },
                Operation::EditBrowser {
                    id: panel.clone(),
                    operation: BrowserTabOperation::Navigate {
                        tab: 1,
                        expected_navigation: 0,
                        url: url.into(),
                    },
                },
            ],
            discard: Default::default(),
        };
        let reply = panel_change(&mut owner, &epoch, 2, 1, batch).await;
        assert!(matches!(reply, cate_protocol::DocumentRpcResult::Value(_)));
        let session = session_catalog(&mut owner).await.sessions.remove(0).id;
        let marker = fixture.root().join("caller");
        caller_wire_launch(&mut owner, session, &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut policy = cli_policy(&mut owner).await;
        policy.enabled = true;
        policy.browser.control = true;
        assert!(matches!(
            change_cli(&mut owner, &policy).await,
            Reply::Ok(_)
        ));
        Self {
            _fixture: fixture,
            config,
            stop,
            serving,
            token,
            page: DrivenPage {
                panel,
                tab: 1,
                navigation: 1,
            },
        }
    }

    fn pages(&self) -> DrivenPages {
        DrivenPages {
            pages: vec![self.page.clone()],
        }
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.serving.await.unwrap().unwrap();
    }
}

async fn read_operation(
    driver: &mut ScreenPeer,
    id: u64,
    expected: &DrivenPage,
) -> cate_protocol::browser_data_rpc::PageOperation {
    let reply = timeout(Duration::from_secs(5), driver.receive(id))
        .await
        .unwrap();
    let Reply::Ok(value) = reply else {
        panic!("driver did not receive an operation: {reply:?}")
    };
    let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
    assert_eq!(&operation.page, expected);
    assert_eq!(operation.action, PageAction::Reload);
    operation
}

async fn drive(
    caller: &mut ScreenPeer,
    request: &api::BrowserDriveRequest,
) -> api::BrowserDriveOutcome {
    let reply = caller_terminal::<api::BrowserDrive>(caller, request).await;
    let Reply::Ok(value) = reply else {
        panic!("BrowserDrive rejected an authorized request: {reply:?}")
    };
    let reply = api::BrowserDrive::decode_output(value).unwrap();
    assert!(reply.matches(request));
    reply.outcome
}

async fn drive_when_declared(
    caller: &mut ScreenPeer,
    request: &api::BrowserDriveRequest,
) -> api::BrowserDriveOutcome {
    timeout(Duration::from_secs(5), async {
        loop {
            let outcome = drive(caller, request).await;
            if !matches!(
                outcome,
                api::BrowserDriveOutcome::Refused {
                    reason: api::BrowserDriveRefusal::NoDriver,
                    ..
                }
            ) {
                return outcome;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("private page-driver declaration deadline")
}

fn report_presence_request(focused: Option<&PanelId>) -> presence::PresenceReport {
    presence::PresenceReport {
        report: 1,
        viewed: focused.into_iter().cloned().collect(),
        focused: focused.cloned(),
        attention: if focused.is_some() {
            presence::Attention::Active
        } else {
            presence::Attention::Away
        },
        active: focused.is_some(),
    }
}

async fn report_presence(owner: &mut ScreenPeer, panel: Option<&PanelId>) {
    assert!(matches!(
        owner
            .call::<presence::Update>(&report_presence_request(panel))
            .await,
        Reply::Ok(_)
    ));
}

async fn current_focus(owner: &mut ScreenPeer) -> Option<PanelId> {
    let reply = owner
        .call::<presence::Poll>(&presence::PresencePollRequest { after: None })
        .await;
    let Reply::Ok(value) = reply else {
        panic!("presence read failed: {reply:?}")
    };
    let snapshot = presence::Poll::decode_output(value).unwrap();
    snapshot
        .entries
        .iter()
        .find(|peer| peer.connection == snapshot.connection)
        .unwrap()
        .focused
        .clone()
}
