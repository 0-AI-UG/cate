use super::*;

#[path = "browser_tabs/phase2_browser_service_dispatch.rs"]
mod phase2_browser_service_dispatch;
#[path = "browser_tabs/phase2_browser_session_contract.rs"]
mod phase2_browser_session_contract;
#[path = "browser_tabs/phase2_surface_reconnect.rs"]
mod phase2_surface_reconnect;

#[test]
fn browser_tab_listing_needs_browser_read_and_resolves_only_browser_panels() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcMethod, external_api as api};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut peer, &epoch, &["tabs-caller"]).await;
        let browser = PanelId::new("tabs-browser").unwrap();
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
                            title: "Browser".into(),
                            canvas: None,
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target: PlacementTarget::window(cate_model::WindowId::main()),
                    },
                    Operation::EditBrowser {
                        id: browser.clone(),
                        operation: BrowserTabOperation::Navigate {
                            tab: 1,
                            expected_navigation: 0,
                            url: "http://localhost:4173/".into(),
                        },
                    },
                    Operation::EditBrowser {
                        id: browser.clone(),
                        operation: BrowserTabOperation::Open {
                            url: Some("https://example.com/docs".into()),
                        },
                    },
                ],
                discard: Default::default(),
            },
        )
        .await;
        assert!(
            matches!(created, cate_protocol::DocumentRpcResult::Value(_)),
            "browser panel creation rejected: {created:?}"
        );
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("tabs-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let request = api::BrowserTabsRequest { target: None };

        // Listing only reads, so it works without control.
        let allow = cate_protocol::cli_rpc::CliPolicy {
            enabled: true,
            ..cate_protocol::cli_rpc::CliPolicy::default()
        };
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        let reply = caller.call::<api::BrowserTabs>(&request).await;
        let Reply::Ok(value) = reply else {
            panic!("browser tab listing failed: {reply:?}")
        };
        let listed = api::BrowserTabs::decode_output(value).unwrap();
        assert!(listed.matches(&request));
        assert_eq!(listed.caller, session);
        let api::BrowserTabsOutcome::Listed {
            panel,
            source,
            active_tab,
            tabs,
        } = listed.outcome
        else {
            panic!("the only browser panel was not resolved")
        };
        assert_eq!(panel.id, browser);
        assert_eq!(source, api::TargetSource::PlacementGroup);
        assert_eq!(active_tab, 2);
        assert_eq!(
            tabs.iter()
                .map(|tab| (tab.id, tab.url.as_str(), tab.navigation))
                .collect::<Vec<_>>(),
            [
                (1, "http://localhost:4173/", 1),
                (2, "https://example.com/docs", 0)
            ]
        );

        let terminal = api::BrowserTabsRequest {
            target: Some("tabs-caller".into()),
        };
        let Reply::Ok(value) = caller.call::<api::BrowserTabs>(&terminal).await else {
            panic!("ineligible target was not answered")
        };
        let rejected = api::BrowserTabs::decode_output(value).unwrap();
        assert!(rejected.matches(&terminal));
        assert!(matches!(
            rejected.outcome,
            api::BrowserTabsOutcome::Rejected { rejection }
                if rejection.reason == api::TargetFailure::Ineligible
        ));
        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn browser_edits_need_browser_control_and_record_navigation_intent() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, external_api as api};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut peer, &epoch, &["edit-caller"]).await;
        let browser = PanelId::new("edit-browser").unwrap();
        let created = panel_change(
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
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::window(cate_model::WindowId::main()),
                }],
                discard: Default::default(),
            },
        )
        .await;
        assert!(
            matches!(created, cate_protocol::DocumentRpcResult::Value(_)),
            "browser panel creation rejected: {created:?}"
        );
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("edit-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let goto = api::BrowserEditRequest {
            target: None,
            action: api::BrowserEditAction::Goto {
                url: "http://localhost:4173/".into(),
                tab: None,
            },
        };

        // Listing only reads, so it works without control.
        let mut allow = cate_protocol::cli_rpc::CliPolicy {
            enabled: true,
            control: false,
            ..cate_protocol::cli_rpc::CliPolicy::default()
        };
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        assert!(
            matches!(caller.call::<api::BrowserEdit>(&goto).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized),
            "Browser read must not grant Browser control"
        );

        allow.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        macro_rules! edit {
            ($request:expr) => {{
                let request: api::BrowserEditRequest = $request;
                let Reply::Ok(value) =
                    caller_terminal::<api::BrowserEdit>(&mut caller, &request).await
                else {
                    panic!("browser edit failed")
                };
                let reply = api::BrowserEdit::decode_output(value).unwrap();
                assert!(reply.matches(&request), "{reply:?}");
                reply
            }};
        }

        let navigated = edit!(goto.clone());
        let api::BrowserEditOutcome::Applied { tab, tabs, .. } = navigated.outcome else {
            panic!("goto was not applied: {navigated:?}")
        };
        assert_eq!(tab, 1);
        assert_eq!(
            (tabs[0].url.as_str(), tabs[0].navigation),
            ("http://localhost:4173/", 1)
        );

        let opened = edit!(api::BrowserEditRequest {
            target: Some("edit-browser".into()),
            action: api::BrowserEditAction::OpenTab {
                url: Some("https://example.com/docs".into()),
            },
        });
        let api::BrowserEditOutcome::Applied {
            tab, active_tab, ..
        } = opened.outcome
        else {
            panic!("new tab was not applied")
        };
        assert_eq!((tab, active_tab), (2, 2));

        let selected = edit!(api::BrowserEditRequest {
            target: None,
            action: api::BrowserEditAction::SelectTab { tab: 1 },
        });
        assert!(matches!(
            selected.outcome,
            api::BrowserEditOutcome::Applied { active_tab: 1, .. }
        ));

        let missing = edit!(api::BrowserEditRequest {
            target: None,
            action: api::BrowserEditAction::CloseTab { tab: Some(9) },
        });
        assert!(matches!(
            missing.outcome,
            api::BrowserEditOutcome::Refused {
                reason: api::BrowserEditRefusal::NoSuchTab,
                ..
            }
        ));

        let closed = edit!(api::BrowserEditRequest {
            target: None,
            action: api::BrowserEditAction::CloseTab { tab: None },
        });
        let api::BrowserEditOutcome::Applied { tab, tabs, .. } = closed.outcome else {
            panic!("close was not applied")
        };
        assert_eq!(tab, 1);
        assert_eq!(tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [2]);

        let terminal = api::BrowserEditRequest {
            target: Some("edit-caller".into()),
            action: api::BrowserEditAction::CloseTab { tab: None },
        };
        assert!(matches!(
            edit!(terminal).outcome,
            api::BrowserEditOutcome::Rejected { rejection }
                if rejection.reason == api::TargetFailure::Ineligible
        ));
        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn a_browser_panel_takes_a_size_only_on_a_canvas_and_above_its_minimum() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcMethod, external_api as api};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut peer, &epoch, &["resize-caller"]).await;
        let canvas = CanvasId::new("resize-canvas").unwrap();
        let node = NodeId::new("resize-node").unwrap();
        let holder = PanelId::new("resize-holder").unwrap();
        let browser = PanelId::new("resize-browser").unwrap();
        let record = |kind, canvas| Panel {
            kind,
            title: "Panel".into(),
            canvas,
            worktree: None,
            fields: BTreeMap::new(),
        };
        let held = panel_change(
            &mut peer,
            &epoch,
            2,
            1,
            Batch {
                operations: vec![Operation::CreatePanel {
                    id: holder.clone(),
                    panel: record(PanelKind::Surface, None),
                    target: PlacementTarget::window(WindowId::main()),
                }],
                discard: Default::default(),
            },
        )
        .await;
        let cate_protocol::DocumentRpcResult::Value(held) = held else {
            panic!("panel creation rejected: {held:?}")
        };
        let created = panel_change(
            &mut peer,
            &epoch,
            3,
            held.sequence,
            Batch {
                operations: vec![
                    Operation::ReplacePanel {
                        id: holder.clone(),
                        panel: record(PanelKind::Canvas, Some(canvas.clone())),
                    },
                    Operation::CreatePanel {
                        id: browser.clone(),
                        panel: record(PanelKind::Browser, None),
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: DockId::new("resize-stack").unwrap(),
                            rect: Rect {
                                x: 10.0,
                                y: 20.0,
                                width: 640.0,
                                height: 500.0,
                            },
                        },
                    },
                ],
                discard: Default::default(),
            },
        )
        .await;
        assert!(
            matches!(created, cate_protocol::DocumentRpcResult::Value(_)),
            "canvas creation rejected: {created:?}"
        );
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("resize-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let allow = cate_protocol::cli_rpc::CliPolicy {
            enabled: true,
            control: true,
            ..cate_protocol::cli_rpc::CliPolicy::default()
        };
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        for (width, height, refused) in [
            (900, 700, None),
            (399, 700, Some(api::BrowserEditRefusal::TooSmall)),
        ] {
            let request = api::BrowserEditRequest {
                target: Some("resize-browser".into()),
                action: api::BrowserEditAction::Resize { width, height },
            };
            let Reply::Ok(value) = caller.call::<api::BrowserEdit>(&request).await else {
                panic!("resize was not answered")
            };
            let reply = api::BrowserEdit::decode_output(value).unwrap();
            assert!(reply.matches(&request));
            match (reply.outcome, refused) {
                (api::BrowserEditOutcome::Applied { .. }, None) => {}
                (api::BrowserEditOutcome::Refused { reason, .. }, Some(wanted)) => {
                    assert_eq!(reason, wanted);
                }
                (outcome, _) => panic!("{width}x{height}: {outcome:?}"),
            }
        }
        let Reply::Ok(value) =
            caller_terminal::<cate_protocol::document_rpc::Snapshot>(&mut peer, &()).await
        else {
            panic!("no document")
        };
        let cate_protocol::DocumentRpcResult::Value(snapshot) =
            cate_protocol::document_rpc::Snapshot::decode_output(value).unwrap()
        else {
            panic!("no document")
        };
        assert_eq!(
            snapshot.document.canvases[&canvas].nodes[&node].rect,
            Rect {
                x: 10.0,
                y: 20.0,
                width: 900.0,
                height: 700.0,
            }
        );
        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
