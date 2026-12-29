use super::*;
use cate_client::AgentConversationFeed;
use cate_model::AgentStatus::{Idle, Running};
use cate_protocol::agent_rpc::{ConversationDelta, ConversationUpdate};
use serde_json::{Value, json};
use std::io::Write;

const ORIGINAL: &str = "11111111-2222-4333-8444-555555555555";
const ROTATED: &str = "11111111-2222-4333-8444-666666666666";
const USER_ID: &str = "125a7d46-4cc0-4d64-a0d8-e341d229ac29";
const REPLY_ID: &str = "125a7d46-4cc0-4d64-a0d8-e341d229ac30";

#[tokio::test]
#[ignore = "spawned only inside a disposable conversation fixture PTY"]
async fn claude_conversation_feed_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(30), async {
        let (read, write) = hook_peer().await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        for index in 0.. {
            let path = format!("feed-reports-{index}.json");
            while !Path::new(&path).is_file() {
                if Path::new("retire-conversation-feed").is_file() {
                    return;
                }
                sleep(Duration::from_millis(5)).await;
            }
            let reports: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            for report in reports {
                peer.request::<api::ReportAgentHook>(&api::AgentHookReport {
                    provider: None,
                    payload: report.as_object().unwrap().clone(),
                })
                .await;
            }
            fs::write(format!("feed-reported-{index}"), b"").unwrap();
        }
    })
    .await
    .expect("private Claude conversation reporter deadline");
}

struct Fixture {
    _fixture: TestRun,
    workspace: std::path::PathBuf,
    projects: std::path::PathBuf,
    report_index: usize,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
    peer: ActivityPeer,
    config: EngineConfig,
    feed: AgentConversationFeed,
    document: DocumentHandle,
    target: api::TerminalResource,
}

impl Fixture {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let config_home = root.join("claude-data");
        let project_base: String = workspace
            .to_str()
            .unwrap()
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '-'
                }
            })
            .collect();
        let projects = config_home.join("projects").join(project_base);
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::create_dir_all(&projects).unwrap();
        let executable = root.join("claude");
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact conversation_feed::claude_conversation_feed_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CLAUDE_CONFIG_DIR".into(),
                            config_home.to_str().unwrap().into(),
                        ),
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
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let panel_id = PanelId::new("conversation-feed").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(
            &mut read,
            &mut write,
            1,
            &panel_id,
            AgentProvider::ClaudeCode,
        )
        .await;
        let peer = ActivityPeer {
            read,
            write,
            next_request: 3,
        };
        let feed = AgentConversationFeed::new(target.clone());
        let mut run = Self {
            _fixture: fixture,
            workspace,
            projects,
            report_index: 0,
            shutdown,
            serving,
            peer,
            config,
            feed,
            document,
            target,
        };
        run.write_prompt(ORIGINAL, "Fix it");
        run.reports(vec![run.hook(ORIGINAL, "UserPromptSubmit")])
            .await;
        run.update().await;
        assert_eq!(run.feed.snapshot().unwrap().state, Running);
        assert_eq!(run.messages(), vec!["Fix it"]);
        run
    }

    fn transcript(&self, session: &str) -> std::path::PathBuf {
        self.projects.join(format!("{session}.jsonl"))
    }

    fn write_prompt(&self, session: &str, text: &str) {
        let user = json!({"type":"user", "sessionId":session, "cwd":self.workspace,
            "uuid":USER_ID, "parentUuid":null,
            "message":{"role":"user","content":text}});
        fs::write(self.transcript(session), format!("{user}\n")).unwrap();
    }

    fn append_reply(&self, text: &str) {
        append_reply(&self.transcript(ORIGINAL), &self.workspace, text);
    }

    fn hook(&self, session: &str, event: &str) -> Value {
        json!({"hook_event_name":event, "session_id":session, "cwd":self.workspace,
            "transcript_path":self.transcript(session)})
    }

    fn tool(&self, name: &str, command: &str) -> Value {
        let mut payload = self.hook(ORIGINAL, "PostToolUse");
        payload["tool_name"] = json!(name);
        payload["tool_input"] = json!({"command":command});
        payload
    }

    async fn reports(&mut self, reports: Vec<Value>) {
        let index = self.report_index;
        self.report_index += 1;
        let path = self.workspace.join("feed-report.pending");
        fs::write(&path, serde_json::to_vec(&reports).unwrap()).unwrap();
        fs::rename(
            path,
            self.workspace.join(format!("feed-reports-{index}.json")),
        )
        .unwrap();
        timeout(
            Duration::from_secs(8),
            wait_for_file(&self.workspace.join(format!("feed-reported-{index}"))),
        )
        .await
        .expect("real provider did not acknowledge the scoped hook report");
    }

    async fn update(&mut self) -> ConversationUpdate {
        let result = self
            .peer
            .request::<agent::PollConversation>(&self.feed.request())
            .await;
        self.feed.apply(result.clone()).unwrap();
        result
    }

    async fn fresh_snapshot(&mut self) -> agent::ConversationSnapshot {
        let update = self
            .peer
            .request::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: self.target.clone(),
                after: None,
            })
            .await;
        let ConversationUpdate::Snapshot { snapshot, .. } = update else {
            panic!("a new observer should receive a complete native conversation snapshot");
        };
        snapshot
    }

    fn messages(&self) -> Vec<&str> {
        self.feed
            .snapshot()
            .unwrap()
            .page
            .as_ref()
            .map(|page| page.messages.iter().map(|msg| msg.text.as_str()).collect())
            .unwrap_or_default()
    }

    async fn finish(self) {
        fs::write(self.workspace.join("retire-conversation-feed"), b"").unwrap();
        drop(self.peer);
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap();
    }
}

fn append_reply(transcript: &Path, workspace: &Path, text: &str) {
    let reply = json!({"type":"assistant", "sessionId":ORIGINAL, "cwd":workspace,
        "uuid":REPLY_ID, "parentUuid":USER_ID,
        "message":{"role":"assistant","content":[{"type":"text","text":text}]}});
    fs::OpenOptions::new()
        .append(true)
        .open(transcript)
        .unwrap()
        .write_all(format!("{reply}\n").as_bytes())
        .unwrap();
}

fn patch(update: ConversationUpdate) -> ConversationDelta {
    let ConversationUpdate::Patch { delta, .. } = update else {
        panic!("a known, same-generation transcript must update through a native delta");
    };
    delta
}

#[tokio::test]
async fn a_completed_reply_arrives_in_one_delta_with_the_ready_status() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.append_reply("All done");
        run.reports(vec![run.hook(ORIGINAL, "Stop")]).await;
        let result = patch(run.update().await);
        assert_eq!(result.state, Idle);
        assert_eq!((result.drop_front, result.retain), (0, 1));
        assert_eq!(
            result
                .append
                .iter()
                .map(|msg| msg.text.as_str())
                .collect::<Vec<_>>(),
            ["All done"]
        );
        assert_eq!(run.messages(), ["Fix it", "All done"]);
        run.finish().await;
    })
    .await
    .expect("native reply and ready delta deadline");
}

#[tokio::test]
async fn a_stop_hook_without_a_reply_waits_and_then_sends_a_combined_delta() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.reports(vec![run.hook(ORIGINAL, "Stop")]).await;
        let transcript = run.transcript(ORIGINAL);
        let workspace = run.workspace.clone();
        let updates = {
            let update = run.update();
            tokio::pin!(update);
            match timeout(Duration::from_millis(450), &mut update).await {
                Ok(premature) => {
                    append_reply(&transcript, &workspace, "Fixed.");
                    Err(premature)
                }
                Err(_) => {
                    append_reply(&transcript, &workspace, "Fixed.");
                    Ok(update.await)
                }
            }
        };
        let (premature, result) = match updates {
            Ok(combined) => (None, patch(combined)),
            Err(early) => (Some(early), patch(run.update().await)),
        };
        assert_eq!(result.state, Idle);
        assert_eq!(
            result
                .append
                .iter()
                .map(|msg| msg.text.as_str())
                .collect::<Vec<_>>(),
            ["Fixed."]
        );
        assert_eq!(run.messages(), ["Fix it", "Fixed."]);
        run.finish().await;
        let premature_state = premature.map(|update| {
            let early = patch(update);
            assert!(early.append.is_empty());
            early.state
        });
        assert_eq!(
            premature_state, None,
            "Stop published a separate delta before the reply appeared"
        );
    })
    .await
    .expect("native late final reply deadline");
}

#[tokio::test]
async fn a_turn_with_an_unanswered_last_step_defers_ready_then_settles_without_a_reply() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.append_reply("Looking");
        run.update().await;
        run.reports(vec![run.tool("Bash", "npm test")]).await;
        run.update().await;
        assert_eq!(run.feed.steps()[0].subject.as_deref(), Some("npm test"));
        run.reports(vec![run.hook(ORIGINAL, "Stop")]).await;
        let (result, observed_immediately) = {
            let update = run.update();
            tokio::pin!(update);
            match timeout(Duration::from_millis(900), &mut update).await {
                Ok(immediate) => (patch(immediate), true),
                Err(_) => (patch(update.await), false),
            }
        };
        assert_eq!(result.state, Idle);
        assert!(result.append.is_empty());
        assert_eq!(run.messages(), ["Fix it", "Looking"]);
        run.finish().await;
        assert!(
            !observed_immediately,
            "the native conversation published ready before its last step had a reply grace period"
        );
    })
    .await
    .expect("native settle without reply deadline");
}

#[tokio::test]
#[ignore = "gap: live-conversation-tool-step-deltas-replay-the-existing-step-list"]
async fn live_tool_step_delta_contains_only_the_new_step_for_the_watched_panel() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.reports(vec![run.tool("Bash", "npm test")]).await;
        run.update().await;
        assert_eq!(run.feed.steps()[0].subject.as_deref(), Some("npm test"));
        run.reports(vec![run.tool("Read", "src/a.ts")]).await;
        let changed = patch(run.update().await);
        assert_eq!(run.feed.steps().len(), 2);
        assert!(changed.append.is_empty());
        let steps = changed.steps.unwrap();
        let subjects: Vec<_> = steps
            .iter()
            .map(|step| step.subject.as_deref().unwrap())
            .collect();
        run.finish().await;
        assert_eq!(
            subjects,
            ["src/a.ts"],
            "an append replays the prior panel tool steps"
        );
    })
    .await
    .expect("native tool step delta deadline");
}

#[tokio::test]
#[ignore = "gap: live-conversation-step-cap-still-replays-the-retained-history"]
async fn stepping_past_the_native_history_limit_does_not_resend_the_full_step_vector() {
    timeout(Duration::from_secs(20), async {
        let mut run = Fixture::start().await;
        let cap = agent::MAX_CONVERSATION_STEPS;
        run.reports(
            (0..cap)
                .map(|i| run.tool("Bash", &format!("step {i}")))
                .collect(),
        )
        .await;
        run.update().await;
        assert_eq!(run.feed.steps().len(), cap);
        let mut full_resends = 0;
        for i in cap..cap + 4 {
            run.reports(vec![run.tool("Bash", &format!("step {i}"))])
                .await;
            let changed = patch(run.update().await);
            assert!(changed.append.is_empty());
            full_resends +=
                usize::from(changed.steps.as_ref().is_some_and(|steps| steps.len() > 1));
            assert_eq!(run.feed.steps().len(), cap);
            assert_eq!(
                run.feed.steps().last().unwrap().subject,
                Some(format!("step {i}"))
            );
        }
        run.finish().await;
        assert!(
            full_resends <= 1,
            "{full_resends} retained history vectors were resent for four appended steps"
        );
    })
    .await
    .expect("native tool step cap deadline");
}

#[tokio::test]
async fn rotating_the_provider_clears_the_feed_before_a_new_transcript_appears() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.append_reply("Old reply");
        run.reports(vec![run.tool("Bash", "old tool")]).await;
        run.update().await;
        assert_eq!(run.messages(), ["Fix it", "Old reply"]);
        assert_eq!(run.feed.steps()[0].subject.as_deref(), Some("old tool"));
        let old_generation = run.feed.snapshot().unwrap().generation;

        assert!(!run.transcript(ROTATED).exists());
        run.reports(vec![run.hook(ROTATED, "SessionStart")]).await;
        assert!(matches!(
            run.update().await,
            ConversationUpdate::Snapshot { .. }
        ));
        let reset = run.feed.snapshot().unwrap();
        assert_eq!(reset.state, Idle);
        assert!(reset.page.is_none() && reset.steps.is_empty());
        assert_ne!(reset.generation, old_generation);

        run.write_prompt(ROTATED, "New prompt");
        run.reports(vec![run.hook(ROTATED, "UserPromptSubmit")])
            .await;
        run.update().await;
        assert_eq!(run.messages(), ["New prompt"]);
        assert_eq!(
            run.feed
                .snapshot()
                .unwrap()
                .page
                .as_ref()
                .unwrap()
                .provider_session,
            ROTATED
        );
        assert!(run.feed.steps().is_empty());
        run.finish().await;
    })
    .await
    .expect("native provider session rotation deadline");
}

#[tokio::test]
async fn closing_a_panel_retires_its_tool_steps_before_reopening_the_same_panel() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.reports(vec![run.tool("Bash", "retired panel tool")])
            .await;
        run.update().await;
        assert_eq!(
            run.feed.steps()[0].subject.as_deref(),
            Some("retired panel tool")
        );
        let panel = run.target.session.panel.clone();
        let state = run.document.snapshot().await.unwrap();
        run.document
            .apply(DocumentMutation {
                epoch: state.epoch.clone(),
                base_sequence: state.sequence,
                key: OperationKey {
                    client: ClientId::new("close-conversation-panel").unwrap(),
                    counter: 1,
                },
                batch: Batch {
                    operations: vec![Operation::RemovePanel { id: panel.clone() }],
                    discard: [(panel.clone(), cate_model::Discard::Anything)]
                        .into_iter()
                        .collect(),
                },
            })
            .await
            .unwrap();
        loop {
            let sessions = run.peer.request::<terminal::Sessions>(&()).await;
            if sessions
                .sessions
                .iter()
                .all(|row| row.id != run.target.session)
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        let reply = rpc_reply::<agent::PollConversation>(
            &mut run.peer.read,
            &mut run.peer.write,
            run.peer.next_request,
            &run.feed.request(),
        )
        .await;
        run.peer.next_request += 1;
        assert!(matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Gone));
        for index in 0..run.report_index {
            fs::remove_file(run.workspace.join(format!("feed-reports-{index}.json"))).unwrap();
            fs::remove_file(run.workspace.join(format!("feed-reported-{index}"))).unwrap();
        }

        add_terminal(&run.document, &panel, 2, None).await;
        let replacement = launch_terminal(
            &mut run.peer.read,
            &mut run.peer.write,
            run.peer.next_request,
            &panel,
            AgentProvider::ClaudeCode,
        )
        .await;
        run.peer.next_request += 2;
        assert_eq!(replacement.session.panel, panel);
        assert_ne!(replacement.terminal, run.target.terminal);
        assert_ne!(replacement.session, run.target.session);
        let mut feed = AgentConversationFeed::new(replacement);
        let reply = run
            .peer
            .request::<agent::PollConversation>(&feed.request())
            .await;
        feed.apply(reply).unwrap();
        assert!(feed.steps().is_empty());
        assert!(feed.snapshot().unwrap().page.is_none());
        run.finish().await;
    })
    .await
    .expect("closed and reopened native panel conversation deadline");
}

#[tokio::test]
async fn the_native_prompt_observer_tracks_queue_and_withdrawal_without_the_transcript() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        let baseline = run
            .peer
            .request::<agent::TerminalPrompts>(&run.target)
            .await;
        assert!(baseline.prompts.is_empty());
        // Move the fixture transcript away after the initial conversation read.
        // The prompt owner should keep delivering updates with no transcript at its path.
        let transcript = run.transcript(ORIGINAL);
        let away = transcript.with_extension("hidden");
        fs::rename(&transcript, &away).unwrap();
        let (read, write) = owner_peer(&run.config).await;
        let mut observer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };

        let cursor = agent::TerminalPromptCursor {
            terminal: run.target.clone(),
            revision: baseline.revision,
        };
        let queued = {
            let observed = observer.request::<agent::PollTerminalPrompts>(&cursor);
            tokio::pin!(observed);
            assert!(
                timeout(Duration::from_millis(75), &mut observed)
                    .await
                    .is_err()
            );
            let committed = run
                .peer
                .request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
                    terminal: run.target.clone(),
                    expected_revision: baseline.revision,
                    action: agent::PromptAction::Enqueue {
                        text: "next".into(),
                        now: false,
                    },
                })
                .await;
            let queued = observed.await;
            assert!(committed == queued);
            queued
        };
        let [item] = queued.prompts.as_slice() else {
            panic!("native observer expected a single queued prompt");
        };
        assert_eq!(item.text, "next");
        assert_eq!(item.state, agent::PromptState::Queued);

        let withdrawn = run
            .peer
            .request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
                terminal: run.target.clone(),
                expected_revision: queued.revision,
                action: agent::PromptAction::Withdraw { id: item.id },
            })
            .await;
        let seen = observer
            .request::<agent::PollTerminalPrompts>(&agent::TerminalPromptCursor {
                terminal: run.target.clone(),
                revision: queued.revision,
            })
            .await;
        assert!(seen == withdrawn && seen.prompts.is_empty());
        assert_eq!(seen.revision, queued.revision + 1);
        assert!(!transcript.exists());
        fs::rename(away, transcript).unwrap();
        assert_eq!(run.messages(), ["Fix it"]);
        run.finish().await;
    })
    .await
    .expect("native queue without transcript deadline");
}

#[tokio::test]
#[ignore = "gap: claude-explicit-switchback-to-retired-conversation-is-refused"]
async fn claude_late_hooks_keep_the_current_conversation_and_explicit_start_switches_back() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.reports(vec![run.tool("Bash", "current tool")]).await;
        let initial = run.fresh_snapshot().await;
        let repeated = run.hook(ORIGINAL, "SessionStart");
        run.reports(vec![repeated.clone(), repeated]).await;
        let repeated = run.fresh_snapshot().await;
        assert_eq!(repeated.generation, initial.generation);
        assert_eq!(repeated.steps, initial.steps);

        run.write_prompt(ROTATED, "New session from turn");
        run.reports(vec![run.hook(ROTATED, "UserPromptSubmit")])
            .await;
        let started = run.fresh_snapshot().await;
        assert_ne!(started.generation, initial.generation);
        assert_eq!(started.page.as_ref().unwrap().provider_session, ROTATED);
        assert!(started.steps.is_empty());

        run.reports(vec![run.hook(ROTATED, "SessionStart")]).await;
        let confirmed = run.fresh_snapshot().await;
        run.reports(vec![run.hook(ORIGINAL, "Stop")]).await;
        let late = run.fresh_snapshot().await;

        let mut switch_back = run.hook(ORIGINAL, "SessionStart");
        switch_back["source"] = json!("resume");
        run.reports(vec![switch_back]).await;
        let restored = run.fresh_snapshot().await;
        run.finish().await;
        assert_eq!(confirmed.page.as_ref().unwrap().provider_session, ROTATED);
        assert_eq!(late.page.as_ref().unwrap().provider_session, ROTATED);
        assert_eq!(
            (confirmed.generation, late.generation),
            (started.generation, started.generation),
            "confirmation and a late retired turn must keep the conversation's active generation"
        );
        assert_eq!(
            restored.page.as_ref().unwrap().provider_session,
            ORIGINAL,
            "an explicit SessionStart should restore the chosen earlier conversation"
        );
        assert_ne!(restored.generation, started.generation);
    })
    .await
    .expect("isolated native conversation switch deadline");
}

#[tokio::test]
#[ignore = "gap: claude-explicit-clear-and-replacement-start-advance-separately"]
async fn claude_explicit_clear_and_following_session_start_reset_the_feed_only_once() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        let initial = run.fresh_snapshot().await;
        assert_eq!(initial.page.as_ref().unwrap().provider_session, ORIGINAL);
        run.reports(vec![run.tool("Bash", "retired tool")]).await;
        let with_step = run.fresh_snapshot().await;
        assert_eq!(with_step.generation, initial.generation);
        assert_eq!(with_step.steps[0].subject.as_deref(), Some("retired tool"));

        let mut clear = run.hook(ORIGINAL, "SessionEnd");
        clear["reason"] = json!("clear");
        run.reports(vec![clear.clone()]).await;
        let cleared = run.fresh_snapshot().await;
        assert_ne!(cleared.generation, with_step.generation);
        assert!(cleared.page.is_none() && cleared.steps.is_empty());

        run.write_prompt(ROTATED, "Prompt after clear");
        run.reports(vec![run.hook(ROTATED, "SessionStart")]).await;
        let reopened = run.fresh_snapshot().await;
        let page = reopened.page.as_ref().unwrap();
        assert_eq!(page.provider_session, ROTATED);
        assert_eq!(page.messages[0].text, "Prompt after clear");
        assert!(reopened.steps.is_empty());

        run.reports(vec![clear]).await;
        let replayed = run.fresh_snapshot().await;
        run.finish().await;
        assert!(
            replayed.page == reopened.page && replayed.steps == reopened.steps,
            "a stale SessionEnd changed the replacement conversation"
        );
        assert_eq!(
            (reopened.generation, replayed.generation),
            (cleared.generation, cleared.generation),
            "explicit clear, replacement SessionStart and stale SessionEnd should share one reset"
        );
    })
    .await
    .expect("isolated native conversation clear deadline");
}

#[tokio::test]
#[ignore = "gap: live-conversation-accepts-a-late-snapshot-from-a-retired-generation"]
async fn a_delayed_live_snapshot_cannot_resurrect_a_retired_same_session_branch() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        run.reports(vec![run.tool("Bash", "old tool")]).await;
        run.update().await;
        let old = run.peer.request::<agent::PollConversation>(&agent::ConversationPoll {
            terminal: run.target.clone(), after: None,
        }).await;
        let ConversationUpdate::Snapshot { snapshot, .. } = &old else {
            panic!("a new observer should receive the real current snapshot");
        };
        let old_generation = snapshot.generation;
        assert_eq!(snapshot.steps[0].subject.as_deref(), Some("old tool"));
        assert_eq!(snapshot.page.as_ref().unwrap().messages[0].text, "Fix it");

        let mut clear = run.hook(ORIGINAL, "SessionEnd");
        clear["reason"] = json!("clear");
        run.reports(vec![clear]).await;
        run.update().await;
        let empty = run.feed.snapshot().unwrap();
        assert_ne!(empty.generation, old_generation);
        assert!(empty.page.is_none() && empty.steps.is_empty());
        // The clear itself must retire the old content while the old file
        // is still untouched. Only then make the selected branch available.
        run.write_prompt(ORIGINAL, "Selected branch");
        let mut reopen = run.hook(ORIGINAL, "SessionStart");
        reopen["source"] = json!("clear");
        run.reports(vec![reopen, run.hook(ORIGINAL, "UserPromptSubmit")]).await;
        run.update().await;
        assert_eq!(run.messages(), ["Selected branch"]);
        assert_eq!(run.feed.snapshot().unwrap().page.as_ref().unwrap().provider_session, ORIGINAL);
        assert!(run.feed.steps().is_empty());

        // Delay delivery of an actual runtime snapshot across the branch reset.
        let _ = run.feed.apply(old);
        let visible = run.messages().into_iter().map(str::to_owned).collect::<Vec<_>>();
        let step_count = run.feed.steps().len();
        run.finish().await;
        assert_eq!((visible.as_slice(), step_count), (["Selected branch".to_owned()].as_slice(), 0),
            "an older generation snapshot resurrected the retired branch through the real client feed");
    }).await.expect("same session native conversation generation deadline");
}

#[tokio::test]
async fn an_agent_whose_helper_works_on_is_not_done_until_the_helper_is() {
    timeout(Duration::from_secs(12), async {
        let mut run = Fixture::start().await;
        let helpers = run.projects.join(ORIGINAL).join("subagents");
        fs::create_dir_all(&helpers).unwrap();
        let started = jiff::Timestamp::now().to_string();
        let record = |kind: &str, content: Value, reason: Value| {
            json!({"type":kind, "sessionId":ORIGINAL, "agentId":"h1", "isSidechain":true,
                "timestamp":started, "message":{"role":kind, "content":content, "stop_reason":reason}})
        };
        let helper = helpers.join("agent-h1.jsonl");
        let prompt = record("user", json!("Look around"), Value::Null);
        fs::write(&helper, format!("{prompt}\n")).unwrap();
        fs::write(helpers.join("agent-h1.meta.json"), r#"{"description":"Look around"}"#).unwrap();
        run.append_reply("I sent a helper");
        run.reports(vec![run.hook(ORIGINAL, "Stop")]).await;

        // At its prompt, which takes prompts, but at work all the same.
        let mut activity = run.peer.request::<agent::Activity>(&()).await;
        while !activity.entries.first().is_some_and(|entry| entry.background) {
            sleep(Duration::from_millis(20)).await;
            activity = run.peer.request::<agent::Activity>(&()).await;
        }
        assert_eq!(activity.entries[0].status, Idle);
        assert!(activity.turn_completions.is_empty(), "it is not done yet");

        let done = record(
            "assistant",
            json!([{"type":"text", "text":"Found it"}]),
            json!("end_turn"),
        );
        fs::write(&helper, format!("{prompt}\n{done}\n")).unwrap();
        while activity.turn_completions.is_empty() {
            sleep(Duration::from_millis(20)).await;
            activity = run.peer.request::<agent::Activity>(&()).await;
        }
        assert!(!activity.entries[0].background);
        run.finish().await;
    })
    .await
    .expect("helper settle deadline");
}
