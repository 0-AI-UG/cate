//! What agents change, told by snapshots of the checkout during their tool
//! calls. The agents are this program again, in their terminals: each sends the
//! recorded hooks that the test puts into its folder.

use super::*;
use serde_json::{Value, json};

const TOOL: &str = "the-tool";

struct Checkout {
    _run: TestRun,
    root: std::path::PathBuf,
    workspace: std::path::PathBuf,
    config: EngineConfig,
    peer: ActivityPeer,
    document: DocumentHandle,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
    agents: u64,
}

struct Agent {
    provider: AgentProvider,
    panel: PanelId,
    target: api::TerminalResource,
    /// Where the hooks go that it sends, and how many there were.
    folder: std::path::PathBuf,
    sent: usize,
    transcript: std::path::PathBuf,
}

/// A record in short: its panel, tool, files, and whether they are ambiguous.
type Row = (String, Option<String>, Vec<String>, bool);

fn row(panel: &str, tool: Option<&str>, files: &[&str], ambiguous: bool) -> Row {
    let files = files.iter().map(|file| (*file).to_owned()).collect();
    (panel.into(), tool.map(str::to_owned), files, ambiguous)
}

impl Checkout {
    async fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(root.join("home")).unwrap();
        fs::write(workspace.join("file.txt"), "before\n").unwrap();
        commit_all(&workspace, &[]);
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let (peer, document, shutdown, serving) = Self::serve(&config, &root).await;
        Self {
            _run: run,
            root,
            workspace,
            config,
            peer,
            document,
            shutdown,
            serving,
            agents: 0,
        }
    }

    async fn serve(
        config: &EngineConfig,
        root: &Path,
    ) -> (
        ActivityPeer,
        DocumentHandle,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let shell = shell(root.join("home"));
        let mut runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        let profiles = AgentProvider::ALL.into_iter().map(|provider| {
            let executable = root.join(provider.definition().executable);
            script(
                &executable,
                r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact edit_capture::hook_sender_child --nocapture"#,
            );
            let folder = root.to_str().unwrap();
            let environment = BTreeMap::from([
                ("CATE_FIXTURE_ROOT".into(), folder.into()),
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
                ("PI_CODING_AGENT_DIR".into(), format!("{folder}/pi-data")),
            ]);
            let profile = AgentLaunchProfile {
                executable,
                environment,
                hook_bridge: None,
            };
            (provider, profile)
        });
        runtime
            .configure_agent_launches(profiles.collect())
            .unwrap();
        let trust = runtime.trust();
        let expected = trust.current().cursor;
        if !trust.current().trusted {
            trust
                .change(TrustChange {
                    expected,
                    trusted: true,
                })
                .await
                .unwrap();
        }
        let document = runtime.document_handle().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async {
            let stop = async {
                let _ = stopped.await;
            };
            runtime.serve(stop).await.unwrap();
        });
        let (read, write) = owner_peer(config).await;
        let peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        (peer, document, shutdown, serving)
    }

    async fn stop(self) {
        drop((self.peer, self.document));
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap();
    }

    async fn restarted(self) -> Self {
        let Self {
            _run,
            root,
            workspace,
            config,
            peer,
            document,
            shutdown,
            serving,
            agents,
        } = self;
        drop((peer, document));
        shutdown.send(()).unwrap();
        serving.await.unwrap();
        let (peer, document, shutdown, serving) = Self::serve(&config, &root).await;
        Self {
            _run,
            root,
            workspace,
            config,
            peer,
            document,
            shutdown,
            serving,
            agents,
        }
    }

    async fn agent(&mut self, provider: AgentProvider) -> Agent {
        self.agents += 1;
        let panel = PanelId::new(format!("agent-{}", self.agents)).unwrap();
        add_terminal(&self.document, &panel, self.agents, None).await;
        let ActivityPeer {
            read,
            write,
            next_request,
        } = &mut self.peer;
        let target = launch_terminal(read, write, *next_request, &panel, provider).await;
        *next_request += 2;
        let folder = self.root.join(format!("hooks-{}", self.agents));
        wait_for_file(&folder.join("ready")).await;
        let transcript = self
            .root
            .join("pi-data/sessions/project/date_session.jsonl");
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let header = json!({"type":"session", "version":3, "id":"session", "cwd":self.workspace});
        fs::write(&transcript, format!("{header}\n")).unwrap();
        Agent {
            provider,
            panel,
            target,
            folder,
            sent: 0,
            transcript,
        }
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.workspace.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    async fn records(&mut self) -> Vec<agent::RecordedEdit> {
        let request = agent::EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: agent::MAX_EDIT_HISTORY_PAGE,
        };
        self.peer
            .request::<agent::EditHistory>(&request)
            .await
            .records
    }

    /// The records in short, oldest first.
    async fn rows(&mut self) -> Vec<Row> {
        let records = self.records().await.into_iter().rev();
        records
            .map(|record| {
                let files = record.files.iter().map(|file| match &file.changed.path {
                    FilePath::Utf8(path) => path.clone(),
                    path => panic!("unexpected path {path:?}"),
                });
                let ambiguous = record.files.iter().any(|file| file.ambiguous);
                (
                    record.source.panel.as_str().to_owned(),
                    record.tool.clone(),
                    files.collect(),
                    ambiguous,
                )
            })
            .collect()
    }
}

impl Agent {
    async fn send(&mut self, payload: Value) {
        self.sent += 1;
        let hook = self.folder.join(self.sent.to_string());
        fs::write(hook.with_extension("part"), payload.to_string()).unwrap();
        fs::rename(hook.with_extension("part"), hook.with_extension("json")).unwrap();
        wait_for_file(&hook.with_extension("sent")).await;
    }

    async fn turn(&mut self, session: &str, starts: bool) {
        let status = if starts { "busy" } else { "idle" };
        self.send(match self.provider {
            AgentProvider::ClaudeCode | AgentProvider::Codex => {
                let event = if starts { "UserPromptSubmit" } else { "Stop" };
                json!({"hook_event_name": event, "session_id": session, "prompt": "KEEP_THIS_OUT"})
            }
            AgentProvider::OpenCode => {
                json!({"type": "session.status", "sessionID": session, "status": {"type": status}})
            }
            AgentProvider::Pi => {
                let event = if starts {
                    "before_agent_start"
                } else {
                    "agent_settled"
                };
                json!({"type": event, "sessionId": session, "transcriptPath": self.transcript})
            }
        })
        .await;
    }

    /// A tool call starts, where the CLI tells.
    async fn starts(&mut self, session: &str, tool: &str, call: &str) {
        if matches!(
            self.provider,
            AgentProvider::ClaudeCode | AgentProvider::Codex
        ) {
            self.send(json!({"hook_event_name": "PreToolUse", "session_id": session,
                "tool_name": tool, "tool_use_id": call, "tool_input": {"command": "KEEP_THIS_OUT"}}))
                .await;
        }
    }

    async fn ends(&mut self, session: &str, tool: &str, call: &str) {
        self.send(match self.provider {
            AgentProvider::ClaudeCode | AgentProvider::Codex => {
                json!({"hook_event_name": "PostToolUse", "session_id": session, "tool_name": tool,
                    "tool_use_id": call, "tool_response": "KEEP_THIS_OUT"})
            }
            AgentProvider::OpenCode => {
                json!({"type": "message.part.updated", "sessionID": session, "part": {
                    "type": "tool", "tool": tool, "callID": call, "sessionID": session,
                    "state": {"status": "completed", "input": {}}}})
            }
            AgentProvider::Pi => {
                json!({"type": "tool_execution_end", "sessionId": session, "toolName": tool,
                    "toolCallId": call, "executed": true, "isError": false,
                    "transcriptPath": self.transcript})
            }
        })
        .await;
    }

    /// One call of `TOOL` in a session whose turn runs.
    async fn during(&mut self, call: &str, work: impl FnOnce()) {
        self.starts("session", TOOL, call).await;
        work();
        self.ends("session", TOOL, call).await;
    }
}

#[tokio::test]
#[ignore = "spawned only inside a disposable agent PTY"]
async fn hook_sender_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("CATE_FIXTURE_ROOT").unwrap());
    let folder = (1..)
        .map(|agent| root.join(format!("hooks-{agent}")))
        .find(|folder| fs::create_dir(folder).is_ok())
        .unwrap();
    let (mut read, mut write) = hook_peer().await;
    fs::write(folder.join("ready"), "").unwrap();
    let mut number = 0;
    loop {
        number += 1;
        let hook = folder.join(number.to_string());
        wait_for_file(&hook.with_extension("json")).await;
        let payload = fs::read(hook.with_extension("json")).unwrap();
        let payload = serde_json::from_slice(&payload).unwrap();
        let report = api::AgentHookReport {
            provider: None,
            payload,
        };
        call::<api::ReportAgentHook>(&mut read, &mut write, number, &report).await;
        fs::write(hook.with_extension("sent"), "").unwrap();
    }
}

async fn within<T>(test: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(60), test)
        .await
        .expect("the edit capture test did not finish")
}

#[tokio::test]
async fn every_cli_records_each_turns_changes_once_and_nothing_between_turns() {
    for provider in AgentProvider::ALL {
        within(async {
            let mut checkout = Checkout::new().await;
            let mut agent = checkout.agent(provider).await;
            for file in ["first.txt", "second.txt"] {
                checkout.write("between.txt", file);
                agent.turn("session", true).await;
                agent.starts("session", TOOL, "same-call").await;
                checkout.write(file, "written\n");
                // Without a report of its own, and in a folder of dots.
                checkout.write(&format!(".hidden/{file}"), "written\n");
                agent.ends("session", TOOL, "same-call").await;
                agent.ends("session", TOOL, "same-call").await;
                agent.turn("session", false).await;
                checkout.records().await;
            }
            let tool = provider.announces_tool_calls().then_some(TOOL);
            let expected = ["first.txt", "second.txt"]
                .map(|file| row("agent-1", tool, &[&format!(".hidden/{file}"), file], false));
            assert_eq!(checkout.rows().await, expected, "{provider:?}");
            let records = checkout.records().await;
            assert_ne!(records[0].turn, records[1].turn, "{provider:?}");
            assert!(records.iter().all(|record| record.conversation == "session"
                && record.source == agent.target.session
                && record.provider == provider.into()));
            for file in
                fs::read_dir(checkout.config.runtime.directory().join("agent-edits")).unwrap()
            {
                let stored = fs::read_to_string(file.unwrap().path()).unwrap();
                assert!(!stored.contains("KEEP_THIS_OUT"), "{stored}");
            }
            checkout.stop().await;
        })
        .await;
    }
}

#[tokio::test]
async fn a_hook_without_a_session_records_nothing() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut agent = checkout.agent(AgentProvider::Codex).await;
        agent.starts("", TOOL, "call").await;
        checkout.write("file.txt", "after\n");
        agent.ends("", TOOL, "call").await;
        assert_eq!(checkout.rows().await, []);
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn two_agents_writes_are_told_apart_by_time_and_marked_when_both_ran() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut one = checkout.agent(AgentProvider::Codex).await;
        let mut two = checkout.agent(AgentProvider::ClaudeCode).await;
        one.during("first", || checkout.write("one.txt", "1\n"))
            .await;
        two.during("second", || checkout.write("two.txt", "2\n"))
            .await;
        one.starts("session", TOOL, "third").await;
        two.starts("session", TOOL, "fourth").await;
        checkout.write("shared.txt", "both\n");
        one.ends("session", TOOL, "third").await;
        two.ends("session", TOOL, "fourth").await;
        let mut rows = checkout.rows().await;
        rows.sort();
        let tool = Some(TOOL);
        assert_eq!(
            rows,
            [
                row("agent-1", tool, &["one.txt"], false),
                row("agent-1", tool, &["shared.txt"], true),
                row("agent-2", tool, &["shared.txt"], true),
                row("agent-2", tool, &["two.txt"], false),
            ]
        );
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_subagents_call_inside_the_call_that_started_it_has_its_file_once() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut agent = checkout.agent(AgentProvider::ClaudeCode).await;
        agent.turn("session", true).await;
        agent.starts("session", "Task", "task").await;
        let child = |event: &str| {
            json!({"hook_event_name": event, "session_id": "session", "agent_id": "child",
                "agent_type": "general-purpose", "tool_name": "Bash", "tool_use_id": "inner"})
        };
        agent.send(child("PreToolUse")).await;
        checkout.write("file.txt", "after\n");
        agent.send(child("PostToolUse")).await;
        agent.ends("session", "Task", "task").await;
        assert_eq!(
            checkout.rows().await,
            [row("agent-1", Some("Bash"), &["file.txt"], false)]
        );
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_call_that_never_reported_its_end_is_over_with_its_turn() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut agent = checkout.agent(AgentProvider::ClaudeCode).await;
        agent.turn("session", true).await;
        agent.starts("session", "Bash", "refused").await;
        agent.turn("session", false).await;
        checkout.records().await;
        checkout.write("file.txt", "by the person\n");
        agent.turn("session", true).await;
        agent.during("next", || {}).await;
        assert_eq!(checkout.rows().await, []);
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn an_agent_that_quit_in_a_call_writes_nothing_more() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut gone = checkout.agent(AgentProvider::Codex).await;
        gone.starts("session", TOOL, "killed").await;
        checkout.write("last.txt", "its last\n");
        let title = {
            let snapshot = checkout.document.snapshot().await.unwrap();
            snapshot.document.panels[&gone.panel].title.clone()
        };
        // Ctrl-C ends the fixture, which tells nobody.
        checkout.peer.ctrl_c(1, &gone.target).await;
        while checkout.rows().await.is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
        checkout.write("file.txt", "by the person\n");
        let mut other = checkout.agent(AgentProvider::Codex).await;
        other.during("next", || {}).await;
        assert_eq!(
            checkout.rows().await,
            [row("agent-1", Some(TOOL), &["last.txt"], false)]
        );
        assert_eq!(checkout.records().await[0].source_title, Some(title));
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_runtime_that_stops_in_a_call_keeps_its_records_and_goes_on_later() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut agent = checkout.agent(AgentProvider::Codex).await;
        agent
            .during("whole", || checkout.write("kept.txt", "kept\n"))
            .await;
        let kept = [row("agent-1", Some(TOOL), &["kept.txt"], false)];
        assert_eq!(checkout.rows().await, kept);
        agent.starts("session", TOOL, "cut off").await;
        checkout.write("unknown.txt", "whose?\n");
        drop(agent);
        let mut checkout = checkout.restarted().await;
        assert_eq!(checkout.rows().await, kept);
        let mut agent = checkout.agent(AgentProvider::Codex).await;
        agent
            .during("later", || checkout.write("later.txt", "later\n"))
            .await;
        // Nobody can say who wrote `unknown.txt`, so it is nobody's.
        let [first] = kept;
        let later = row("agent-2", Some(TOOL), &["later.txt"], false);
        assert_eq!(checkout.rows().await, [first, later]);
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_failed_snapshot_does_not_end_the_recording() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut agent = checkout.agent(AgentProvider::Codex).await;
        agent
            .during("first", || checkout.write("first.txt", "1\n"))
            .await;
        checkout.records().await;
        let copies = checkout.config.runtime.directory().join("agent-snapshots");
        let copy = fs::read_dir(copies)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(copy.join("index"), "broken").unwrap();
        agent
            .during("lost", || checkout.write("lost.txt", "2\n"))
            .await;
        checkout.records().await;
        agent.during("again", || {}).await;
        checkout.records().await;
        agent
            .during("next", || checkout.write("next.txt", "3\n"))
            .await;
        let tool = Some(TOOL);
        assert_eq!(
            checkout.rows().await,
            [
                row("agent-1", tool, &["first.txt"], false),
                row("agent-1", tool, &["next.txt"], false),
            ]
        );
        checkout.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_call_that_changes_many_files_records_them_all() {
    within(async {
        let mut checkout = Checkout::new().await;
        let mut agent = checkout.agent(AgentProvider::Codex).await;
        agent
            .during("many", || {
                for file in 0..250 {
                    checkout.write(&format!("many/{file:03}.txt"), "new\n");
                }
            })
            .await;
        let rows = checkout.rows().await;
        let files: Vec<_> = rows.iter().flat_map(|row| &row.2).collect();
        assert_eq!(files.len(), 250);
        assert!(files.is_sorted() && rows.len() == 3);
        checkout.stop().await;
    })
    .await;
}
