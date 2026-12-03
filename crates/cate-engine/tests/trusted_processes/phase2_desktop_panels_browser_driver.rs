use super::*;
use cate_model::{
    Batch, BrowserTabOperation, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{Reply, RpcMethod, browser_data_rpc::PageAction, external_api as api};

#[test]
#[ignore = "gap: browser-page-waits-for-renderer"]
fn browser_page_operation_on_a_tab_that_never_mounts_reports_no_renderer() {
    run(async {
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
        let mut allow = cate_protocol::cli_rpc::CliPolicy::default();
        allow.enabled = true;
        allow.browser.read = true;
        allow.browser.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        let request = api::BrowserDriveRequest {
            target: Some(browser.as_str().to_owned()),
            action: PageAction::Reload,
        };
        let started = tokio::time::Instant::now();
        let reply = timeout(
            Duration::from_secs(8),
            caller.call::<api::BrowserDrive>(&request),
        )
        .await;
        let elapsed = started.elapsed();

        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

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
