use super::*;
use serde_json::{Value, json};

const SESSION: &str = "pi-session";
const TURN: &str = "edit-turn";

fn transcript(home: &Path) -> std::path::PathBuf {
    home.join("sessions/project/date_pi-session.jsonl")
}

fn tool_report(failed: bool) -> Value {
    json!({
        "type": "tool_execution_end",
        "sessionId": SESSION,
        "turnId": TURN,
        "toolName": "edit",
        "toolCallId": if failed { "failed-edit" } else { "successful-edit" },
        "input": {"path": "a.txt", "oldText": "old", "newText": "new"},
        "result": {},
        "executed": true,
        "isError": failed,
        "cwd": std::env::current_dir().unwrap(),
    })
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Pi fixture PTY"]
async fn pi_edit_step_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let home = std::path::PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap());
        let (mut read, mut write) = hook_peer().await;
        let start = json!({
            "type": "before_agent_start",
            "sessionId": SESSION,
            "turnId": TURN,
            "cwd": std::env::current_dir().unwrap(),
            "transcriptPath": transcript(&home),
        });
        let reports = [start, tool_report(true), tool_report(false)];
        for (index, payload) in reports.into_iter().enumerate() {
            if index == 2 {
                wait_for_file(Path::new("run-successful-pi-edit")).await;
                fs::write("a.txt", b"new\n").unwrap();
            }
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                index as u64 + 1,
                &api::AgentHookReport {
                    provider: None,
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
            if index > 0 {
                fs::write(format!("pi-tool-{index}-replied"), b"").unwrap();
            }
        }
        wait_for_file(Path::new("retire-pi-edit-fixture")).await;
    })
    .await
    .expect("disposable Pi edit fixture did not finish");
}

#[tokio::test]
async fn a_failed_pi_edit_is_a_failed_step_but_never_enters_persistent_history() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let pi_home = root.join("pi-data");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join("a.txt"), b"old\n").unwrap();
        commit_all(&workspace, &["*pi-*"]);
        let path = transcript(&pi_home);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!(
                "{}\n",
                json!({"type": "session", "version":3, "id":SESSION, "cwd":workspace})
            ),
        )
        .unwrap();
        let executable = root.join(AgentProvider::Pi.definition().executable);
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact pi_edit::pi_edit_step_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Pi,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("PI_CODING_AGENT_DIR".into(), pi_home.to_str().unwrap().into()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let panel_id = PanelId::new("pi-edit-step").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Pi).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let request = agent::EditHistoryRequest {
            checkout: None,
            source: Some(target.session.panel.clone()),
            before: None,
            limit: agent::MAX_EDIT_HISTORY_PAGE,
        };

        wait_for_file(&workspace.join("pi-tool-1-replied")).await;
        let failure = peer.request::<agent::PollConversation>(&feed.request()).await;
        feed.apply(failure).unwrap();
        let failed_steps = &feed.snapshot().unwrap().steps;
        let [failed] = failed_steps.as_slice() else {
            panic!("expected exactly the reported failed step: {failed_steps:?}");
        };
        assert_eq!(failed.tool, "Edit");
        assert_eq!(failed.subject.as_deref(), Some("a.txt"));
        assert_eq!(failed.state, cate_model::AgentStepState::Failed);
        assert!(peer.request::<agent::EditHistory>(&request).await.records.is_empty());
        assert_eq!(fs::read(workspace.join("a.txt")).unwrap(), b"old\n");

        fs::write(workspace.join("run-successful-pi-edit"), b"").unwrap();
        wait_for_file(&workspace.join("pi-tool-2-replied")).await;
        let success = peer.request::<agent::PollConversation>(&feed.request()).await;
        feed.apply(success).unwrap();
        let steps = &feed.snapshot().unwrap().steps;
        assert_eq!(steps.len(), 2);
        use cate_model::AgentStepState::{Done, Failed};
        assert_eq!([steps[0].state, steps[1].state], [Failed, Done]);
        let history = peer.request::<agent::EditHistory>(&request).await;
        let [record] = history.records.as_slice() else {
            panic!("expected only the successfully applied Pi edit: {:?}", history.records);
        };
        assert_eq!(record.source, target.session);
        assert_eq!(record.provider, AgentProvider::Pi.into());
        assert_eq!(record.conversation, SESSION);
        assert_eq!(record.turn.as_deref(), Some(TURN));
        assert_eq!(record.files[0].changed.path, FilePath::Utf8("a.txt".into()));
        assert_eq!(fs::read(workspace.join("a.txt")).unwrap(), b"new\n");

        fs::write(workspace.join("retire-pi-edit-fixture"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable Pi runtime did not compare step and edit history");
}
