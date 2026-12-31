//! What runs over the connection of Cate's code in an agent CLI, with the test
//! in that code's place.
use super::*;
use cate_protocol::CallerToken;

/// Writes down what it was given, then shows whatever it is told to.
const CLI: &str = r#"#!/bin/sh
{ /usr/bin/env; echo "CATE_FIXTURE_PID=$$"; } > agent-env.tmp
/bin/mv agent-env.tmp agent-env
printf '\033[?2004h'
while :; do
    if [ -f say ]; then /bin/cat say; /bin/rm say; fi
    /bin/sleep 0.02
done
"#;

struct Connected {
    _fixture: TestRun,
    workspace: PathBuf,
    peer: Peer,
    config: EngineConfig,
    target: api::TerminalResource,
    code: AgentCode,
    vars: BTreeMap<String, String>,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl Connected {
    async fn start(provider: AgentProvider) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let (workspace, home) = (root.join("p"), root.join("home"));
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = root.join(provider.definition().executable);
        fs::write(&executable, CLI).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            })
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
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
        drop(trust);
        let panel = PanelId::new("connected-agent").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &panel, provider).await;
        wait_for_file(&workspace.join("agent-env")).await;
        let vars: BTreeMap<String, String> = fs::read_to_string(workspace.join("agent-env"))
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        let mut code = AgentCode::from_vars(&vars);
        code.pid = vars["CATE_FIXTURE_PID"].parse().unwrap();
        Self {
            _fixture: fixture,
            workspace,
            peer,
            config,
            target,
            code,
            vars,
            shutdown,
            serving,
        }
    }

    /// A caller with the terminal's own token, as `cate` in it.
    async fn caller(&self) -> Peer {
        let token = CallerToken::parse(self.vars["CATE_TOKEN"].clone()).unwrap();
        let (read, write) = NegotiatedConnection::connect_caller(
            connect_local(&self.config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            token,
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap()
        .into_parts();
        Peer {
            read,
            write,
            next: 1,
        }
    }

    /// Has the CLI declare `state` to its terminal (OSC 7501).
    fn declares(&self, provider: AgentProvider, state: &str) {
        let said = format!("\x1b]7501;state={state}:app={}\x07", provider.as_str());
        let staged = self.workspace.join("say.tmp");
        fs::write(&staged, said).unwrap();
        fs::rename(staged, self.workspace.join("say")).unwrap();
    }

    async fn status(&mut self) -> AgentStatus {
        let activity = self.peer.call::<agent::Activity>(&()).await;
        let mut entries = activity.entries.iter();
        entries
            .find(|entry| entry.session == self.target.session)
            .map_or(AgentStatus::Unknown, |entry| entry.status)
    }

    async fn becomes(&mut self, wanted: AgentStatus) {
        timeout(Duration::from_secs(6), async {
            while self.status().await != wanted {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the agent never was {wanted:?}"));
    }

    async fn stop(self) {
        drop(self.peer);
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap();
    }
}

fn said(event: &str) -> Value {
    json!({"hook_event_name": event, "session_id": SESSION, "prompt": "Go",
        "ask_id": "first", "tool_name": "Bash", "tool_input": {"command": "true"}})
}

#[tokio::test]
async fn an_answer_reaches_the_cli_by_its_ask_id_and_an_old_id_is_refused_in_words() {
    timeout(Duration::from_secs(30), async {
        let mut run = Connected::start(AgentProvider::Codex).await;
        run.code.report("codex", &said("TurnStart")).await;
        run.code.report("codex", &said("Ask")).await;
        run.becomes(AgentStatus::AwaitingApproval).await;
        let request = agent::AnswerRequest {
            terminal: run.target.clone(),
            ask: "first".into(),
            answer: cate_model::AgentAnswer::Allow { always: false },
        };
        let code = run.code.clone();
        let cli = tokio::spawn(async move {
            let command = code.command("codex", Some("first")).await;
            code.report("codex", &said("AskEnd")).await;
            command
        });
        run.peer.call::<agent::Answer>(&request).await;
        let command = cli.await.unwrap();
        assert_eq!(command["kind"], "answer", "{command}");
        assert_eq!(command["answer"], json!({"kind": "allow"}));
        run.becomes(AgentStatus::Running).await;

        let id = run.peer.next;
        run.peer.next += 1;
        run.peer
            .write
            .enqueue(&Frame::Control(
                agent::Answer::request(id, &request).unwrap(),
            ))
            .unwrap();
        run.peer.write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            reply: Reply::Error(refused),
            ..
        })) = run.peer.read.next_frame().await.unwrap()
        else {
            panic!("the old ask was answered again");
        };
        assert_eq!(
            refused.message,
            "The agent does not ask this any more, or it is being answered in its terminal."
        );
        run.stop().await;
    })
    .await
    .expect("answer deadline");
}

/// Claude Code says its state as an event, every CLI may declare it to its
/// terminal: either puts right an end that never arrived.
#[tokio::test]
async fn the_state_a_cli_tells_of_puts_right_a_missed_end() {
    timeout(Duration::from_secs(30), async {
        let mut run = Connected::start(AgentProvider::ClaudeCode).await;
        run.code.report("claude-code", &said("TurnStart")).await;
        run.becomes(AgentStatus::Running).await;
        let mut state = said("State");
        state["state"] = json!("idle");
        run.code.report("claude-code", &state).await;
        run.becomes(AgentStatus::Idle).await;

        run.code.report("claude-code", &said("TurnStart")).await;
        run.becomes(AgentStatus::Running).await;
        run.declares(AgentProvider::ClaudeCode, "done");
        run.becomes(AgentStatus::Idle).await;
        run.stop().await;
    })
    .await
    .expect("declared state deadline");
}

#[tokio::test]
async fn agent_wait_returns_on_a_question_and_not_between_two_turns_that_follow_at_once() {
    timeout(Duration::from_secs(40), async {
        let mut run = Connected::start(AgentProvider::Codex).await;
        let mut caller = run.caller().await;
        let wait = api::AgentWaitRequest {
            panels: vec!["connected-agent".into()],
            timeout_ms: 15_000,
        };
        run.code.report("codex", &said("TurnStart")).await;
        run.becomes(AgentStatus::Running).await;
        {
            let waiting = caller.call::<api::WaitForAgents>(&wait);
            tokio::pin!(waiting);
            assert!(
                timeout(Duration::from_millis(300), &mut waiting)
                    .await
                    .is_err()
            );
            run.code.report("codex", &said("Ask")).await;
            let reply = waiting.await;
            assert!(!reply.timed_out);
            assert_eq!(reply.agents[0].state, AgentStatus::AwaitingApproval);
        }
        run.code.report("codex", &said("AskEnd")).await;
        run.becomes(AgentStatus::Running).await;

        let waiting = caller.call::<api::WaitForAgents>(&wait);
        tokio::pin!(waiting);
        assert!(
            timeout(Duration::from_millis(300), &mut waiting)
                .await
                .is_err()
        );
        run.code.report("codex", &said("TurnEnd")).await;
        run.code.report("codex", &said("TurnStart")).await;
        assert!(
            timeout(Duration::from_secs(3), &mut waiting).await.is_err(),
            "the wait ended between two turns"
        );
        run.code.report("codex", &said("TurnEnd")).await;
        let reply = waiting.await;
        assert!(!reply.timed_out);
        assert_eq!(reply.agents[0].state, AgentStatus::Idle);
        run.stop().await;
    })
    .await
    .expect("agent wait deadline");
}
