//! The real runtime router and its typed authenticated caller scope.
use super::*;
use cate_protocol::{Message, Reply, RpcErrorCode, RpcMethod, external_api as api};
use serde_json::{Value, json};

#[path = "legacy_api_router/phase2_daemon_workspace.rs"]
mod phase2_daemon_workspace;
#[path = "legacy_api_router/phase2_editor_external_api.rs"]
mod phase2_editor_external_api;
#[path = "legacy_api_router/phase2_router_residual.rs"]
mod phase2_router_residual;

async fn call_raw(peer: &mut ScreenPeer, method: &str, params: Value) -> Reply {
    peer.next += 1;
    let id = peer.next;
    peer.write
        .enqueue(&cate_transport::Frame::Control(Message::Request {
            id,
            method: method.into(),
            params,
        }))
        .unwrap();
    peer.write.flush().await.unwrap();
    peer.receive(id).await
}

fn assert_error(reply: Reply, code: RpcErrorCode) {
    assert!(
        matches!(&reply, Reply::Error(error) if error.code == code),
        "expected {code:?} from real router, got {reply:?}"
    );
}

#[test]
fn admitted_runtime_caller_rejects_bad_dispatch_and_leaves_the_target_receipt_available() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut desktop = ScreenPeer::open(&config, Some(93), false).await;
        create_caller_panels(
            &mut desktop,
            &epoch,
            &["caller", "target-alpha", "target-beta"],
        )
        .await;
        let session = session_catalog(&mut desktop)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel.as_str() == "caller")
            .unwrap()
            .id;
        let marker = fixture.root().join("router-caller");
        caller_wire_launch(&mut desktop, session, &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut caller = caller_peer(&config, token, false).await;
        let target = target_state(&mut caller).await;
        assert!(target.target.is_none());

        for method in ["api.fixtureUnknown", "cate.version", "document.snapshot"] {
            assert_error(
                call_raw(&mut caller, method, json!({})).await,
                RpcErrorCode::MethodNotFound,
            );
        }
        let write_target = api::ChangeTarget::SPEC.name;
        assert_error(
            call_raw(
                &mut caller,
                write_target,
                json!({
                    "selector": "target-al"
                }),
            )
            .await,
            RpcErrorCode::InvalidRequest,
        );
        assert_error(
            call_raw(
                &mut caller,
                write_target,
                json!({
                    "expected": &target.cursor, "selector": "target-al", "unexpected": true
                }),
            )
            .await,
            RpcErrorCode::InvalidRequest,
        );
        assert_eq!(target_state(&mut caller).await, target);

        let change = api::TargetChange {
            expected: target.cursor.clone(),
            selector: Some("target-al".into()),
        };
        let Reply::Ok(receipt) = target_change(&mut caller, &change).await else {
            panic!("typed target handler did not dispatch");
        };
        let confirmed = api::ChangeTarget::decode_output(receipt).unwrap();
        assert!(confirmed.matches(&change));
        assert_eq!(confirmed.state.cursor.revision, target.cursor.revision + 1);
        assert_eq!(
            confirmed.state.target.as_ref().unwrap().as_str(),
            "target-alpha"
        );
        assert_eq!(target_state(&mut caller).await, confirmed.state);

        use cate_model::PanelKind;
        for (selector, kind, expected) in [
            (
                "target-",
                PanelKind::Terminal,
                api::TargetFailure::Ambiguous,
            ),
            (
                "target-al",
                PanelKind::Browser,
                api::TargetFailure::Ineligible,
            ),
            ("absent", PanelKind::Terminal, api::TargetFailure::Missing),
        ] {
            let request = api::PanelRequest {
                target: Some(selector.into()),
                kind: Some(kind),
            };
            let Reply::Ok(resolved) = panel_get(&mut caller, &request).await else {
                panic!("typed panel handler failed");
            };
            let reply = api::Panel::decode_output(resolved).unwrap();
            let api::PanelResolution::Rejected { rejection } = reply.resolution else {
                panic!("invalid panel selection resolved");
            };
            assert_eq!(rejection.reason, expected);
        }
        assert_eq!(target_state(&mut caller).await, confirmed.state);
        let wrong_kind = api::PanelRequest {
            target: None,
            kind: Some(PanelKind::Browser),
        };
        let Reply::Ok(resolved) = panel_get(&mut caller, &wrong_kind).await else {
            panic!("typed sticky resolution failed");
        };
        let reply = api::Panel::decode_output(resolved).unwrap();
        let api::PanelResolution::Rejected { rejection } = reply.resolution else {
            panic!("wrong-type sticky target was accepted");
        };
        assert_eq!(rejection.reason, api::TargetFailure::Ineligible);
        assert_eq!(rejection.candidates, [confirmed.state.target.unwrap()]);

        let mut policy = cli_policy(&mut desktop).await;
        policy.enabled = false;
        assert!(matches!(
            change_cli(&mut desktop, &policy).await,
            Reply::Ok(_)
        ));
        assert_error(
            panel_get(
                &mut caller,
                &api::PanelRequest {
                    target: None,
                    kind: None,
                },
            )
            .await,
            RpcErrorCode::Unauthorized,
        );
        let Reply::Ok(snapshot) = desktop
            .call::<cate_protocol::document_rpc::Snapshot>(&())
            .await
        else {
            panic!("admitted desktop did not retain ordinary workspace operations");
        };
        let cate_protocol::DocumentRpcResult::Value(snapshot) =
            cate_protocol::document_rpc::Snapshot::decode_output(snapshot).unwrap()
        else {
            panic!("ordinary desktop snapshot returned no value");
        };
        assert_eq!(snapshot.document.panels.len(), 3);
        drop((trust, desktop, caller));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: worktree-toolbar-initialize-git-repository"]
fn plain_workspace_accepts_repository_initialization_and_reports_the_new_repository() {
    use cate_protocol::repository_rpc::Worktrees;

    run(async {
        let (fixture, config) = config();
        let root = fixture.root().join("p");
        fs::write(root.join("note.txt"), b"keep this file\n").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut desktop = ScreenPeer::open(&config, Some(93), false).await;

        let Reply::Ok(before) = desktop.call::<Worktrees>(&()).await else {
            panic!("the admitted workspace must support real Worktrees inventory");
        };
        let before = Worktrees::decode_output(before).unwrap();
        assert!(!before.repository_present);
        assert!(!root.join(".git").exists());

        let initialized = call_raw(&mut desktop, "vcs.init", json!({"cwd": &root})).await;
        let Reply::Ok(after) = desktop.call::<Worktrees>(&()).await else {
            panic!("the Worktrees inventory was unavailable after initialization");
        };
        let after = Worktrees::decode_output(after).unwrap();
        let git_directory = root.join(".git").is_dir();
        assert_eq!(
            fs::read(root.join("note.txt")).unwrap(),
            b"keep this file\n"
        );

        drop((trust, desktop));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(
            matches!(initialized, Reply::Ok(_)) && after.repository_present && git_directory,
            "initialization reply={initialized:?}, repository present={}, .git created={git_directory}",
            after.repository_present
        );
    });
}

#[test]
#[ignore = "gap: native-repository-github-account-status"]
fn repository_settings_can_read_github_connection_status_without_starting_sign_in() {
    use cate_protocol::repository_rpc::Worktrees;

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let initialized = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(root)
            .args(["init", "--quiet", "-b", "main", "--template="])
            .output()
            .unwrap();
        assert!(initialized.status.success(), "{initialized:?}");
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut desktop = ScreenPeer::open(&config, Some(93), false).await;
        let Reply::Ok(repository) = desktop.call::<Worktrees>(&()).await else {
            panic!("the admitted repository control request failed");
        };
        assert!(
            Worktrees::decode_output(repository)
                .unwrap()
                .repository_present
        );

        let connection = call_raw(&mut desktop, "vcs.githubConnection", json!({})).await;
        drop((trust, desktop));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let Reply::Ok(status) = connection else {
            panic!(
                "the Repository Settings connection probe should return a status: {connection:?}"
            );
        };
        assert!(
            status["status"].is_string(),
            "connection status: {status:?}"
        );
    });
}

#[test]
#[ignore = "gap: native-repository-github-login-admission"]
fn repository_settings_sign_in_is_recognized_before_workspace_dispatch() {
    use cate_protocol::{MethodScope, repository_rpc::Worktrees, workspace_rpc};

    const LEGACY_START: &str = "vcs.githubLogin";
    assert!(
        workspace_rpc::METHODS
            .iter()
            .all(|spec| spec.name != LEGACY_START
                || !matches!(spec.scope, MethodScope::Recovery | MethodScope::LocalRepair)),
        "the sign-in probe must never invoke a recovery-capable handler"
    );
    run(async {
        let (_fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        // A compatibility-only connection cannot enter workspace service
        // handlers. This sends the exact legacy start payload without login.
        let mut recovery = ScreenPeer::open(&config, Some(93), true).await;
        assert_error(
            recovery.call::<Worktrees>(&()).await,
            RpcErrorCode::Incompatible,
        );
        let start = call_raw(&mut recovery, LEGACY_START, json!({"operation": "start"})).await;

        drop(recovery);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert_error(start, RpcErrorCode::Incompatible);
    });
}
