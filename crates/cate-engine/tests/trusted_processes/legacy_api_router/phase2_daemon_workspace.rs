use super::*;
use cate_model::{Operation, PanelId, PanelKind};
use cate_protocol::{
    DocumentEvent, DocumentRpcResult, VersionInfo, document_rpc as doc, terminal_rpc as terminal,
    trust_rpc as trust,
};

struct CallerEnvironment {
    path: String,
    socket: PathBuf,
    token: cate_protocol::CallerToken,
}

impl CallerEnvironment {
    async fn list(&self) -> std::process::Output {
        tokio::process::Command::new("/bin/sh")
            .args(["-c", "exec cate panel list --json"])
            .env_clear()
            .env("PATH", &self.path)
            .env("CATE_SOCKET", &self.socket)
            .env("CATE_TOKEN", self.token.as_str())
            .output()
            .await
            .unwrap()
    }
}

async fn value<M: RpcMethod>(peer: &mut ScreenPeer, request: &M::Params) -> M::Output {
    loop {
        match peer.call::<M>(request).await {
            Reply::Ok(value) => return M::decode_output(value).unwrap(),
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(5)).await;
            }
            other => panic!("{} rejected: {other:?}", M::SPEC.name),
        }
    }
}

async fn subscribe(
    peer: &mut ScreenPeer,
    config: &EngineConfig,
    client_key: u8,
    sub: &doc::DocumentSubscriptionRequest,
) -> doc::DocumentSubscribed {
    match value::<doc::Subscribe>(peer, sub).await {
        DocumentRpcResult::Value(subscribed) => subscribed,
        DocumentRpcResult::Bulk(handle) => {
            let bytes = screen_download(config, client_key, handle).await.unwrap();
            serde_json::from_slice(&bytes).unwrap()
        }
        DocumentRpcResult::Rejected(error) => {
            panic!("workspace document subscription refused: {error:?}")
        }
    }
}

async fn launch_caller(
    peer: &mut ScreenPeer,
    session: &terminal::SessionId,
    capture: &Path,
) -> (u64, CallerEnvironment) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let cli =
        PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject Cargo-built cate CLI"));
    let bin = capture.parent().unwrap().join("bin");
    fs::create_dir(&bin).unwrap();
    symlink(cli.canonicalize().unwrap(), bin.join("cate")).unwrap();
    let path = std::env::join_paths([bin.as_path(), Path::new("/bin")]).unwrap();
    let mut launch = wire_launch(session.clone(), capture, "caller-credentials");
    launch.program = cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into());
    launch.args = vec![
        "-c".into(),
        r#"umask 077
printf '%s\n' "$PATH" "$CATE_SOCKET" "$CATE_TOKEN" > "$1.tmp"
/bin/mv "$1.tmp" "$1"
read -r line"#
            .into(),
        "daemon-workspace-caller".into(),
        capture.to_str().unwrap().into(),
    ];
    launch.environment = [("PATH".into(), path.into_string().unwrap())].into();
    let Reply::Ok(reply) = launch_rpc(peer, &launch).await else {
        panic!("workspace fixture shell did not launch");
    };
    let terminal::LaunchOutcome::Started { terminal } =
        terminal::Launch::decode_output(reply).unwrap().outcome
    else {
        panic!("workspace fixture did not start a PTY");
    };
    let saved = loop {
        match fs::read_to_string(capture) {
            Ok(saved) => break saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                sleep(Duration::from_millis(5)).await
            }
            Err(error) => panic!("cannot read private caller fixture: {error}"),
        }
    };
    assert_eq!(
        fs::metadata(capture).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(capture).unwrap();
    let mut lines = saved.lines();
    let environment = CallerEnvironment {
        path: lines.next().unwrap().to_owned(),
        socket: lines.next().unwrap().into(),
        token: cate_protocol::CallerToken::parse(lines.next().unwrap().to_owned()).unwrap(),
    };
    assert!(lines.next().is_none());
    (terminal, environment)
}

fn panel_rows(output: &std::process::Output) -> Vec<serde_json::Value> {
    assert!(
        output.status.success(),
        "cate panel list: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_daemon_serves_one_document_panel_live_pty_and_scoped_cli() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut client = ScreenPeer::open(&config, Some(93), false).await;
        let initial = value::<trust::Snapshot>(&mut client, &()).await;
        assert!(!initial.trusted);
        let trusted = value::<trust::Change>(
            &mut client,
            &trust::TrustChange {
                expected: initial.cursor,
                trusted: true,
            },
        )
        .await;
        assert!(trusted.trusted);

        let sub = doc::DocumentSubscriptionRequest { subscription: 1 };
        let subscribed = subscribe(&mut client, &config, 93, &sub).await;
        assert_eq!(subscribed.snapshot.sequence, 0);
        assert!(subscribed.snapshot.document.panels.is_empty());
        let panel = PanelId::new("term-1").unwrap();
        let mut batch = terminal_panel_batch(&panel);
        let Operation::CreatePanel { panel: record, .. } = &mut batch.operations[0] else {
            panic!("terminal fixture has no panel");
        };
        record.title = "Terminal 1".into();
        let DocumentRpcResult::Value(receipt) =
            panel_change(&mut client, &epoch, 1, 0, batch.clone()).await
        else {
            panic!("workspace client failed to create the panel");
        };
        assert_eq!(receipt.sequence, 1);
        let event = value::<doc::Poll>(
            &mut client,
            &doc::DocumentPollRequest {
                subscription: sub.subscription,
                after: 0,
            },
        )
        .await;
        assert!(
            matches!(event.item, doc::DocumentFeedItem::Event(DocumentEvent::Applied {
            epoch: observed, sequence: 1, batch: applied, ..
        }) if observed == epoch && applied == batch)
        );

        let sessions = session_catalog(&mut client).await;
        assert_eq!(sessions.sessions.len(), 1);
        let session = &sessions.sessions[0].id;
        assert_eq!(session.panel, panel);
        let (pty, environment) =
            launch_caller(&mut client, session, &fixture.root().join("caller")).await;
        assert_eq!(environment.socket, config.runtime.socket());
        let running = session_catalog(&mut client).await;
        assert_eq!(running.sessions[0].id, *session);
        assert_eq!(running.sessions[0].state, terminal::SessionState::Running);
        assert_eq!(running.sessions[0].terminal, Some(pty));

        let mut caller = caller_peer(&config, environment.token.clone(), false).await;
        assert_eq!(
            value::<cate_protocol::api::Version>(&mut caller, &()).await,
            VersionInfo::default()
        );
        let forbidden = caller.call::<trust::Snapshot>(&()).await;
        assert!(matches!(forbidden, Reply::Error(error)
            if matches!(error.code, RpcErrorCode::MethodNotFound | RpcErrorCode::Unauthorized)));
        let typed = value::<api::Panels>(
            &mut caller,
            &api::PanelsRequest {
                after: None,
                limit: api::DEFAULT_LIMIT,
            },
        )
        .await;
        let cli = panel_rows(&environment.list().await);
        assert_eq!(typed.caller, *session);
        assert_eq!(typed.epoch, epoch);
        assert_eq!(typed.sequence, receipt.sequence);
        assert_eq!(
            typed.panels,
            [api::PanelRow {
                id: panel,
                title: "Terminal 1".into(),
                kind: PanelKind::Terminal,
                focused: false,
                worktree: None,
                file: None,
                url: None,
            }]
        );
        assert_eq!(
            cli,
            [serde_json::json!({
                "panelId": "term-1", "type": "terminal", "title": "Terminal 1", "focused": false
            })]
        );
        assert!(value::<doc::Unsubscribe>(&mut client, &sub).await);
        drop((caller, client));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: daemon-workspace-saved-caller-environment"]
fn a_saved_caller_shell_environment_keeps_working_after_runtime_replacement() {
    run(async {
        let (fixture, config) = config();
        let initial = config.start_local_terminals().await.unwrap();
        grant(&initial.trust()).await;
        let old_epoch = initial.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(initial.serve(async {
            let _ = stopped.await;
        }));
        let mut client = ScreenPeer::open(&config, Some(93), false).await;
        create_caller_panels(&mut client, &old_epoch, &["term-1"]).await;
        let original = session_catalog(&mut client).await.sessions.remove(0).id;
        let (_, saved) =
            launch_caller(&mut client, &original, &fixture.root().join("old-caller")).await;
        let before = panel_rows(&saved.list().await);

        drop(client);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let next = config.start_local_terminals().await.unwrap();
        assert_ne!(next.endpoint().epoch(), &old_epoch);
        let authority = next.trust();
        assert!(authority.current().trusted);
        assert!(matches!(
            caller_identity(&authority, &saved.token).await,
            Err(TrustedProcessError::Unknown)
        ));
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(next.serve(async {
            let _ = stopped.await;
        }));
        let mut client = ScreenPeer::open(&config, Some(93), false).await;
        let restored = session_catalog(&mut client).await.sessions.remove(0).id;
        assert_eq!(original.panel, restored.panel);
        let (_, current) =
            launch_caller(&mut client, &restored, &fixture.root().join("next-caller")).await;
        assert_eq!(current.socket, saved.socket);
        assert_eq!(current.path, saved.path);
        assert!(current.token.as_str() != saved.token.as_str());
        let fresh = panel_rows(&current.list().await);
        assert_eq!(fresh, before);
        refused_caller(&config, saved.token.clone(), false).await;
        let replayed = saved.list().await;

        drop(client);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(
            replayed.status.success(),
            "the same CLI and socket worked with the restored PTY token, but the saved caller environment failed: {}",
            String::from_utf8_lossy(&replayed.stderr)
        );
        let replayed = panel_rows(&replayed);
        assert_eq!(replayed, before);
    });
}
