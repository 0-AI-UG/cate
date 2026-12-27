use super::*;
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf};

const ORIGINAL: &str = "8785bf4a-9c52-41be-85d5-fda7c5095312";
const FORK: &str = "2e7fbbd4-08e0-41bd-bbe3-e657788045b0";
const TITLE: &str = "CATE_NATIVE_TITLE";

#[tokio::test]
#[ignore = "spawned only inside a disposable Pi fork PTY"]
async fn report_private_pi_branch_and_fork() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let original = PathBuf::from(std::env::var_os("PI_FIXTURE_ORIGINAL").unwrap());
        let fork = PathBuf::from(std::env::var_os("PI_FIXTURE_FORK").unwrap());
        let workspace = std::env::current_dir().unwrap();
        let (read, write) = hook_peer().await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        let mut transcript = fs::File::create(&original).unwrap();
        append(
            &mut transcript,
            &json!({"type":"session", "version":3, "id":ORIGINAL, "cwd":workspace}),
        );
        let root = turn_rows("root", None, "CATE_ROOT", 1);
        for entry in &root {
            append(&mut transcript, entry);
        }
        post(
            &mut peer,
            "session_start",
            ORIGINAL,
            &original,
            Some("root-reply"),
            None,
        )
        .await;
        ack("root");

        gate("ordinary").await;
        post(
            &mut peer,
            "before_agent_start",
            ORIGINAL,
            &original,
            None,
            Some("abandoned-turn"),
        )
        .await;
        for entry in turn_rows("abandoned", Some("root-reply"), "CATE_ABANDONED", 2) {
            append(&mut transcript, &entry);
        }
        post(
            &mut peer,
            "agent_settled",
            ORIGINAL,
            &original,
            Some("abandoned-reply"),
            Some("abandoned-turn"),
        )
        .await;
        ack("ordinary");

        gate("branch").await;
        post(
            &mut peer,
            "session_tree",
            ORIGINAL,
            &original,
            Some("root-reply"),
            None,
        )
        .await;
        ack("branch");

        gate("active").await;
        post(
            &mut peer,
            "before_agent_start",
            ORIGINAL,
            &original,
            None,
            Some("active-turn"),
        )
        .await;
        let active = turn_rows("active", Some("root-reply"), "CATE_ACTIVE", 3);
        for entry in &active {
            append(&mut transcript, entry);
        }
        post(
            &mut peer,
            "agent_settled",
            ORIGINAL,
            &original,
            Some("active-reply"),
            Some("active-turn"),
        )
        .await;
        ack("active");

        gate("rename").await;
        let title =
            json!({"type":"session_info", "id":"title", "parentId":"active-reply", "name":TITLE});
        append(&mut transcript, &title);
        post(
            &mut peer,
            "session_info_changed",
            ORIGINAL,
            &original,
            Some("active-reply"),
            None,
        )
        .await;
        ack("rename");

        gate("fork").await;
        let mut forked = fs::File::create(&fork).unwrap();
        append(
            &mut forked,
            &json!({
                "type":"session", "version":3, "id":FORK, "cwd":workspace,
                "timestamp":timestamp(10).to_string(), "parentSession":original,
            }),
        );
        for entry in root.iter().chain(&active).chain([&title]) {
            append(&mut forked, entry);
        }
        post(
            &mut peer,
            "session_start",
            FORK,
            &fork,
            Some("active-reply"),
            None,
        )
        .await;
        ack("fork");

        gate("fresh-fork-usage").await;
        append(
            &mut forked,
            &json!({
                "type":"usage", "id":"fork-only", "timestamp":timestamp(11).to_string(),
                "provider":"fixture", "model":"model", "usage":usage(7),
            }),
        );
        ack("fresh-fork-usage");
        wait_for_file(Path::new("retire-pi-fork")).await;
    })
    .await
    .expect("isolated Pi fork fixture deadline");
}

#[tokio::test]
async fn authenticated_pi_branch_and_fork_preserve_the_selected_chat_and_deduplicate_usage() {
    timeout(Duration::from_secs(17), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let pi_home = root.join("pi-home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let bucket = workspace.to_str().unwrap().strip_prefix('/').unwrap().replace(['/', '\\', ':'], "-");
        let sessions = pi_home.join("sessions").join(format!("--{bucket}--"));
        fs::create_dir_all(&sessions).unwrap();
        let original = sessions.join(format!("date_{ORIGINAL}.jsonl"));
        let fork = sessions.join(format!("date_{FORK}.jsonl"));
        let provider = AgentProvider::Pi;
        let executable = root.join(provider.definition().executable);
        script(&executable, r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact pi_fork_usage::report_private_pi_branch_and_fork --nocapture"#);
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
                ("PI_CODING_AGENT_DIR".into(), pi_home.to_str().unwrap().into()),
                ("PI_FIXTURE_ORIGINAL".into(), original.to_str().unwrap().into()),
                ("PI_FIXTURE_FORK".into(), fork.to_str().unwrap().into()),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("private-pi-fork").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        let mut owner = ActivityPeer { read, write, next_request: 3 };

        wait_for_file(&workspace.join("pi-fork-root-ack")).await;
        let initial = observe(&mut owner, &target).await;
        assert_eq!(messages(&initial), ["CATE_ROOT", "Fixture reply"]);
        advance(&workspace, "ordinary").await;
        let ordinary = observe(&mut owner, &target).await;
        assert_eq!(ordinary.generation, initial.generation);
        assert_eq!(messages(&ordinary), ["CATE_ROOT", "Fixture reply", "CATE_ABANDONED", "Fixture reply"]);

        advance(&workspace, "branch").await;
        let selected = observe(&mut owner, &target).await;
        assert_eq!(selected.generation, initial.generation + 1);
        assert_eq!(messages(&selected), messages(&initial));
        advance(&workspace, "active").await;
        let active = observe(&mut owner, &target).await;
        assert_eq!(active.generation, selected.generation);
        assert_eq!(messages(&active), ["CATE_ROOT", "Fixture reply", "CATE_ACTIVE", "Fixture reply"]);

        advance(&workspace, "rename").await;
        let renamed = observe(&mut owner, &target).await;
        assert_eq!(renamed.generation, active.generation);
        assert_eq!(renamed.provider_title.as_deref(), Some(TITLE));
        assert_eq!(messages(&renamed), messages(&active));
        assert_eq!(history_usage(&mut owner).await, (30, 1));

        advance(&workspace, "fork").await;
        let cloned = observe(&mut owner, &target).await;
        assert_eq!(cloned.generation, renamed.generation + 1);
        assert_eq!(cloned.page.as_ref().unwrap().provider_session, FORK);
        assert_eq!(cloned.provider_title.as_deref(), Some(TITLE));
        assert!(cloned.page.as_ref().unwrap().messages == renamed.page.as_ref().unwrap().messages);
        assert_eq!(history_usage(&mut owner).await, (30, 1));
        advance(&workspace, "fresh-fork-usage").await;
        assert_eq!(history_usage(&mut owner).await, (37, 2));

        fs::write(workspace.join("retire-pi-fork"), b"").unwrap();
        drop(owner);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("isolated Pi native branch/history deadline");
}

fn timestamp(offset: i64) -> jiff::Timestamp {
    let base: jiff::Timestamp = "2026-10-30T10:00:00Z".parse().unwrap();
    jiff::Timestamp::from_millisecond(base.as_millisecond() + 1000 * offset).unwrap()
}

fn usage(input: u64) -> Value {
    json!({"input":input, "output":2, "cacheRead":0, "cacheWrite":0})
}

fn turn_rows(id: &str, parent: Option<&str>, text: &str, offset: i64) -> [Value; 2] {
    let entry = format!("{id}-prompt");
    let time = timestamp(offset);
    [
        json!({"type":"message", "id":entry, "parentId":parent, "timestamp":time.to_string(),
            "message":{"role":"user", "content":text}}),
        json!({"type":"message", "id":format!("{id}-reply"), "parentId":entry, "timestamp":time.to_string(),
            "message":{"role":"assistant", "timestamp":time.as_millisecond(), "content":"Fixture reply",
               "provider":"fixture", "model":"model", "stopReason":"stop", "usage":usage(10)}}),
    ]
}

fn append(file: &mut fs::File, value: &Value) {
    writeln!(file, "{value}").unwrap();
}

async fn post(
    peer: &mut ActivityPeer,
    event: &str,
    session: &str,
    path: &Path,
    leaf: Option<&str>,
    turn: Option<&str>,
) {
    let mut payload = json!({"type":event, "sessionId":session, "transcriptPath":path});
    if let Some(leaf) = leaf {
        payload["leafId"] = json!(leaf);
    }
    if let Some(turn) = turn {
        payload["turnId"] = json!(turn);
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
    wait_for_file(Path::new(&format!("pi-fork-{stage}-go"))).await;
}

fn ack(stage: &str) {
    fs::write(format!("pi-fork-{stage}-ack"), b"").unwrap();
}

async fn advance(workspace: &Path, stage: &str) {
    fs::write(workspace.join(format!("pi-fork-{stage}-go")), b"").unwrap();
    wait_for_file(&workspace.join(format!("pi-fork-{stage}-ack"))).await;
}

async fn observe(
    peer: &mut ActivityPeer,
    target: &api::TerminalResource,
) -> agent::ConversationSnapshot {
    let reply = peer
        .request::<agent::PollConversation>(&agent::ConversationPoll {
            terminal: target.clone(),
            after: None,
        })
        .await;
    let agent::ConversationUpdate::Snapshot { snapshot, .. } = reply else {
        panic!("expected a current Pi snapshot");
    };
    snapshot
}

fn messages(snapshot: &agent::ConversationSnapshot) -> Vec<&str> {
    snapshot
        .page
        .as_ref()
        .unwrap()
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect()
}

async fn history_usage(peer: &mut ActivityPeer) -> (u64, u64) {
    let mut request = agent::HistoricalUsageRequest {
        provider: AgentProvider::Pi,
        end_day: timestamp(0).as_second().div_euclid(86_400) + 1,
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
                let [bucket] = buckets.as_slice() else {
                    panic!("expected a single private model usage bucket: {buckets:?}");
                };
                assert_eq!(bucket.tokens.model, "fixture/model");
                return (bucket.tokens.uncached_input, sessions);
            }
        }
    }
}
