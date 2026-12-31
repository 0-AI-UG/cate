use super::*;
use cate_model::AgentStatus;
use serde_json::{Value, json};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

const SESSION: &str = "11111111-2222-4333-8444-555555555555";
const TURN: &str = "receipt-turn";

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude hook receipt PTY"]
async fn owned_hook_receipt_fixture() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(10), async {
        let code = AgentCode::from_env();
        let reach = json!([code.endpoint, code.token, code.terminal]);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open("private-hook-reach")
            .unwrap()
            .write_all(reach.to_string().as_bytes())
            .unwrap();
        let pid = std::process::id();
        fs::write("hook-receipt-pid.tmp", pid.to_string()).unwrap();
        fs::rename("hook-receipt-pid.tmp", "hook-receipt-pid").unwrap();
        for (marker, event) in [
            ("start", "SessionStart"),
            ("unknown", "TeammateIdle"),
            ("submit", "TurnStart"),
            ("stop", "TurnEnd"),
        ] {
            wait_for_file(Path::new(&format!("hook-{marker}-go"))).await;
            report("claude-code", &said(event)).await;
            fs::write(format!("hook-{marker}-ack"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-hook-receipt-child")).await;
    })
    .await
    .expect("isolated owned hook receipt fixture deadline");
}

#[tokio::test]
async fn authenticated_hook_receipts_preserve_provider_authority_and_committed_activity() {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let provider = AgentProvider::ClaudeCode;
        let executable = fixture.root().join(provider.definition().executable);
        script(&executable, r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact hook_receipts::owned_hook_receipt_fixture --nocapture"#);
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable,
            environment: BTreeMap::from([("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into())]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel = PanelId::new("hook-receipt-claude").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel, provider).await;
        let mut observer = ActivityPeer { read, write, next_request: 3 };

        let pid_path = workspace.join("hook-receipt-pid");
        wait_for_file(&pid_path).await;
        let owned_pid: u32 = fs::read_to_string(pid_path).unwrap().parse().unwrap();
        assert_ne!(owned_pid, std::process::id());
        let reach = workspace.join("private-hook-reach");
        let (endpoint, token, terminal): (String, String, String) =
            serde_json::from_slice(&fs::read(&reach).unwrap()).unwrap();
        fs::remove_file(reach).unwrap();
        let idle = observed_after_ack(&workspace, &mut observer, "start").await;
        assert_eq!(activity(&idle, &target).status, AgentStatus::Idle);

        let unknown = observed_after_ack(&workspace, &mut observer, "unknown").await;
        assert_eq!(unknown.cursor, idle.cursor);
        assert_eq!(unknown.entries, idle.entries);
        assert_eq!(unknown.turn_completions, idle.turn_completions);

        let running = observed_after_ack(&workspace, &mut observer, "submit").await;
        assert_eq!(activity(&running, &target).status, AgentStatus::Running);
        assert!(running.turn_completions.is_empty());

        // Neither a made-up token nor this terminal's token for another one.
        let number: u64 = terminal.parse().unwrap();
        for (token, terminal) in [
            ("0".repeat(64), terminal.clone()),
            (token.clone(), (number + 1).to_string()),
        ] {
            let stranger = AgentCode {
                endpoint: endpoint.clone(),
                token,
                terminal: terminal.clone(),
                pid: owned_pid,
            };
            let body = json!({"agentId": "claude-code", "terminalId": terminal,
                "pid": owned_pid, "payload": said("TurnEnd")});
            assert_eq!(stranger.post("/hook", &body).await.0, 401);
        }
        // Nor the terminal's own for a CLI Cate does not know.
        let own = AgentCode {
            endpoint: endpoint.clone(),
            token: token.clone(),
            terminal: terminal.clone(),
            pid: owned_pid,
        };
        let body = json!({"agentId": "invented-provider", "terminalId": terminal,
            "pid": owned_pid, "payload": said("TurnEnd")});
        assert_eq!(own.post("/hook", &body).await.0, 400);
        let after_refusal = observer.request::<agent::Activity>(&()).await;
        assert_eq!(after_refusal.cursor, running.cursor);
        assert_eq!(after_refusal.entries, running.entries);
        assert!(after_refusal.turn_completions.is_empty());

        let completed = observed_after_ack(&workspace, &mut observer, "stop").await;
        assert_eq!(activity(&completed, &target).status, AgentStatus::Idle);
        assert_eq!(completed.turn_completions.len(), 1);
        assert_eq!(completed.turn_completions[0].terminal, target);
        fs::write(workspace.join("retire-hook-receipt-child"), b"").unwrap();
        drop(observer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("private authenticated hook receipt fixture deadline");
}

fn said(event: &str) -> Value {
    json!({
        "hook_event_name": event,
        "session_id": SESSION,
        "turn_id": TURN,
        "prompt": "Check the fixture",
    })
}

async fn observed_after_ack(
    workspace: &Path,
    observer: &mut ActivityPeer,
    marker: &str,
) -> agent::ActivitySnapshot {
    fs::write(workspace.join(format!("hook-{marker}-go")), b"").unwrap();
    wait_for_file(&workspace.join(format!("hook-{marker}-ack"))).await;
    observer.request::<agent::Activity>(&()).await
}

fn activity<'a>(
    snapshot: &'a agent::ActivitySnapshot,
    target: &api::TerminalResource,
) -> &'a agent::ActivityEntry {
    let entry = snapshot
        .entries
        .iter()
        .find(|row| row.session == target.session && row.terminal == target.terminal)
        .unwrap();
    assert_eq!(entry.provider, AgentProvider::ClaudeCode);
    entry
}
