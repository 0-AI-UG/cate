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
        let token = std::env::var("CATE_TOKEN").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open("private-hook-caller")
            .unwrap()
            .write_all(token.as_bytes())
            .unwrap();
        let pid = std::process::id();
        fs::write("hook-receipt-pid.tmp", pid.to_string()).unwrap();
        fs::rename("hook-receipt-pid.tmp", "hook-receipt-pid").unwrap();
        let (read, write) = hook_peer().await;
        let mut connection = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        for (marker, event, reported_pid) in [
            ("start", "SessionStart", json!(pid)),
            ("unknown", "TeammateIdle", json!(pid)),
            ("submit", "UserPromptSubmit", json!("nope")),
            ("stop", "Stop", json!(pid)),
        ] {
            wait_for_file(Path::new(&format!("hook-{marker}-go"))).await;
            let request = report(event, reported_pid);
            let reply = connection.request::<api::ReportAgentHook>(&request).await;
            assert!(reply.prompt_context.is_none());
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
            hook_bridge: None,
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
        let private_token = workspace.join("private-hook-caller");
        let token = CallerToken::parse(fs::read_to_string(&private_token).unwrap()).unwrap();
        fs::remove_file(private_token).unwrap();
        let idle = observed_after_ack(&workspace, &mut observer, "start").await;
        assert_eq!(activity(&idle, &target).status, AgentStatus::Idle);

        let unknown = observed_after_ack(&workspace, &mut observer, "unknown").await;
        assert_eq!(unknown.cursor, idle.cursor);
        assert_eq!(unknown.entries, idle.entries);
        assert_eq!(unknown.turn_completions, idle.turn_completions);

        let running = observed_after_ack(&workspace, &mut observer, "submit").await;
        assert_eq!(activity(&running, &target).status, AgentStatus::Running);
        assert!(running.turn_completions.is_empty());

        let unrelated = NegotiatedConnection::connect_caller(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(), token, Instant::now() + Duration::from_secs(3),
        ).await.unwrap();
        assert_hook_is_refused(unrelated, &report("Stop", json!(owned_pid))).await;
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

fn report(event: &str, pid: Value) -> api::AgentHookReport {
    let payload = json!({
        "hook_event_name": event,
        "session_id": SESSION,
        "turn_id": TURN,
        "prompt": "Check the fixture",
        "pid": pid,
    });
    api::AgentHookReport {
        provider: None,
        payload: payload.as_object().unwrap().clone(),
    }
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
