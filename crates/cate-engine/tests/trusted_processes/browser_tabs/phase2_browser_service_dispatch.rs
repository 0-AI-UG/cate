use super::*;
use cate_model::{
    Batch, BrowserTabOperation, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
};
use cate_protocol::{
    DocumentRpcResult, Message, Reply, RpcErrorCode, RpcMethod,
    browser_data_rpc::{PageAction, PageKeyName},
    cli_rpc::CliPolicy,
    external_api as api,
};
use cate_transport::Frame;
use serde_json::json;

async fn call_old_method(caller: &mut ScreenPeer, method: &str) -> Reply {
    caller.next += 1;
    let id = caller.next;
    caller
        .write
        .enqueue(&Frame::Control(Message::Request {
            id,
            method: method.into(),
            params: json!({}),
        }))
        .unwrap();
    caller.write.flush().await.unwrap();
    caller.receive(id).await
}

#[test]
fn an_authenticated_browser_caller_cannot_invoke_retired_standalone_methods() {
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
        create_caller_panels(&mut peer, &epoch, &["driver-caller"]).await;
        let browser = PanelId::new("driver-browser").unwrap();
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
                        fields: Default::default(),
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
        assert!(matches!(created, DocumentRpcResult::Value(_)));

        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("driver-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut policy = CliPolicy::default();
        policy.enabled = true;
        policy.browser.read = true;
        policy.browser.control = true;
        assert!(matches!(change_cli(&mut peer, &policy).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token, false).await;
        let request = api::BrowserTabsRequest { target: None };
        let Reply::Ok(value) = caller.call::<api::BrowserTabs>(&request).await else {
            panic!("the authenticated browser listing was refused");
        };
        let listed = api::BrowserTabs::decode_output(value).unwrap();
        assert_eq!(listed.caller, session);
        assert!(matches!(
            listed.outcome,
            api::BrowserTabsOutcome::Listed { panel, active_tab: 1, .. } if panel.id == browser
        ));

        for old in [
            "command",
            "readCommand",
            "snapshot",
            "evaluate",
            "fill",
            "type",
            "press",
            "mouse",
        ] {
            for method in [old.to_owned(), format!("api.browser.{old}")] {
                let refused = call_old_method(&mut caller, &method).await;
                assert!(
                    matches!(&refused, Reply::Error(error) if error.code == RpcErrorCode::MethodNotFound),
                    "{method}: {refused:?}"
                );
            }
        }

        for action in [
            PageAction::Type {
                text: "hello".into(),
            },
            PageAction::Press {
                key: PageKeyName::Enter,
            },
        ] {
            let request = api::BrowserDriveRequest {
                target: None,
                action,
            };
            let Reply::Ok(value) = caller.call::<api::BrowserDrive>(&request).await else {
                panic!("typed Browser action did not reach page driver resolution");
            };
            let drove = api::BrowserDrive::decode_output(value).unwrap();
            assert!(drove.matches(&request));
            assert_eq!(drove.caller, session);
            assert!(matches!(
                drove.outcome,
                api::BrowserDriveOutcome::Refused {
                    panel, tab: 1, reason: api::BrowserDriveRefusal::NoDriver,
                } if panel.id == browser
            ));
        }

        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn a_caller_can_reselect_the_web_tab_after_the_owner_opens_passwords() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut owner, &epoch, &["passwords-caller"]).await;
        let browser = PanelId::new("passwords-browser").unwrap();
        let web = "http://127.0.0.1:4173/original";
        let passwords = "chrome://password-manager/passwords";
        let created = panel_change(
            &mut owner,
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
                            url: web.into(),
                        },
                    },
                    Operation::EditBrowser {
                        id: browser.clone(),
                        operation: BrowserTabOperation::Open {
                            url: Some(passwords.into()),
                        },
                    },
                ],
                discard: Default::default(),
            },
        )
        .await;
        assert!(matches!(created, DocumentRpcResult::Value(_)));

        let session = session_catalog(&mut owner).await.sessions.remove(0).id;
        let marker = fixture.root().join("passwords-caller");
        caller_wire_launch(&mut owner, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut policy = CliPolicy::default();
        policy.enabled = true;
        policy.browser.read = true;
        policy.browser.control = true;
        assert!(matches!(
            change_cli(&mut owner, &policy).await,
            Reply::Ok(_)
        ));
        let mut caller = caller_peer(&config, token, false).await;
        let target = Some(browser.as_str().to_owned());
        let listing = api::BrowserTabsRequest {
            target: target.clone(),
        };
        let Reply::Ok(value) = caller_terminal::<api::BrowserTabs>(&mut caller, &listing).await
        else {
            panic!("the caller could not list the owner-opened tab");
        };
        let listed = api::BrowserTabs::decode_output(value).unwrap();
        assert_eq!(listed.caller, session);
        assert!(matches!(
            listed.outcome,
            api::BrowserTabsOutcome::Listed { panel, active_tab: 2, tabs, .. }
                if panel.id == browser
                    && tabs.iter().map(|tab| (tab.id, tab.url.as_str())).eq([(1, web), (2, passwords)])
        ));

        let drive = api::BrowserDriveRequest {
            target: target.clone(),
            action: PageAction::Reload,
        };
        let Reply::Ok(value) = caller_terminal::<api::BrowserDrive>(&mut caller, &drive).await
        else {
            panic!("expected a scoped reply for the page operation on Passwords");
        };
        let reply = api::BrowserDrive::decode_output(value).unwrap();
        assert!(reply.matches(&drive));
        assert!(matches!(reply.outcome,
            api::BrowserDriveOutcome::Refused { panel, tab: 2, reason: api::BrowserDriveRefusal::NoDriver }
                if panel.id == browser
        ));

        let select = api::BrowserEditRequest {
            target,
            action: api::BrowserEditAction::SelectTab { tab: 1 },
        };
        let Reply::Ok(value) = caller_terminal::<api::BrowserEdit>(&mut caller, &select).await
        else {
            panic!("the caller could not reselect the original web tab");
        };
        let selected = api::BrowserEdit::decode_output(value).unwrap();
        assert!(selected.matches(&select));
        assert!(matches!(
            selected.outcome,
            api::BrowserEditOutcome::Applied { panel, active_tab: 1, tabs, .. }
                if panel.id == browser
                    && tabs.iter().map(|tab| (tab.id, tab.url.as_str())).eq([(1, web), (2, passwords)])
        ));
        drop((caller, owner));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn an_authenticated_browser_controller_cannot_read_the_saved_login_secret() {
    use cate_protocol::browser_password_rpc as passwords;

    run(async {
        let (fixture, config) = config();
        let config = config
            .with_browser_passwords(Box::new(
                cate_engine::browser_passwords::MemoryVault::default(),
            ))
            .unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(&mut owner, &epoch, &["login-caller"]).await;
        let browser = PanelId::new("login-browser").unwrap();
        let origin = "http://127.0.0.1:4173";
        let login_url = format!("{origin}/login");
        let saved = passwords::SavedLogin {
            origin: origin.into(),
            username: "ada@example.test".into(),
        };
        let marker = "isolated-login-fixture";
        let created = panel_change(
            &mut owner,
            &epoch,
            2,
            1,
            Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: browser.clone(),
                        panel: Panel {
                            kind: PanelKind::Browser,
                            title: "Login".into(),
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
                            url: login_url.clone(),
                        },
                    },
                ],
                discard: Default::default(),
            },
        )
        .await;
        assert!(matches!(created, DocumentRpcResult::Value(_)));

        let stream = cate_transport::connect_local(&config.runtime.socket())
            .await
            .unwrap();
        let mut declaration = screen_declaration(103);
        declaration.features.push("pageDriver".into());
        let host = cate_transport::NegotiatedConnection::connect_client(
            stream,
            cate_protocol::VersionInfo::default(),
            declaration,
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (read, write) = host.into_parts();
        let mut page = ScreenPeer {
            read,
            write,
            next: 0,
            inbox: BTreeMap::new(),
        };
        let draft = passwords::LoginDraft {
            origin: login_url.clone(),
            username: saved.username.clone(),
            password: marker.into(),
            username_element: "email".into(),
            password_element: "password".into(),
        };
        let Reply::Ok(receipt) = page.call::<passwords::Save>(&draft).await else {
            panic!("private native page could not save the fixture login");
        };
        assert!(!receipt.to_string().contains(marker));
        assert_eq!(
            passwords::Save::decode_output(receipt).unwrap().login,
            saved
        );

        let session = session_catalog(&mut owner).await.sessions.remove(0).id;
        let evidence = fixture.root().join("login-caller");
        caller_wire_launch(&mut owner, session.clone(), &evidence).await;
        let token = captured_caller(&evidence, &config).await;
        let mut policy = CliPolicy::default();
        policy.enabled = true;
        policy.browser.read = true;
        policy.browser.control = true;
        assert!(matches!(
            change_cli(&mut owner, &policy).await,
            Reply::Ok(_)
        ));
        let mut caller = caller_peer(&config, token, false).await;
        let request = api::BrowserTabsRequest {
            target: Some(browser.as_str().into()),
        };
        let Reply::Ok(value) = caller_terminal::<api::BrowserTabs>(&mut caller, &request).await
        else {
            panic!("the caller could not inspect the Browser login tab");
        };
        assert!(!value.to_string().contains(marker));
        let listed = api::BrowserTabs::decode_output(value).unwrap();
        assert_eq!(listed.caller, session);
        assert!(matches!(listed.outcome,
            api::BrowserTabsOutcome::Listed { panel, active_tab: 1, tabs, .. }
                if panel.id == browser && tabs[0].url == login_url
        ));
        let denied = caller_terminal::<passwords::Reveal>(&mut caller, &saved).await;
        assert!(matches!(denied, Reply::Error(error)
            if matches!(error.code, RpcErrorCode::Unauthorized | RpcErrorCode::MethodNotFound)
                && !error.message.contains(marker)
        ));
        let Reply::Ok(supplied) = page.call::<passwords::Reveal>(&saved).await else {
            panic!("the authorized native page could not retrieve the fixture login");
        };
        let supplied = passwords::Reveal::decode_output(supplied).unwrap().unwrap();
        assert!(supplied.password == marker);
        drop((caller, owner, page));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
