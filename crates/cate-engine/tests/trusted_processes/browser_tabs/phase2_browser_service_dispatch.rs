use super::*;
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget};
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
