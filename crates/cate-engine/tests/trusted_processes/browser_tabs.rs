use super::*;

#[test]
fn browser_tab_listing_needs_browser_read_and_resolves_only_browser_panels() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, cli_rpc::*, external_api as api};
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

        let state = cli_policy(&mut peer).await;
        let mut allow = CliChange {
            expected: state.cursor,
            policy: state.policy,
        };
        allow.policy.enabled = true;
        allow.policy.panels.read = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        assert!(
            matches!(caller.call::<api::BrowserTabs>(&request).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized),
            "Panels read must not grant Browser read"
        );

        let state = cli_policy(&mut peer).await;
        allow.expected = state.cursor;
        allow.policy.browser.read = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let Reply::Ok(value) = caller.call::<api::BrowserTabs>(&request).await else {
            panic!("browser tab listing failed")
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
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, cli_rpc::*, external_api as api};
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
                    target: PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: 1,
                    },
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

        let state = cli_policy(&mut peer).await;
        let mut allow = CliChange {
            expected: state.cursor,
            policy: state.policy,
        };
        allow.policy.enabled = true;
        allow.policy.browser.read = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        assert!(
            matches!(caller.call::<api::BrowserEdit>(&goto).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized),
            "Browser read must not grant Browser control"
        );

        let state = cli_policy(&mut peer).await;
        allow.expected = state.cursor;
        allow.policy.browser.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        macro_rules! edit {
            ($request:expr) => {{
                let request: api::BrowserEditRequest = $request;
                let Reply::Ok(value) = caller.call::<api::BrowserEdit>(&request).await else {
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
