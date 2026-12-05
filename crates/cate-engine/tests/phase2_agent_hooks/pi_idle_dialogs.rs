use super::*;
use cate_model::AgentStatus;
use cate_protocol::runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange};
use serde_json::{Value, json};
use std::io::{Read, Write};

const SESSION: &str = "8785bf4a-9c52-41be-85d5-fda7c5095312";
const DIALOGS: [&str; 5] = [
    "CATE_SELECT",
    "CATE_CONFIRM",
    "CATE_INPUT",
    "CATE_EDITOR",
    "CATE_CUSTOM",
];

#[tokio::test]
#[ignore = "spawned only inside a disposable Pi dialog PTY"]
async fn report_private_pi_dialogs() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let (read, write) = hook_peer().await;
        let mut caller = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        report(
            &mut caller,
            json!({"type": "session_start", "sessionId": SESSION}),
        )
        .await;
        for (index, label) in DIALOGS.into_iter().enumerate() {
            wait_for_file(Path::new(&format!("dialog-{index}-go"))).await;
            println!("{label}");
            std::io::stdout().flush().unwrap();
            report(
                &mut caller,
                json!({"type": "ui_prompt_start", "sessionId": SESSION}),
            )
            .await;
            record_ready(&mut caller, &format!("dialog-{index}-open")).await;

            let mut input = [0];
            while std::io::stdin().read(&mut input).unwrap() == 0 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                input,
                [27],
                "the native terminal must deliver Escape to {label}"
            );
            report(
                &mut caller,
                json!({"type": "ui_prompt_end", "sessionId": SESSION, "idle": true}),
            )
            .await;
            record_ready(&mut caller, &format!("dialog-{index}-closed")).await;
        }
        wait_for_file(Path::new("retire-pi-dialogs")).await;
    })
    .await
    .expect("isolated Pi dialog PTY deadline");
}

#[tokio::test]
async fn authenticated_idle_pi_dialog_hooks_restore_native_prompt_readiness_after_escape() {
    timeout(Duration::from_secs(17), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let provider = AgentProvider::Pi;
        let executable = fixture.root().join(provider.definition().executable);
        script(
            &executable,
            r#"
/bin/stty -icanon -isig -echo min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact pi_idle_dialogs::report_private_pi_dialogs --nocapture
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([(
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe().unwrap().to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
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
        let panel_id = PanelId::new("pi-idle-dialogs").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        let mut owner = ActivityPeer {
            read,
            write,
            next_request: 3,
        };
        for key in ["cliEnabled", "cliAgentReadEnabled"] {
            owner
                .request::<SetWorkspaceSetting>(&WorkspaceSettingChange {
                    key: key.into(),
                    value: json!(true),
                })
                .await;
        }

        for (index, label) in DIALOGS.into_iter().enumerate() {
            fs::write(workspace.join(format!("dialog-{index}-go")), b"").unwrap();
            let open = read_readiness(&workspace, &format!("dialog-{index}-open")).await;
            assert_eq!(open.panel_id, target.session.panel);
            assert_eq!(open.agent_id, provider);
            assert_eq!(open.state, AgentStatus::AwaitingApproval, "{label}");
            assert!(
                !open.can_receive_prompt,
                "{label} accepted prompts while waiting"
            );

            let receipt = owner
                .request::<terminal::Control>(&terminal::TerminalCommand {
                    epoch: target.session.epoch.clone(),
                    sequence: index as u64 + 1,
                    terminal: target.terminal,
                    action: terminal::TerminalAction::Input { bytes: vec![27] },
                })
                .await;
            assert_eq!(
                receipt.outcome,
                terminal::TerminalOutcome::Input { accepted: 1 }
            );
            let closed = read_readiness(&workspace, &format!("dialog-{index}-closed")).await;
            assert_eq!(closed.panel_id, target.session.panel);
            assert_eq!(closed.agent_id, provider);
            assert_eq!(closed.state, AgentStatus::Idle, "{label}");
            assert!(
                closed.can_receive_prompt,
                "{label} left the prompt unavailable after closing"
            );
            assert!(
                owner
                    .request::<agent::Activity>(&())
                    .await
                    .turn_completions
                    .is_empty()
            );
        }
        fs::write(workspace.join("retire-pi-dialogs"), b"").unwrap();
        drop(owner);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("isolated Pi dialog readiness case deadline");
}

async fn report(peer: &mut ActivityPeer, payload: Value) {
    let reply = peer
        .request::<api::ReportAgentHook>(&api::AgentHookReport {
            payload: payload.as_object().unwrap().clone(),
        })
        .await;
    assert!(reply.prompt_context.is_none());
}

async fn record_ready(peer: &mut ActivityPeer, path: &str) {
    let rows = peer.request::<api::ListAgents>(&()).await;
    let [entry] = rows.as_slice() else {
        panic!("expected a single live test Pi: {rows:?}");
    };
    let temp = format!("{path}.tmp");
    fs::write(&temp, serde_json::to_vec(entry).unwrap()).unwrap();
    fs::rename(temp, path).unwrap();
}

async fn read_readiness(workspace: &Path, path: &str) -> api::AgentRun {
    let path = workspace.join(path);
    wait_for_file(&path).await;
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
