use super::*;
use cate_model::AgentStatus;
use serde_json::{Value, json};
use std::io::Write;

const SESSION: &str = "8785bf4a-9c52-41be-85d5-fda7c5095312";
const DATE: &str = "2026-10-30T10:00:00Z";
const SUMMARY_ID: &str = "compact1";

#[tokio::test]
#[ignore = "spawned only inside a disposable Pi automatic compaction PTY"]
async fn report_private_pi_automatic_compaction() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let transcript = std::path::PathBuf::from(std::env::var_os("PI_FIXTURE_TRANSCRIPT").unwrap());
        let mut file = fs::OpenOptions::new().append(true).open(&transcript).unwrap();
        let (read, write) = hook_peer().await;
        let mut caller = ActivityPeer { read, write, next_request: 1 };
        let mut phases = vec![("session", "session_start", "")];
        if std::env::var("PI_FIXTURE_SEED").unwrap() == "1" {
            phases.extend([("seed-start", "before_agent_start", "seed-turn"), ("seed-stop", "agent_settled", "seed-turn")]);
        }
        phases.extend([
            ("start", "before_agent_start", "compact-turn"),
            ("before-compact", "session_before_compact", "compact-turn"),
            ("compacted", "session_compact", "compact-turn"),
            ("settled", "agent_settled", "compact-turn"),
        ]);
        for (marker, event, turn) in phases {
            wait_for_file(Path::new(&format!("pi-compact-{marker}-go"))).await;
            let mut payload = json!({"type": event, "sessionId": SESSION, "transcriptPath": transcript});
            if !turn.is_empty() {
                payload["turnId"] = json!(turn);
            }
            if event == "before_agent_start" {
                payload["messageType"] = json!("user");
                payload["prompt"] = json!("Continue after compaction");
            }
            if event.starts_with("session_compact") || event == "session_before_compact" {
                payload["reason"] = json!("automatic");
            }
            if marker == "compacted" {
                writeln!(file, "{}", json!({
                    "type": "compaction", "id": SUMMARY_ID, "parentId": null, "timestamp": DATE,
                    "summary": "Private compacted history", "tokensBefore": 3500,
                    "provider": "fixture", "model": "model", "usage": usage(37, 5),
                })).unwrap();
            }
            if marker == "settled" {
                let timestamp: jiff::Timestamp = DATE.parse().unwrap();
                writeln!(file, "{}", json!({
                    "type": "message", "id": "recovered", "parentId": SUMMARY_ID, "timestamp": DATE,
                    "message": {
                        "role": "assistant", "timestamp": timestamp.as_millisecond(),
                        "content": [{"type": "text", "text": "Recovered answer"}],
                        "provider": "fixture", "model": "model", "stopReason": "stop", "usage": usage(11, 3),
                    },
                })).unwrap();
                payload["leafId"] = json!("recovered");
            }
            let reply = caller.request::<api::ReportAgentHook>(&api::AgentHookReport { provider: None,
                payload: payload.as_object().unwrap().clone(),
            }).await;
            assert!(reply.prompt_context.is_none());
            fs::write(format!("pi-compact-{marker}-ack"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-pi-compaction")).await;
    }).await.expect("isolated automatic Pi compaction PTY deadline");
}

#[tokio::test]
async fn native_pi_automatic_compaction_keeps_the_turn_running_until_recovery_settles() {
    for seed_completed_turn in [false, true] {
        let (input, output) = probe_automatic_compaction(seed_completed_turn).await;
        assert!(
            input >= 11 && output >= 3,
            "the recovered assistant usage must survive compaction"
        );
    }
}

#[tokio::test]
async fn native_pi_history_counts_the_automatic_compaction_and_recovered_answer() {
    let (input, output) = probe_automatic_compaction(false).await;
    assert_eq!(
        (input, output),
        (48, 8),
        "historical usage omitted the automatic compaction entry"
    );
}

async fn probe_automatic_compaction(seed_completed_turn: bool) -> (u64, u64) {
    timeout(Duration::from_secs(17), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let pi_home = root.join("pi-home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let bucket = workspace.to_str().unwrap().strip_prefix('/').unwrap().replace(['/', '\\', ':'], "-");
        let folder = pi_home.join("sessions").join(format!("--{bucket}--"));
        fs::create_dir_all(&folder).unwrap();
        let transcript = folder.join(format!("date_{SESSION}.jsonl"));
        let header = json!({"type": "session", "version": 3, "id": SESSION, "cwd": workspace});
        fs::write(&transcript, format!("{header}\n")).unwrap();
        let provider = AgentProvider::Pi;
        let executable = root.join(provider.definition().executable);
        script(&executable, r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact pi_auto_compaction::report_private_pi_automatic_compaction --nocapture"#);
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
                ("PI_CODING_AGENT_DIR".into(), pi_home.to_str().unwrap().into()),
                ("PI_FIXTURE_TRANSCRIPT".into(), transcript.to_str().unwrap().into()),
                ("PI_FIXTURE_SEED".into(), if seed_completed_turn { "1" } else { "0" }.into()),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("private-pi-compaction").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        let mut owner = ActivityPeer { read, write, next_request: 3 };

        release(&workspace, "session").await;
        if seed_completed_turn {
            release(&workspace, "seed-start").await;
            release(&workspace, "seed-stop").await;
            let activity = owner.request::<agent::Activity>(&()).await;
            assert_eq!(activity.turn_completions, [agent::AgentTurnCompletion { terminal: target.clone(), sequence: 1 }]);
        }
        for marker in ["start", "before-compact", "compacted"] {
            release(&workspace, marker).await;
            let activity = owner.request::<agent::Activity>(&()).await;
            assert_eq!(activity.entries, [agent::ActivityEntry { context_pending: false, context_sent_at: None,
                session: target.session.clone(), terminal: target.terminal, provider, status: AgentStatus::Running,
            }], "{marker}");
            assert!(activity.turn_completions.is_empty(), "{marker} settled the active turn early");
        }
        release(&workspace, "settled").await;
        let settled = owner.request::<agent::Activity>(&()).await;
        assert_eq!(settled.entries[0].status, AgentStatus::Idle);
        assert_eq!(settled.turn_completions, [agent::AgentTurnCompletion {
            terminal: target, sequence: if seed_completed_turn { 2 } else { 1 },
        }]);
        assert!(fs::read_to_string(transcript).unwrap().lines().any(|line| {
            let entry: Value = serde_json::from_str(line).unwrap();
            entry["type"] == "compaction" && entry["id"] == SUMMARY_ID
        }));
        let totals = historical_tokens(&mut owner).await;
        fs::write(workspace.join("retire-pi-compaction"), b"").unwrap();
        drop(owner);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        totals
    }).await.expect("isolated automatic Pi compaction fixture deadline")
}

async fn release(workspace: &Path, marker: &str) {
    fs::write(workspace.join(format!("pi-compact-{marker}-go")), b"").unwrap();
    wait_for_file(&workspace.join(format!("pi-compact-{marker}-ack"))).await;
}

fn usage(input: u64, output: u64) -> Value {
    json!({"input": input, "output": output, "cacheRead": 0, "cacheWrite": 0})
}

async fn historical_tokens(peer: &mut ActivityPeer) -> (u64, u64) {
    let timestamp: jiff::Timestamp = DATE.parse().unwrap();
    let mut request = agent::HistoricalUsageRequest {
        provider: AgentProvider::Pi,
        end_day: timestamp.as_second().div_euclid(86_400) + 1,
        days: 1,
        boundaries_ms: None,
        scan: None,
        refresh_prices: false,
    };
    loop {
        match peer.request::<agent::HistoricalUsage>(&request).await {
            agent::HistoricalUsageReply::Progress { scan } => request.scan = Some(scan),
            agent::HistoricalUsageReply::Complete {
                buckets, sessions, ..
            } => {
                assert_eq!(sessions, 1);
                let [bucket] = buckets.as_slice() else {
                    panic!("expected one fixture model bucket: {buckets:?}");
                };
                assert_eq!(bucket.tokens.model, "fixture/model");
                return (bucket.tokens.uncached_input, bucket.tokens.output);
            }
        }
    }
}
