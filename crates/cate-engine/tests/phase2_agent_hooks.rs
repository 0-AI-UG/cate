#![cfg(unix)]

use cate_engine::{AgentLaunchProfile, EngineConfig, ShellCandidate, TerminalShellProfile};
use cate_model::{
    AgentHookMode, AgentProvider, Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    agent_rpc::HookModeChange,
    terminal_rpc::{
        self as terminal, AgentLaunchRequest, LaunchOutcome, LaunchPalette, ShellLaunchRequest,
    },
    terminal_screen::Size,
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, timeout},
};

async fn call<M: RpcMethod>(
    read: &mut FrameReader<ReadHalf<UnixStream>>,
    write: &mut FrameWriter<WriteHalf<UnixStream>>,
    id: u64,
    request: &M::Params,
) -> M::Output {
    write
        .enqueue(&Frame::Control(M::request(id, request).unwrap()))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response { id: actual, reply })) =
        read.next_frame().await.unwrap()
    else {
        panic!("missing response for {}", M::SPEC.name);
    };
    assert_eq!(actual, id);
    let Reply::Ok(value) = reply else {
        panic!("{} rejected: {reply:?}", M::SPEC.name)
    };
    M::decode_output(value).unwrap()
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct HookLaunch {
    configured_before_launch: bool,
    hook_file: Option<String>,
    provider: String,
    executor_url: String,
}

async fn launch_codex(mode: AgentHookMode, user_url: Option<&str>) -> HookLaunch {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let agent = fixture.root().join("codex");
        let bridge = fixture.root().join("fixture cate");
        script(
            &agent,
            r#"
printf '%s' "${CATE_AGENT_PROVIDER-unset}" > current-provider
printf '%s' "${CODEX_EXEC_SERVER_URL-unset}" > executor-url
touch ready
exec /bin/cat
"#,
        );
        script(&bridge, "exit 0");
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let shell = TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable: agent,
                    environment: user_url
                        .map(|url| [("CODEX_EXEC_SERVER_URL".into(), url.into())].into())
                        .unwrap_or_default(),
                    hook_bridge: Some(bridge),
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let expected = trust.agent_hook_policy().await.unwrap().cursor;
        let policy = trust
            .set_agent_hook_mode(HookModeChange {
                expected,
                provider: AgentProvider::Codex,
                mode,
            })
            .await
            .unwrap();
        let configured_before_launch = policy.overrides.get(&AgentProvider::Codex) == Some(&mode);
        let hook_path = workspace.join(".codex/hooks.json");
        assert!(!hook_path.exists());

        let doc = runtime.document_handle();
        let initial = doc.snapshot().await.unwrap();
        let panel_id = PanelId::new("codex-panel").unwrap();
        doc.apply(DocumentMutation {
            epoch: initial.epoch.clone(),
            base_sequence: initial.sequence,
            key: OperationKey {
                client: ClientId::new("hook-mode-fixture").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel_id.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        fields: Default::default(),
                        canvas: None,
                        worktree: None,
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        })
        .await
        .unwrap();
        assert!(
            doc.snapshot()
                .await
                .unwrap()
                .document
                .panels
                .contains_key(&panel_id)
        );

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let (mut read, mut write) = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![118],
                name: "fixture agent hook owner".into(),
                features: Vec::new(),
            },
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap()
        .into_parts();
        let catalog = call::<terminal::Sessions>(&mut read, &mut write, 1, &()).await;
        let session = catalog
            .sessions
            .into_iter()
            .find(|info| info.id.panel == panel_id)
            .unwrap()
            .id;
        let reply = call::<terminal::LaunchAgent>(
            &mut read,
            &mut write,
            2,
            &AgentLaunchRequest {
                provider: AgentProvider::Codex,
                prompt: None,
                setup: None,
                terminal: ShellLaunchRequest {
                    session,
                    operation: 1,
                    size: Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: LaunchPalette {
                        ansi: [[10, 20, 30]; 16],
                        foreground: [232, 232, 232],
                        background: [23, 23, 23],
                        cursor: [222, 222, 222],
                    },
                },
            },
        )
        .await;
        assert!(
            matches!(reply.outcome, LaunchOutcome::Started { .. }),
            "{:?}",
            reply.outcome
        );
        while !workspace.join("ready").is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let observation = HookLaunch {
            configured_before_launch,
            hook_file: match fs::read_to_string(hook_path) {
                Ok(content) => Some(content),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("read installed workspace hook file: {error}"),
            },
            provider: fs::read_to_string(workspace.join("current-provider")).unwrap(),
            executor_url: fs::read_to_string(workspace.join("executor-url")).unwrap(),
        };
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        observation
    })
    .await
    .expect("disposable agent launch exceeded its deadline")
}

#[tokio::test]
async fn an_on_override_is_present_before_launch_and_installs_hooks_in_a_fresh_workspace() {
    let launched = launch_codex(AgentHookMode::On, None).await;
    assert!(launched.configured_before_launch);
    assert_eq!(launched.provider, "codex");
    assert_eq!(launched.executor_url, "");
    let hooks = launched.hook_file.unwrap();
    assert!(hooks.contains("SessionStart"));
    assert!(hooks.contains("fixture cate"));
}

#[tokio::test]
#[ignore = "gap: legacy-auto-hooks-without-folder"]
async fn auto_mode_skips_hook_publication_when_the_provider_config_folder_is_absent() {
    let launched = launch_codex(AgentHookMode::Auto, None).await;
    assert!(!launched.configured_before_launch);
    assert!(
        launched.hook_file.is_none(),
        "Auto may launch Codex without installing hooks into an unused workspace"
    );
}

#[tokio::test]
async fn launch_modes_do_not_replace_the_users_explicit_codex_executor_url() {
    let url = "ws://executor.invalid/test-fixture";
    let no_override = launch_codex(AgentHookMode::Off, None).await;
    assert_eq!(no_override.executor_url, "unset");
    assert!(no_override.hook_file.is_none());
    for mode in [AgentHookMode::Auto, AgentHookMode::On, AgentHookMode::Off] {
        let launched = launch_codex(mode, Some(url)).await;
        assert_eq!(launched.executor_url, url);
        if mode == AgentHookMode::Off {
            assert!(launched.hook_file.is_none());
            assert_eq!(launched.provider, "unset");
        }
    }
}
