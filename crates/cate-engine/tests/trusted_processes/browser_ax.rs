use super::*;
use cate_model::{
    Batch, BrowserTabOperation, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{Reply, external_api as api};

#[test]
#[ignore = "gap: browser-ax-snapshot-unavailable-page"]
fn authenticated_ax_snapshot_reports_the_unavailable_page_instead_of_an_empty_tree() {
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
        // Reserve a private destination without serving a document or attaching
        // a renderer. The read-only CLI must still resolve this exact tab.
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
        let mut policy = cate_protocol::cli_rpc::CliPolicy::default();
        policy.enabled = true;
        policy.browser.read = true;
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

        let snapshot = timeout(Duration::from_secs(20), command("snapshot").output())
            .await
            .expect("an unavailable page must settle instead of hanging")
            .unwrap();
        drop(desktop);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let stdout = String::from_utf8_lossy(&snapshot.stdout);
        let stderr = String::from_utf8_lossy(&snapshot.stderr);
        let diagnostic = format!("{stdout}\n{stderr}");
        assert!(
            !snapshot.status.success()
                && ["no-renderer", "noRenderer", "NoRenderer"]
                    .iter()
                    .any(|reason| diagnostic.contains(reason)),
            "AX snapshot must report the unavailable renderer for the authenticated Browser tab (status {}): {diagnostic}",
            snapshot.status,
        );
    });
}
