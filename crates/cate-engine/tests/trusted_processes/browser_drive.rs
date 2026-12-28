use super::*;

#[path = "browser_drive/parked_workspace.rs"]
mod parked_workspace;

mod phase2_desktop_panels_browser_driver;

pub(super) async fn browser_peer(config: &EngineConfig, key: u8, feature: &str) -> ScreenPeer {
    let stream = cate_transport::connect_local(&config.runtime.socket())
        .await
        .unwrap();
    let connection = cate_transport::NegotiatedConnection::connect_client(
        stream,
        cate_protocol::VersionInfo::default(),
        cate_protocol::ClientDeclaration {
            kind: Default::default(),
            public_key: vec![key],
            name: format!("browser-fixture-{key}"),
            features: vec![feature.into()],
        },
        tokio::time::Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = connection.into_parts();
    ScreenPeer {
        read,
        write,
        next: 0,
        controls: 0,
        inbox: BTreeMap::new(),
    }
}

#[test]
fn page_operations_need_browser_control_and_reach_only_the_declaring_driver() {
    use cate_model::*;
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod,
        browser_data_rpc::{
            DrivenPage, DrivenPages, NextPageOperation, PageAction, PageImageFormat,
            PageOperationOutcome, PageOperationReport, PageOperationResult, PagePoint, PageResult,
            PageResultReport, ReportPageOperation, ReportPageResult,
        },
        external_api as api, presence_rpc as presence, terminal_rpc as terminal,
    };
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
        create_caller_panels(&mut peer, &epoch, &["drive-caller"]).await;
        let browser = PanelId::new("drive-browser").unwrap();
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
        let marker = fixture.root().join("drive-caller");
        let caller_terminal_id = caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let reload = api::BrowserDriveRequest {
            tab: None,
            target: None,
            action: PageAction::Reload,
        };

        // Start with the CLI off.
        let mut allow = cate_protocol::cli_rpc::CliPolicy {
            enabled: false,
            ..cate_protocol::cli_rpc::CliPolicy::default()
        };
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let mut reader = caller_peer(&config, token, false).await;
        assert!(
            matches!(caller.call::<api::BrowserDrive>(&reload).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized),
            "no page operation while the CLI is off"
        );
        allow.enabled = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));

        macro_rules! drive {
            ($caller:expr, $request:expr) => {{
                let request: api::BrowserDriveRequest = $request;
                // The trust worker answers ResourceExhausted while it is busy.
                let value = loop {
                    match $caller.call::<api::BrowserDrive>(&request).await {
                        Reply::Ok(value) => break value,
                        Reply::Error(e) if e.code == RpcErrorCode::ResourceExhausted => {
                            sleep(Duration::from_millis(5)).await
                        }
                        other => panic!("browser page operation failed: {other:?}"),
                    }
                };
                let reply = api::BrowserDrive::decode_output(value).unwrap();
                assert!(reply.matches(&request), "{reply:?}");
                reply.outcome
            }};
        }
        let refused = |outcome: api::BrowserDriveOutcome| match outcome {
            api::BrowserDriveOutcome::Refused { reason, tab, .. } => {
                assert_eq!(tab, 1);
                reason
            }
            other => panic!("expected a refusal: {other:?}"),
        };
        assert_eq!(
            refused(drive!(caller, reload.clone())),
            api::BrowserDriveRefusal::NoDriver
        );

        // A client declaring only a webview can attach to the same Browser
        // document but cannot take the page driver lease.
        let mut webview = browser_peer(&config, 104, "webview").await;
        let snapshot = caption_snapshot(&mut webview).await;
        assert_eq!(snapshot.document.panels[&browser].kind, PanelKind::Browser);
        let page = |navigation| DrivenPages {
            pages: vec![DrivenPage {
                panel: browser.clone(),
                tab: 1,
                navigation,
            }],
            parked: Vec::new(),
        };
        assert!(matches!(
            webview.call::<NextPageOperation>(&page(1)).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        assert_eq!(
            refused(drive!(caller, reload.clone())),
            api::BrowserDriveRefusal::NoDriver
        );

        let mut unknown = browser_peer(&config, 105, "telepathy").await;
        assert_eq!(
            caption_snapshot(&mut unknown).await.document.panels[&browser].kind,
            PanelKind::Browser
        );
        assert!(matches!(
            unknown.call::<NextPageOperation>(&page(1)).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        assert_eq!(
            refused(drive!(caller, reload.clone())),
            api::BrowserDriveRefusal::NoDriver
        );

        let mut driver = browser_peer(&config, 102, "pageDriver").await;
        let back = api::BrowserDriveRequest {
            tab: None,
            target: None,
            action: PageAction::Back,
        };
        let (outcome, operation) = tokio::join!(
            async {
                // The declaration must reach the runtime before the caller resolves.
                sleep(Duration::from_millis(200)).await;
                drive!(caller, back.clone())
            },
            async {
                let Reply::Ok(value) = driver.call::<NextPageOperation>(&page(1)).await else {
                    panic!("page operation poll failed")
                };
                let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
                assert_eq!(operation.action, PageAction::Back);
                assert_eq!(operation.page, page(1).pages[0]);

                // The driver deliberately waits for this independent read
                // before completing the already-admitted control request.
                let request = api::BrowserTabsRequest {
                    target: Some(browser.as_str().into()),
                };
                let Reply::Ok(value) = timeout(
                    Duration::from_secs(3),
                    reader.call::<api::BrowserTabs>(&request),
                )
                .await
                .expect("tab inventory must not wait for the renderer control reply") else {
                    panic!("the independent Browser inventory read must succeed");
                };
                let tabs = api::BrowserTabs::decode_output(value).unwrap();
                assert!(tabs.matches(&request));
                assert!(matches!(tabs.outcome,
                    api::BrowserTabsOutcome::Listed { panel, active_tab: 1, tabs, .. }
                    if panel.id == browser && tabs.len() == 1
                        && tabs[0].navigation == 1 && tabs[0].url == "http://localhost:4173/"
                ));

                assert!(matches!(
                    driver
                        .call::<ReportPageOperation>(&PageOperationReport {
                            id: operation.id,
                            outcome: PageOperationOutcome::Done,
                        })
                        .await,
                    Reply::Ok(_)
                ));
                operation
            }
        );
        assert!(
            matches!(outcome, api::BrowserDriveOutcome::Done { tab: 1, navigation: 1, ref panel, .. } if panel.id == browser),
            "{outcome:?}"
        );
        // A report is accepted once.
        assert!(matches!(
            driver
                .call::<ReportPageOperation>(&PageOperationReport {
                    id: operation.id,
                    outcome: PageOperationOutcome::Done,
                })
                .await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));

        // Verify transport of one synthetic text observation from the declared page driver.
        let snapshot = api::BrowserDriveRequest {
            tab: None,
            target: None,
            action: PageAction::Snapshot {
                element: None,
                baseline: None,
            },
        };
        let observation = PageResult::Text {
            text: "- textbox \"Field 7\" [id=7]\n- textbox \"Field 8\" [id=8]".into(),
        };
        let (outcome, ()) = tokio::join!(async { drive!(caller, snapshot.clone()) }, async {
            let Reply::Ok(value) = driver.call::<NextPageOperation>(&page(1)).await else {
                panic!("the current driver could not receive the snapshot request");
            };
            let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
            assert_eq!(operation.action, snapshot.action);
            assert_eq!(operation.page, page(1).pages[0]);
            let report = PageResultReport {
                id: operation.id,
                result: PageOperationResult::Done {
                    result: Some(observation.clone()),
                },
            };
            assert!(matches!(
                driver.call::<ReportPageResult>(&report).await,
                Reply::Ok(_)
            ));
        },);
        assert!(
            matches!(&outcome, api::BrowserDriveOutcome::Done {
                panel,
                tab: 1,
                navigation: 1,
                result: Some(result),
                ..
            } if panel.id == browser && result == &observation),
            "expected one scoped observation containing both fields, got {outcome:?}"
        );

        // A 3 by 1 PNG carrying opaque white, black and half-intensity gray.
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x03\0\0\0\x01\x08\x06\0\0\0\x1b\xe0\x14\xb4\
            \0\0\0\x14IDATx\x9cc\xf8\x0f\x04\x0c\x0c\x0c\xff\xeb\xeb\xeb\xff\x03\0\x34\x54\x07\x78\xbe\x2d\x76\x60\
            \0\0\0\0IEND\xae\x42\x60\x82";
        let screenshot = api::BrowserDriveRequest {
            tab: None,
            target: None,
            action: PageAction::Screenshot,
        };
        let (outcome, ()) = tokio::join!(async { drive!(caller, screenshot.clone()) }, async {
            let Reply::Ok(value) = driver.call::<NextPageOperation>(&page(1)).await else {
                panic!("the current driver could not receive the screenshot request");
            };
            let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
            assert_eq!(operation.action, PageAction::Screenshot);
            assert_eq!(operation.page, page(1).pages[0]);
            let result = PageResult::image(PageImageFormat::Png, 3, 1, png).unwrap();
            let report = PageResultReport {
                id: operation.id,
                result: PageOperationResult::Done {
                    result: Some(result),
                },
            };
            assert!(matches!(
                driver.call::<ReportPageResult>(&report).await,
                Reply::Ok(_)
            ));
        },);
        let api::BrowserDriveOutcome::Done {
            panel,
            tab: 1,
            navigation: 1,
            result: Some(image),
            ..
        } = outcome
        else {
            panic!("expected a scoped screenshot result, got {outcome:?}");
        };
        assert_eq!(panel.id, browser);
        assert!(matches!(
            image,
            PageResult::Image {
                format: PageImageFormat::Png,
                width: 3,
                height: 1,
                ..
            }
        ));
        assert_eq!(image.image_bytes().unwrap(), png);

        // A missing or malformed selector must never turn into pointer input
        // on this authorized caller's current renderer.
        for action in [
            serde_json::json!({"kind": "click", "name": "Delete"}),
            serde_json::json!({"kind": "click", "target": 1, "name": "Save"}),
            serde_json::json!({"kind": "click", "at": {"x": 31, "y": 41}, "name": "Save"}),
            serde_json::json!({"kind": "click"}),
        ] {
            caller.next += 1;
            let id = caller.next;
            caller
                .write
                .enqueue(&cate_transport::Frame::Control(
                    cate_protocol::Message::Request {
                        id,
                        method: api::BrowserDrive::SPEC.name.into(),
                        params: serde_json::json!({"target": browser.as_str(), "action": action}),
                    },
                ))
                .unwrap();
            caller.write.flush().await.unwrap();
            let reply = timeout(Duration::from_secs(2), caller.receive(id))
                .await
                .expect("a malformed click must be refused without waiting for the renderer");
            assert!(
                matches!(&reply, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest),
                "{action}: {reply:?}"
            );
        }
        // A separate admitted desktop owns the terminal's workspace focus.
        // Browser operations target their own driver without republishing it.
        let mut focus_owner = ScreenPeer::open(&config, Some(106), false).await;
        assert!(matches!(
            focus_owner
                .call::<presence::Update>(&presence::PresenceReport {
                    report: 1,
                    viewed: [session.panel.clone()].into(),
                    focused: Some(session.panel.clone()),
                    attention: presence::Attention::Active,
                    active: true,
                })
                .await,
            Reply::Ok(_)
        ));
        let poll_focus = presence::PresencePollRequest { after: None };
        let Reply::Ok(value) = focus_owner.call::<presence::Poll>(&poll_focus).await else {
            panic!("the independent desktop must observe its workspace focus");
        };
        let before_focus = presence::Poll::decode_output(value).unwrap();
        assert!(before_focus.entries.iter().any(|entry| {
            entry.connection == before_focus.connection
                && entry.focused.as_ref() == Some(&session.panel)
        }));
        let user_marker = fixture.root().join("typing-during-browser-drive");
        let user_terminal = handle
            .start_terminal(
                spec(&user_marker, "controlled-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        timeout(
            Duration::from_secs(3),
            screen_with(&handle, user_terminal.id(), "INPUT-READY"),
        )
        .await
        .expect("the independent private terminal must be writable");
        let catalog = terminal_catalog(&mut peer).await;
        let terminal = catalog
            .terminals
            .iter()
            .find(|entry| entry.cursor.terminal != caller_terminal_id)
            .expect("the native catalog must contain the independent terminal");
        let input = terminal::TerminalCommand {
            epoch: catalog.epoch,
            terminal: terminal.cursor.terminal,
            sequence: 1,
            action: terminal::TerminalAction::Input {
                bytes: b"mine".to_vec(),
            },
        };
        let click = PageAction::Click {
            at: PagePoint { x: 20, y: 20 },
            options: Default::default(),
        };
        let (click_result, ()) = tokio::join!(
            async {
                drive!(
                    caller,
                    api::BrowserDriveRequest {
                        tab: None,
                        target: Some(browser.as_str().into()),
                        action: click.clone(),
                    }
                )
            },
            async {
                let Reply::Ok(value) = driver.call::<NextPageOperation>(&page(1)).await else {
                    panic!("the Browser renderer must receive the held click");
                };
                let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
                assert_eq!(
                    operation.action, click,
                    "no malformed click may have been queued ahead of the live click"
                );
                assert_eq!(operation.page, page(1).pages[0]);
                let bytes = timeout(Duration::from_secs(3), async {
                    let Reply::Ok(value) = terminal_command(&mut peer, &input).await else {
                        panic!(
                            "native terminal input must complete before the Browser click reply"
                        );
                    };
                    let receipt = terminal::Control::decode_output(value).unwrap();
                    assert!(receipt.matches(&input));
                    input_bytes(&user_marker, 4).await
                })
                .await
                .expect("the held Browser click must not block native terminal input");
                assert_eq!(bytes, b"mine");
                assert!(matches!(
                    driver
                        .call::<ReportPageOperation>(&PageOperationReport {
                            id: operation.id,
                            outcome: PageOperationOutcome::Done,
                        })
                        .await,
                    Reply::Ok(_)
                ));
            }
        );
        assert!(
            matches!(click_result, api::BrowserDriveOutcome::Done { panel, tab: 1, navigation: 1, .. }
            if panel.id == browser)
        );
        drop(user_terminal);

        // A keyboard operation reaches the exact current page driver. Its
        // caller receipt carries identities and status without the input text.
        const TYPED: &str = "fixture private typing value";
        for action in [
            PageAction::Type { text: TYPED.into() },
            PageAction::Press {
                press: "Meta+a".parse().unwrap(),
            },
        ] {
            let request = api::BrowserDriveRequest {
                tab: None,
                target: Some(browser.as_str().into()),
                action: action.clone(),
            };
            let (outcome, ()) = tokio::join!(
                async {
                    sleep(Duration::from_millis(200)).await;
                    drive!(caller, request)
                },
                async {
                    let Reply::Ok(value) = driver.call::<NextPageOperation>(&page(1)).await else {
                        panic!("keyboard operation poll failed")
                    };
                    let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
                    assert_eq!(operation.action, action);
                    assert_eq!(operation.page, page(1).pages[0]);
                    let report = PageOperationReport {
                        id: operation.id,
                        outcome: PageOperationOutcome::Done,
                    };
                    assert!(matches!(webview.call::<ReportPageOperation>(&report).await,
                        Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
                    assert!(matches!(
                        driver.call::<ReportPageOperation>(&report).await,
                        Reply::Ok(_)
                    ));
                }
            );
            assert!(
                matches!(outcome, api::BrowserDriveOutcome::Done { tab: 1, navigation: 1, ref panel, .. } if panel.id == browser)
            );
            assert!(!serde_json::to_string(&outcome).unwrap().contains(TYPED));
        }

        let Reply::Ok(value) = focus_owner.call::<presence::Poll>(&poll_focus).await else {
            panic!("the independent desktop must still observe workspace focus");
        };
        let after_focus = presence::Poll::decode_output(value).unwrap();
        assert_eq!(after_focus.cursor, before_focus.cursor);
        assert_eq!(after_focus.entries, before_focus.entries);
        drop(focus_owner);

        // A driver still showing an older navigation makes the operation stale.
        let poll = driver.send::<NextPageOperation>(&page(0)).await;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(
            refused(drive!(caller, reload.clone())),
            api::BrowserDriveRefusal::Stale
        );
        driver
            .write
            .enqueue(&cate_transport::Frame::Control(
                cate_protocol::Message::Cancel { id: poll },
            ))
            .unwrap();
        driver.write.flush().await.unwrap();

        // Another client declaring the tab takes the lease from the first.
        let mut other = browser_peer(&config, 103, "pageDriver").await;
        let (outcome, ()) = tokio::join!(
            async {
                sleep(Duration::from_millis(200)).await;
                drive!(caller, reload.clone())
            },
            async {
                let Reply::Ok(value) = driver.call::<NextPageOperation>(&page(1)).await else {
                    panic!("page operation poll failed")
                };
                let operation = NextPageOperation::decode_output(value).unwrap().unwrap();
                let _poll = other.send::<NextPageOperation>(&page(1)).await;
                sleep(Duration::from_millis(200)).await;
                assert!(matches!(
                    driver
                        .call::<ReportPageOperation>(&PageOperationReport {
                            id: operation.id,
                            outcome: PageOperationOutcome::Done,
                        })
                        .await,
                    Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
                ));
            }
        );
        assert_eq!(refused(outcome), api::BrowserDriveRefusal::LeaseMoved);

        // Closing the driving connection leaves no driver.
        drop(other);
        sleep(Duration::from_millis(200)).await;
        assert_eq!(
            refused(drive!(caller, reload.clone())),
            api::BrowserDriveRefusal::NoDriver
        );
        drop((caller, peer, driver));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
