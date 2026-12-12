use super::*;
use cate_model::{
    Batch, BrowserTabOperation, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{
    Reply, RpcMethod,
    browser_data_rpc::{
        DrivenPage, DrivenPages, NextPageOperation, PageAction, PageOperationResult,
        PageResultReport, ReportPageResult,
    },
    external_api as api,
};

#[test]
fn authenticated_ax_snapshot_preserves_the_reported_page_failure() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut desktop = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut desktop, &epoch, &["ax-snapshot-caller"]).await;
        let browser = PanelId::new("ax-snapshot-browser").unwrap();
        // The private destination has no document. The test drives the same
        // page failure from a declared desktop peer after checking this control.
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/unavailable", origin.local_addr().unwrap());
        let created = panel_change(
            &mut desktop,
            &epoch,
            2,
            1,
            Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: browser.clone(),
                        panel: Panel {
                            kind: PanelKind::Browser,
                            title: "Unavailable AX fixture".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Tab {
                            stack: DockId::new("main").unwrap(),
                            index: 1,
                        },
                    },
                    Operation::EditBrowser {
                        id: browser.clone(),
                        operation: BrowserTabOperation::Navigate {
                            tab: 1,
                            expected_navigation: 0,
                            url: url.clone(),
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
        let session = session_catalog(&mut desktop).await.sessions.remove(0).id;
        let marker = fixture.root().join("ax-caller");
        caller_wire_launch(&mut desktop, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let policy = cate_protocol::cli_rpc::CliPolicy {
            enabled: true,
            control: false,
            ..cate_protocol::cli_rpc::CliPolicy::default()
        };
        assert!(matches!(
            change_cli(&mut desktop, &policy).await,
            Reply::Ok(_)
        ));
        let cli = std::env::var_os("CATE_TEST_CLI").expect("inject the current Cate CLI");
        let command = |action| {
            let mut command = tokio::process::Command::new(&cli);
            command
                .args(["browser", action, "--json", "--target", browser.as_str()])
                .env_clear()
                .env("CATE_SOCKET", config.runtime.socket())
                .env("CATE_TOKEN", token.as_str())
                .kill_on_drop(true);
            command
        };
        let tabs = command("tabs").output().await.unwrap();
        assert!(
            tabs.status.success(),
            "live Browser tab query failed: {}",
            String::from_utf8_lossy(&tabs.stderr)
        );
        let receipt: api::BrowserTabsReply = serde_json::from_slice(&tabs.stdout).unwrap();
        assert_eq!(receipt.caller, session);
        let api::BrowserTabsOutcome::Listed {
            panel,
            active_tab,
            tabs,
            ..
        } = receipt.outcome
        else {
            panic!("the authenticated private target must resolve to a Browser tab");
        };
        assert_eq!(panel.id, browser);
        assert_eq!(active_tab, 1);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].url, url);

        let unavailable = command("snapshot").output().await.unwrap();
        assert_eq!(unavailable.status.code(), Some(1));
        let reply: api::BrowserDriveReply = serde_json::from_slice(&unavailable.stdout).unwrap();
        assert_eq!(reply.caller, session);
        assert!(matches!(
            reply.outcome,
            api::BrowserDriveOutcome::Refused {
                panel,
                tab: 1,
                reason: api::BrowserDriveRefusal::NoDriver,
            } if panel.id == browser
        ));

        let mut driver = super::browser_drive::browser_peer(&config, 102, "pageDriver").await;
        let page = DrivenPage {
            panel: browser.clone(),
            tab: 1,
            navigation: 1,
        };
        let request = DrivenPages {
            pages: vec![page.clone()],
        };
        let snapshot = timeout(Duration::from_secs(8), async {
            let (snapshot, ()) = tokio::join!(
                async {
                    loop {
                        let output = command("snapshot").output().await.unwrap();
                        assert_eq!(output.status.code(), Some(1));
                        let reply: api::BrowserDriveReply =
                            serde_json::from_slice(&output.stdout).unwrap();
                        assert_eq!(reply.caller, session);
                        if !matches!(
                            reply.outcome,
                            api::BrowserDriveOutcome::Refused {
                                reason: api::BrowserDriveRefusal::NoDriver,
                                ..
                            },
                        ) {
                            break reply.outcome;
                        }
                        // Driver admission and CLI calls run on separate connections.
                        sleep(Duration::from_millis(10)).await;
                    }
                },
                async {
                    let Reply::Ok(operation) = driver.call::<NextPageOperation>(&request).await
                    else {
                        panic!("the declared driver must receive the snapshot");
                    };
                    let operation = NextPageOperation::decode_output(operation)
                        .unwrap()
                        .unwrap();
                    assert_eq!(operation.page, page);
                    assert_eq!(
                        operation.action,
                        PageAction::Snapshot {
                            element: None,
                            baseline: None
                        }
                    );
                    assert!(matches!(
                        driver
                            .call::<ReportPageResult>(&PageResultReport {
                                id: operation.id,
                                result: PageOperationResult::Failed {
                                    message: "target crashed".into(),
                                },
                            })
                            .await,
                        Reply::Ok(_)
                    ));
                }
            );
            snapshot
        })
        .await
        .expect("an admitted snapshot failure must settle instead of hanging");
        drop(driver);
        drop(desktop);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(matches!(
            snapshot,
            api::BrowserDriveOutcome::Failed { panel, tab: 1, message }
            if panel.id == browser && message == "target crashed"
        ));
    });
}
