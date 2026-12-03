//! `cate agent start` from a Cate terminal (legacy e2e/agent-start.spec.ts):
//! the actual CLI, holding the calling terminal's credentials, starts a fake
//! `codex` found on the shell PATH in a new terminal panel beside the caller,
//! with the prompt as argv in the caller's checkout. A restart never replays it.
use super::{
    ScreenPeer, caller_peer, caller_terminal, caller_wire_launch, caption_snapshot, change_cli,
    cli_policy, config, grant, panel_change, ready, run, session_catalog,
};
use cate_model::*;
use cate_protocol::{
    CallerToken, DocumentRpcResult, Reply, RpcMethod, external_api as api, terminal_rpc,
};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::{sleep, timeout};

fn fake_codex(bin: &Path, log: &Path) {
    let script = bin.join("codex");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n%s\\n' \"$PWD\" \"$*\" >> '{}'\nexec /bin/cat\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

fn launches(log: &Path) -> String {
    fs::read_to_string(log).unwrap_or_default()
}

async fn cli(
    config: &cate_engine::EngineConfig,
    token: &CallerToken,
    args: &[&str],
) -> std::process::Output {
    tokio::process::Command::new(
        std::env::var_os("CATE_TEST_CLI")
            .expect("run via cargo xtask test or inject the actual Cargo CLI artifact"),
    )
    .args(args)
    .env_clear()
    .env("CATE_SOCKET", config.runtime.socket())
    .env("CATE_TOKEN", token.as_str())
    .output()
    .await
    .unwrap()
}

#[test]
fn cli_agent_start_launches_beside_the_caller_with_the_prompt_as_argv() {
    run(async {
        let (fixture, config) = config();
        let workspace = fs::canonicalize(config.runtime.workspace()).unwrap();
        let bin = fixture.root().join("agent-bin");
        fs::create_dir(&bin).unwrap();
        let log = fixture.root().join("codex-launches");
        fake_codex(&bin, &log);
        let home = fixture.root().join("start-home");
        fs::create_dir(&home).unwrap();
        let profile = || cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home: home.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([(
                "PATH".into(),
                format!("{}:/usr/bin:/bin", bin.display()),
            )]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(profile())
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(233), false).await;

        // The calling terminal sits on a canvas.
        let canvas = CanvasId::new("board").unwrap();
        let caller = PanelId::new("caller").unwrap();
        let created = panel_change(
            &mut peer,
            &epoch,
            1,
            0,
            Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: PanelId::new("canvas").unwrap(),
                        panel: Panel {
                            kind: PanelKind::Canvas,
                            title: "Canvas".into(),
                            canvas: Some(canvas.clone()),
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("main").unwrap(),
                        },
                    },
                    Operation::CreatePanel {
                        id: caller.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: NodeId::new("caller-node").unwrap(),
                            stack: DockId::new("caller-stack").unwrap(),
                            rect: Rect {
                                x: 40.0,
                                y: 40.0,
                                width: 540.0,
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
            matches!(created, DocumentRpcResult::Value(_)),
            "{created:?}"
        );
        let policy = cli_policy(&mut peer).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.agent.read = true;
        allow.agent.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));

        let session = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|session| session.id.panel == caller)
            .unwrap()
            .id;
        let marker = fixture.root().join("caller");
        caller_wire_launch(&mut peer, session, &marker).await;
        let credentials = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(credentials["token"].as_str().unwrap().to_owned()).unwrap();

        let output = cli(&config, &token, &["agent", "types", "--json"]).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let types: Vec<api::AgentType> = serde_json::from_slice(&output.stdout).unwrap();
        let expected_types: Vec<_> = AgentProvider::ALL
            .into_iter()
            .map(|agent_id| api::AgentType {
                agent_id,
                display_name: agent_id.definition().display_name.into(),
                ready: agent_id == AgentProvider::Codex,
            })
            .collect();
        assert_eq!(types, expected_types);
        let Reply::Ok(value) =
            caller_terminal::<terminal_rpc::AgentProviders>(&mut peer, &()).await
        else {
            panic!("the workspace provider catalog did not answer");
        };
        assert_eq!(
            terminal_rpc::AgentProviders::decode_output(value).unwrap(),
            [AgentProvider::Codex]
        );
        assert!(launches(&log).is_empty());

        let codex = bin.join("codex");
        let moved = bin.join("codex-unavailable");
        fs::rename(&codex, &moved).unwrap();
        let mut caller_api = caller_peer(&config, token.clone(), false).await;
        let Reply::Ok(value) = caller_terminal::<api::ListAgentTypes>(&mut caller_api, &()).await
        else {
            panic!("the directly admitted caller provider catalog did not answer");
        };
        let unavailable = api::ListAgentTypes::decode_output(value).unwrap();
        assert_eq!(
            unavailable,
            expected_types
                .into_iter()
                .map(|entry| api::AgentType {
                    ready: false,
                    ..entry
                })
                .collect::<Vec<_>>()
        );
        let Reply::Ok(value) =
            caller_terminal::<terminal_rpc::AgentProviders>(&mut peer, &()).await
        else {
            panic!("the updated workspace provider catalog did not answer");
        };
        assert!(
            terminal_rpc::AgentProviders::decode_output(value)
                .unwrap()
                .is_empty()
        );
        assert!(launches(&log).is_empty());
        fs::rename(moved, codex).unwrap();
        drop(caller_api);

        let before_refusals = caption_snapshot(&mut peer).await;
        for args in [
            &["agent", "start", "--agent", "pi", "task"][..],
            &["agent", "start", "--agent", "unknown-provider", "task"],
            &["agent", "start", "--agent", "codex"],
        ] {
            let output = cli(&config, &token, args).await;
            assert!(!output.status.success(), "unexpected launch for {args:?}");
        }
        assert_eq!(
            caption_snapshot(&mut peer).await.sequence,
            before_refusals.sequence
        );
        assert!(launches(&log).is_empty());

        let output = cli(
            &config,
            &token,
            &[
                "agent",
                "start",
                "--json",
                "--agent",
                "codex",
                "--",
                "--literal task; no shell",
            ],
        )
        .await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let started: api::AgentStarted = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(started.agent_id, AgentProvider::Codex);
        timeout(Duration::from_secs(10), async {
            while !launches(&log).ends_with("no shell\n") {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the started agent never ran");
        let launched = format!(
            "{}\nComplete this coding task:\n\n--literal task; no shell\n",
            workspace.display()
        );
        assert_eq!(launches(&log), launched);

        // Placed on the caller's canvas beside it, titled after its prompt.
        let snapshot = caption_snapshot(&mut peer).await;
        let document = &snapshot.document;
        let panel = &document.panels[&started.panel_id];
        assert_eq!(panel.kind, PanelKind::Terminal);
        assert_eq!(panel.title, "--literal task; no shell");
        let Some(Placement::Canvas {
            canvas: placed,
            node,
            ..
        }) = document.placements().unwrap().remove(&started.panel_id)
        else {
            panic!("the agent panel is not on a canvas");
        };
        assert_eq!(placed, canvas);
        assert_eq!(
            document.canvases[&canvas].nodes[&node].rect.x,
            40.0 + 540.0 + 24.0
        );

        // A runtime restart restores the panel without replaying its task.
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(profile())
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(234), false).await;
        assert!(
            caption_snapshot(&mut peer)
                .await
                .document
                .panels
                .contains_key(&started.panel_id)
        );
        sleep(Duration::from_millis(500)).await;
        assert_eq!(launches(&log), launched);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
