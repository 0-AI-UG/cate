use super::*;
use cate_model::AgentStatus;
use serde_json::json;
use std::io::{Read, Write};

const SESSION: &str = "8785bf4a-9c52-41be-85d5-fda7c5095312";
const QUEUED: &str = "CATE_QUEUED";

#[tokio::test]
#[ignore = "spawned only inside a disposable Pi automatic work PTY"]
async fn report_private_pi_automatic_work() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let kind = std::env::var("PI_FIXTURE_AUTOMATIC_MESSAGE_TYPE").unwrap();
        let (read, write) = hook_peer().await;
        let mut caller = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        post(&mut caller, "session_start", "", None).await;
        println!("\x1b[?2004hReady");
        std::io::stdout().flush().unwrap();
        post(
            &mut caller,
            "before_agent_start",
            "first",
            Some(("user", "CATE_CONTINUATION")),
        )
        .await;
        ack("started");

        gate("first-end").await;
        post(&mut caller, "agent_end", "first", None).await;
        assert_no_terminal_input();
        ack("first-end");

        gate("continued").await;
        post(
            &mut caller,
            "before_agent_start",
            "continued",
            Some((&kind, "CATE_BOUNDARY")),
        )
        .await;
        post(&mut caller, "agent_end", "continued", None).await;
        assert_no_terminal_input();
        ack("continued");

        gate("settle").await;
        post(&mut caller, "agent_settled", "continued", None).await;
        ack("settle");
        read_terminal_bytes(format!("\x1b[200~{QUEUED}\x1b[201~").as_bytes()).await;
        print!("{QUEUED}");
        std::io::stdout().flush().unwrap();
        read_terminal_bytes(b"\r").await;
        ack("queued-delivered");

        gate("queued-submit").await;
        post(
            &mut caller,
            "before_agent_start",
            "queued",
            Some(("user", QUEUED)),
        )
        .await;
        ack("queued-submit");
        gate("queued-settle").await;
        post(&mut caller, "agent_settled", "queued", None).await;
        assert_no_terminal_input();
        ack("queued-settle");
        wait_for_file(Path::new("retire-pi-automatic-work")).await;
    })
    .await
    .expect("isolated Pi automatic work PTY deadline");
}

#[tokio::test]
async fn native_pi_keeps_queued_input_held_until_automatic_work_settles() {
    for message_type in ["user", "custom"] {
        verify_automatic_work(message_type).await;
    }
}

async fn verify_automatic_work(message_type: &str) {
    timeout(Duration::from_secs(17), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let provider = AgentProvider::Pi;
        let executable = fixture.root().join(provider.definition().executable);
        script(&executable, r#"
/bin/stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact pi_automatic_work::report_private_pi_automatic_work --nocapture
"#);
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
                ("PI_FIXTURE_AUTOMATIC_MESSAGE_TYPE".into(), message_type.into()),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("private-pi-automatic-work").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        let mut owner = ActivityPeer { read, write, next_request: 3 };

        wait_for_file(&workspace.join("pi-automatic-started-ack")).await;
        let empty = owner.request::<agent::TerminalPrompts>(&target).await;
        assert!(empty.prompts.is_empty());
        let queued = owner.request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
            terminal: target.clone(), expected_revision: empty.revision,
            action: agent::PromptAction::Enqueue { text: QUEUED.into(), now: false },
        }).await;
        let [head] = queued.prompts.as_slice() else { panic!("expected one queued native prompt"); };
        assert_eq!(head.state, agent::PromptState::Queued);

        for stage in ["first-end", "continued"] {
            advance(&workspace, stage).await;
            let activity = owner.request::<agent::Activity>(&()).await;
            assert_eq!(activity.entries, [agent::ActivityEntry { background: false, context_pending: false, context_sent_at: None,
                session: target.session.clone(), terminal: target.terminal, provider, status: AgentStatus::Running,
            }], "{message_type} at {stage}");
            assert!(activity.turn_completions.is_empty());
            let pending = owner.request::<agent::TerminalPrompts>(&target).await;
            assert!(pending == queued, "native delivery changed during automatic {message_type} work");
        }
        advance(&workspace, "settle").await;
        wait_for_file(&workspace.join("pi-automatic-queued-delivered-ack")).await;
        let settled = owner.request::<agent::Activity>(&()).await;
        // The queued prompt is on its way, so no client sees the wait between the two turns.
        assert_eq!(settled.entries[0].status, AgentStatus::Running);
        assert!(settled.turn_completions.is_empty());
        let delivery = owner.request::<agent::TerminalPrompts>(&target).await;
        assert_eq!(delivery.prompts[0].id, head.id);
        assert_eq!(delivery.prompts[0].state, agent::PromptState::AwaitingConsumption);

        advance(&workspace, "queued-submit").await;
        let consumed = owner.request::<agent::TerminalPrompts>(&target).await;
        assert!(consumed.prompts.is_empty());
        advance(&workspace, "queued-settle").await;
        let complete = owner.request::<agent::Activity>(&()).await;
        assert_eq!(complete.entries[0].status, AgentStatus::Idle);
        assert_eq!(complete.turn_completions, [agent::AgentTurnCompletion { terminal: target, sequence: 2 }]);
        fs::write(workspace.join("retire-pi-automatic-work"), b"").unwrap();
        drop(owner);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.unwrap_or_else(|_| panic!("isolated Pi {message_type} continuation deadline"));
}

fn assert_no_terminal_input() {
    assert_eq!(
        std::io::stdin().read(&mut [0]).unwrap(),
        0,
        "native PTY received an unexpected dispatch"
    );
}

async fn read_terminal_bytes(expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    let mut offset = 0;
    while offset < actual.len() {
        offset += std::io::stdin().read(&mut actual[offset..]).unwrap();
        tokio::task::yield_now().await;
    }
    assert_eq!(actual, expected);
}

async fn post(peer: &mut ActivityPeer, event: &str, turn: &str, submission: Option<(&str, &str)>) {
    let mut payload = json!({"type":event, "sessionId":SESSION});
    if !turn.is_empty() {
        payload["turnId"] = json!(turn);
    }
    if let Some((kind, prompt)) = submission {
        payload["messageType"] = json!(kind);
        payload["prompt"] = json!(prompt);
    }
    let reply = peer
        .request::<api::ReportAgentHook>(&api::AgentHookReport {
            provider: None,
            payload: payload.as_object().unwrap().clone(),
        })
        .await;
    assert!(reply.prompt_context.is_none());
}

async fn gate(stage: &str) {
    wait_for_file(Path::new(&format!("pi-automatic-{stage}-go"))).await;
}

fn ack(stage: &str) {
    fs::write(format!("pi-automatic-{stage}-ack"), b"").unwrap();
}

async fn advance(workspace: &Path, stage: &str) {
    fs::write(workspace.join(format!("pi-automatic-{stage}-go")), b"").unwrap();
    wait_for_file(&workspace.join(format!("pi-automatic-{stage}-ack"))).await;
}
