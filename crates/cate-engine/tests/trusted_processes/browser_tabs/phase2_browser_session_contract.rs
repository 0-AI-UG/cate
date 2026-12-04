use super::*;
use cate_model::{
    BROWSER_NEW_TAB_URL, Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{DocumentRpcResult, Reply, RpcMethod, external_api as api};

async fn call<M: RpcMethod>(peer: &mut ScreenPeer, request: &M::Params) -> M::Output {
    let reply = caller_terminal::<M>(peer, request).await;
    let Reply::Ok(value) = reply else {
        panic!("expected a typed Browser session reply: {reply:?}");
    };
    M::decode_output(value).unwrap()
}

#[test]
fn browser_callers_keep_exact_panel_and_tab_receipts_across_open_select_and_close() {
    use api::{BrowserEditAction as Edit, BrowserEditOutcome as Edited, BrowserTabsOutcome};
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
        let names = ["session-one", "session-two"];
        create_caller_panels(&mut peer, &epoch, &names).await;
        let browsers = ["browser-one", "browser-two"].map(|name| PanelId::new(name).unwrap());
        let operations = browsers
            .iter()
            .enumerate()
            .map(|(index, id)| Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: BTreeMap::new(),
                },
                target: PlacementTarget::Tab {
                    stack: DockId::new("main").unwrap(),
                    index: index + names.len(),
                },
            })
            .collect();
        assert!(matches!(
            panel_change(
                &mut peer,
                &epoch,
                2,
                1,
                Batch {
                    operations,
                    discard: Default::default()
                }
            )
            .await,
            DocumentRpcResult::Value(_)
        ));
        let mut allow = cate_protocol::cli_rpc::CliPolicy::default();
        allow.enabled = true;
        allow.panels.read = true;
        allow.panels.control = true;
        allow.browser.read = true;
        allow.browser.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));

        let sessions = session_catalog(&mut peer).await.sessions;
        let ids = names.map(|name| {
            sessions
                .iter()
                .find(|info| info.id.panel.as_str() == name)
                .unwrap()
                .id
                .clone()
        });
        let mut callers = Vec::new();
        for (name, id) in names.into_iter().zip(&ids) {
            let marker = fixture.root().join(name);
            caller_wire_launch(&mut peer, id.clone(), &marker).await;
            let token = captured_caller(&marker, &config).await;
            callers.push(caller_peer(&config, token, false).await);
        }
        let [one, two] = callers.as_mut_slice() else {
            unreachable!()
        };
        let automatic = api::BrowserTabsRequest { target: None };
        let ambiguous = call::<api::BrowserTabs>(one, &automatic).await;
        assert_eq!(ambiguous.caller, ids[0]);
        assert!(
            matches!(ambiguous.outcome, BrowserTabsOutcome::Rejected { rejection }
            if rejection.reason == api::TargetFailure::Ambiguous && rejection.candidates == browsers)
        );

        for (index, caller) in [&mut *one, &mut *two].into_iter().enumerate() {
            let state = target_state(caller).await;
            assert_eq!(state.cursor.caller, ids[index]);
            let set = api::TargetChange {
                expected: state.cursor,
                selector: Some(browsers[index].as_str().to_owned()),
            };
            let Reply::Ok(value) = target_change(caller, &set).await else {
                panic!("could not set caller Browser target")
            };
            let changed = api::ChangeTarget::decode_output(value).unwrap();
            assert!(changed.matches(&set));
            assert_eq!(changed.state.target.as_ref(), Some(&browsers[index]));
            let open = api::BrowserEditRequest {
                target: None,
                action: Edit::OpenTab {
                    url: Some(format!("http://127.0.0.1:4173/session-{index}")),
                },
            };
            let opened = call::<api::BrowserEdit>(caller, &open).await;
            assert!(opened.matches(&open));
            assert_eq!(opened.caller, ids[index]);
            assert!(
                matches!(opened.outcome, Edited::Applied { panel, source: api::TargetSource::Sticky, tab: 2, active_tab: 2, .. }
                if panel.id == browsers[index])
            );
        }

        let edit = |action| api::BrowserEditRequest {
            target: None,
            action,
        };
        let navigate = edit(Edit::Goto {
            url: "http://127.0.0.1:4173/explicit-tab".into(),
            tab: Some(1),
        });
        let navigated = call::<api::BrowserEdit>(one, &navigate).await;
        assert!(navigated.matches(&navigate));
        assert!(
            matches!(navigated.outcome, Edited::Applied { tab: 1, active_tab: 2, tabs, .. }
            if tabs[0].navigation == 1 && tabs[1].navigation == 0)
        );
        let selected = call::<api::BrowserEdit>(one, &edit(Edit::SelectTab { tab: 1 })).await;
        assert!(matches!(
            selected.outcome,
            Edited::Applied {
                tab: 1,
                active_tab: 1,
                ..
            }
        ));
        let closed = call::<api::BrowserEdit>(one, &edit(Edit::CloseTab { tab: None })).await;
        assert!(
            matches!(closed.outcome, Edited::Applied { tab: 1, active_tab: 2, tabs, .. }
            if tabs.iter().map(|tab| tab.id).eq([2]))
        );
        for action in [
            Edit::SelectTab { tab: 1 },
            Edit::CloseTab { tab: Some(1) },
            Edit::Goto {
                url: "http://127.0.0.1:4173/stale-tab".into(),
                tab: Some(1),
            },
        ] {
            let stale = call::<api::BrowserEdit>(one, &edit(action)).await;
            assert_eq!(stale.sequence, closed.sequence);
            assert_eq!(stale.caller, ids[0]);
            assert!(
                matches!(stale.outcome, Edited::Refused { panel, reason: api::BrowserEditRefusal::NoSuchTab }
                if panel.id == browsers[0])
            );
        }
        let last = call::<api::BrowserEdit>(one, &edit(Edit::CloseTab { tab: Some(2) })).await;
        assert!(
            matches!(last.outcome, Edited::Applied { tab: 2, active_tab: 3, tabs, .. }
            if tabs.len() == 1 && tabs[0].id == 3 && tabs[0].url == BROWSER_NEW_TAB_URL)
        );
        let explicit = api::BrowserTabsRequest {
            target: Some(browsers[0].as_str().to_owned()),
        };
        let other = call::<api::BrowserTabs>(two, &explicit).await;
        assert_eq!(other.caller, ids[1]);
        assert!(
            matches!(other.outcome, BrowserTabsOutcome::Listed { panel, source: api::TargetSource::Exact, active_tab: 3, .. }
            if panel.id == browsers[0])
        );
        let own = call::<api::BrowserTabs>(two, &automatic).await;
        assert!(
            matches!(own.outcome, BrowserTabsOutcome::Listed { panel, source: api::TargetSource::Sticky, active_tab: 2, tabs }
            if panel.id == browsers[1] && tabs.len() == 2 && tabs[1].url == "http://127.0.0.1:4173/session-1")
        );

        let shared_open = api::BrowserEditRequest {
            target: explicit.target.clone(),
            action: Edit::OpenTab { url: None },
        };
        let opened_by_two = call::<api::BrowserEdit>(two, &shared_open).await;
        assert_eq!(opened_by_two.caller, ids[1]);
        assert!(
            matches!(opened_by_two.outcome, Edited::Applied { panel, source: api::TargetSource::Exact, tab: 4, active_tab: 4, .. }
            if panel.id == browsers[0])
        );
        let visible_to_one = call::<api::BrowserTabs>(one, &automatic).await;
        assert!(
            matches!(visible_to_one.outcome, BrowserTabsOutcome::Listed { panel, active_tab: 4, tabs, .. }
            if panel.id == browsers[0] && tabs.iter().map(|tab| tab.id).eq([3, 4]))
        );
        let fourth_page = "http://127.0.0.1:4173/four";
        let shared_navigation = api::BrowserEditRequest {
            target: explicit.target.clone(),
            action: Edit::Goto {
                url: fourth_page.into(),
                tab: Some(4),
            },
        };
        let changed = call::<api::BrowserEdit>(two, &shared_navigation).await;
        assert_eq!(changed.caller, ids[1]);
        assert!(changed.matches(&shared_navigation));
        assert!(matches!(
            changed.outcome,
            Edited::Applied {
                active_tab: 4,
                tab: 4,
                ..
            }
        ));
        for (reader, identity) in [(&mut *one, &ids[0]), (&mut *two, &ids[1])] {
            let observed = call::<api::BrowserTabs>(reader, &explicit).await;
            assert_eq!(&observed.caller, identity);
            assert_eq!(observed.sequence, changed.sequence);
            assert!(matches!(
                observed.outcome,
                BrowserTabsOutcome::Listed { panel, active_tab: 4, tabs, .. }
                    if panel.id == browsers[0] && tabs.iter().any(|tab|
                        tab.id == 4 && tab.url == fourth_page && tab.navigation == 1)
            ));
        }
        let missing_tab = edit(Edit::Goto {
            url: "http://127.0.0.1:4173/x".into(),
            tab: Some(1),
        });
        let refused = call::<api::BrowserEdit>(one, &missing_tab).await;
        assert_eq!(refused.sequence, changed.sequence);
        assert!(matches!(
            refused.outcome,
            Edited::Refused { panel, reason: api::BrowserEditRefusal::NoSuchTab }
                if panel.id == browsers[0]
        ));
        let closed_by_one =
            call::<api::BrowserEdit>(one, &edit(Edit::CloseTab { tab: Some(4) })).await;
        assert_eq!(closed_by_one.caller, ids[0]);
        assert!(matches!(
            closed_by_one.outcome,
            Edited::Applied {
                tab: 4,
                active_tab: 3,
                ..
            }
        ));

        drop((callers, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: browser-session-runtime-file-navigation"]
fn browser_file_paths_use_runtime_owned_urls_on_navigation_and_new_tabs() {
    use api::{BrowserEditAction as Edit, BrowserEditOutcome as Edited, BrowserTabsOutcome};

    run(async {
        let (fixture, config) = config();
        let path = config.runtime.workspace().join("private file.html");
        fs::write(&path, "<h1>Private workspace fixture</h1>").unwrap();
        let raw_path = path.to_str().unwrap().to_owned();
        let file_url = format!("file://{}", raw_path.replace(' ', "%20"));
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut peer, &epoch, &["file-url-caller"]).await;
        let browser = PanelId::new("file-url-browser").unwrap();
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
                            title: "File URL Browser".into(),
                            canvas: None,
                            worktree: None,
                            fields: BTreeMap::new()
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
        let marker = fixture.root().join("file-url-caller");
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut policy = cate_protocol::cli_rpc::CliPolicy::default();
        policy.enabled = true;
        policy.browser.read = true;
        policy.browser.control = true;
        assert!(matches!(change_cli(&mut peer, &policy).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        let request = |action| api::BrowserEditRequest {
            target: Some(browser.as_str().into()),
            action,
        };
        let listing = api::BrowserTabsRequest {
            target: Some(browser.as_str().into()),
        };
        let normal_url = "http://127.0.0.1:4173/control";
        let control = call::<api::BrowserEdit>(
            &mut caller,
            &request(Edit::Goto {
                url: normal_url.into(),
                tab: Some(1),
            }),
        )
        .await;
        assert!(
            matches!(control.outcome, Edited::Applied { active_tab: 1, ref tabs, .. } if tabs[0].url == normal_url)
        );

        let mut refused = Vec::new();
        for (case, action) in [
            (
                "typed path",
                Edit::Goto {
                    url: raw_path,
                    tab: Some(1),
                },
            ),
            (
                "typed file URL",
                Edit::Goto {
                    url: file_url.clone(),
                    tab: Some(1),
                },
            ),
            (
                "file URL at new tab",
                Edit::OpenTab {
                    url: Some(file_url),
                },
            ),
        ] {
            match caller_terminal::<api::BrowserEdit>(&mut caller, &request(action)).await {
                Reply::Ok(value) => {
                    let reply = api::BrowserEdit::decode_output(value).unwrap();
                    assert_eq!(reply.caller, session);
                    let Edited::Applied {
                        panel, tab, tabs, ..
                    } = reply.outcome
                    else {
                        panic!("expected a mapped file URL: {reply:?}");
                    };
                    assert_eq!(panel.id, browser);
                    let url = &tabs.iter().find(|row| row.id == tab).unwrap().url;
                    assert!(
                        url.starts_with("http://127.0.0.1:") && url.contains("private"),
                        "file access should be a runtime URL: {url}"
                    );
                }
                Reply::Error(error) => refused.push((case, error.code)),
            }
        }
        if refused.len() == 3 {
            let current = call::<api::BrowserTabs>(&mut caller, &listing).await;
            assert!(
                matches!(current.outcome, BrowserTabsOutcome::Listed { active_tab: 1, ref tabs, .. }
                if tabs.len() == 1 && tabs[0].url == normal_url)
            );
        }
        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(
            refused.is_empty(),
            "the native file navigation entry points rejected workspace inputs: {refused:?}"
        );
    });
}
