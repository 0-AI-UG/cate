//! What must hold for a prompt that waits in the queue, whatever the CLI.

use super::*;
use serde_json::json;
use std::{io::Write as _, os::unix::fs::symlink};

/// Keeps everything typed into the terminal and posts the hooks it is given.
/// `%NAME%` becomes a shell named as the CLI, so the runtime takes this
/// process, and the one that runs `nested`, for that CLI's.
const AGENT: &str = r#"#!%NAME%
set -eu
fixture=$CATE_PROVIDER_FIXTURE
/bin/stty raw -echo
exec 3<&0
/bin/cat <&3 > "$fixture/input" &
: > "$fixture/ready"
index=0
while [ ! -f "$fixture/exit" ]; do
    if [ -f "$fixture/send-$index" ]; then
        /bin/sh "$fixture/send-$index"
        : > "$fixture/accepted-$index"
        index=$((index + 1))
    else
        /bin/sleep 0.01
    fi
done
"#;

/// A CLI's session, in the form both transcript stores name it by.
const SESSION: &str = "11111111-2222-4333-8444-555555555555";
const INNER: &str = "99999999-2222-4333-8444-555555555555";
const PROMPT: &str = "wait your turn";

fn payload(provider: AgentProvider, session: &str, turn: &str, at: usize) -> Value {
    use AgentProvider::*;
    match (provider, at) {
        (ClaudeCode | Codex, _) => {
            let name = ["SessionStart", "UserPromptSubmit", "Stop"][at];
            json!({"hook_event_name": name, "session_id": session, "turn_id": turn,
                "prompt": PROMPT})
        }
        (OpenCode, 0) => json!({"type": "session.created", "sessionID": session}),
        (OpenCode, _) => json!({"type": "session.status", "sessionID": session,
            "status": {"type": (["", "busy", "idle"][at])}}),
        (Pi, _) => {
            let name = ["session_tree", "before_agent_start", "agent_settled"][at];
            json!({"type": name, "sessionId": session, "turnId": turn,
                "messageType": "user", "prompt": PROMPT})
        }
    }
}

struct Cli {
    provider: AgentProvider,
    root: PathBuf,
    /// The command its hook settings name, if it has any.
    command: Option<String>,
    /// Sends the runtime has run.
    sent: usize,
    transcript: Option<PathBuf>,
}

impl Cli {
    /// The shell command that posts `payloads`, one after another.
    fn posts(&self, payloads: &[Value]) -> String {
        let hook = match &self.command {
            Some(command) => {
                let path = self.root.join("command");
                fs::write(&path, command).unwrap();
                format!("/bin/sh '{}'", path.display())
            }
            None => {
                "CATE_HOOK_PROVIDER=\"$CATE_AGENT_PROVIDER\" \"$CATE_PROVIDER_BRIDGE\" agent-hook"
                    .into()
            }
        };
        payloads
            .iter()
            .enumerate()
            .map(|(index, payload)| {
                let mut payload = payload.clone();
                if let Some(transcript) = &self.transcript {
                    payload["transcript_path"] = json!(transcript);
                    payload["cwd"] = json!(self.root.parent().unwrap().join("p"));
                }
                let path = self.root.join(format!("payload-{}-{index}", self.sent));
                fs::write(&path, payload.to_string()).unwrap();
                format!("{hook} < '{}'\n", path.display())
            })
            .collect()
    }

    /// Has the agent's process run `script`.
    async fn run(&mut self, script: String) {
        let staged = self.root.join("staged");
        fs::write(&staged, script).unwrap();
        fs::rename(staged, self.root.join(format!("send-{}", self.sent))).unwrap();
        wait_file(&self.root.join(format!("accepted-{}", self.sent))).await;
        self.sent += 1;
    }

    async fn post(&mut self, payload: Value) {
        let script = self.posts(&[payload]);
        self.run(script).await;
    }

    /// An agent CLI run by one of the agent's commands, which inherits its
    /// terminal.
    async fn post_from_inside(&mut self, payloads: &[Value]) {
        let script = self.root.join("nested.sh");
        fs::write(&script, format!("{}:\n", self.posts(payloads))).unwrap();
        let shell = self
            .root
            .join("shell")
            .join(self.provider.definition().executable);
        self.run(format!("'{}' '{}'\n", shell.display(), script.display()))
            .await;
    }

    fn typed(&self) -> Vec<u8> {
        fs::read(self.root.join("input")).unwrap_or_default()
    }

    /// Appends to the transcript its CLI writes.
    fn record(&self, record: Value) {
        let path = self.transcript.as_ref().expect("a CLI with a transcript");
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(file, "{record}").unwrap();
    }
}

async fn until(what: &str, met: impl Fn() -> bool) {
    timeout(WAIT, async {
        while !met() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("waited for {what}"));
}

async fn status(peer: &mut Peer, target: &TerminalResource) -> AgentStatus {
    let activity = peer.call::<agent_rpc::Activity>(&()).await;
    activity
        .entries
        .iter()
        .find(|entry| entry.session == target.session)
        .expect("the agent is listed")
        .status
}

async fn queued(peer: &mut Peer, target: &TerminalResource) -> Vec<agent_rpc::PromptState> {
    let queue = peer.call::<agent_rpc::TerminalPrompts>(target).await;
    queue.prompts.iter().map(|prompt| prompt.state).collect()
}

async fn enqueue(peer: &mut Peer, target: &TerminalResource, now: bool) {
    let queue = peer.call::<agent_rpc::TerminalPrompts>(target).await;
    peer.call::<agent_rpc::ChangeTerminalPrompt>(&agent_rpc::TerminalPromptChange {
        terminal: target.clone(),
        expected_revision: queue.revision,
        action: agent_rpc::PromptAction::Enqueue {
            text: PROMPT.into(),
            now,
        },
    })
    .await;
}

#[tokio::test]
async fn a_queued_prompt_waits_for_its_own_agents_turn_and_a_new_turn_is_not_interrupted_at_once() {
    timeout(Duration::from_secs(90), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("pinned CLI fixture"));
        let contracts = contracts();
        let profiles = contracts
            .iter()
            .map(|contract| {
                let profile = profile(&root, &bridge, contract);
                let shells = root.join(contract.provider.as_str()).join("shell");
                fs::create_dir(&shells).unwrap();
                let shell = shells.join(&contract.executable);
                symlink("/bin/dash", &shell).unwrap();
                let script = AGENT.replace("%NAME%", shell.to_str().unwrap());
                fs::write(&profile.executable, script).unwrap();
                (contract.provider, profile)
            })
            .collect();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        create_panels(&mut peer, epoch, &contracts).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;

        for contract in contracts {
            let provider = contract.provider;
            let provider_root = root.join(provider.as_str());
            let session = catalog
                .sessions
                .iter()
                .find(|row| row.id.panel == panel(provider))
                .unwrap()
                .id
                .clone();
            let launched = peer
                .call::<terminal_rpc::LaunchAgent>(&launch(provider, session.clone()))
                .await;
            let terminal_rpc::LaunchOutcome::Started { terminal } = launched.outcome else {
                panic!("{provider:?} did not launch: {:?}", launched.outcome);
            };
            let target = TerminalResource { session, terminal };
            wait_file(&provider_root.join("ready")).await;

            let command = contract.events[1].command.as_ref().map(|pointer| {
                let settings = fs::read(workspace.join(&contract.hook_path)).unwrap();
                let settings: Value = serde_json::from_slice(&settings).unwrap();
                settings
                    .pointer(pointer)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            });
            let transcript = match provider {
                AgentProvider::ClaudeCode => {
                    let folder = provider_root.join("home/.claude/projects/p");
                    fs::create_dir_all(&folder).unwrap();
                    let file = folder.join(format!("{SESSION}.jsonl"));
                    let first = json!({"type": "user", "sessionId": SESSION,
                        "message": {"role": "user", "content": "hello"}});
                    fs::write(&file, format!("{first}\n")).unwrap();
                    Some(file)
                }
                AgentProvider::Codex => {
                    let file = codex_transcript(&provider_root);
                    let first =
                        json!({"type": "session_meta", "payload": {"id": "fixture-session"}});
                    fs::write(&file, format!("{first}\n")).unwrap();
                    Some(file)
                }
                _ => None,
            };
            let session_name = match provider {
                AgentProvider::Codex => "fixture-session",
                _ => SESSION,
            };
            let mut cli = Cli {
                provider,
                root: provider_root.clone(),
                command,
                sent: 0,
                transcript,
            };
            let hook = |turn: &str, at| payload(provider, session_name, turn, at);
            cli.post(hook("first", 0)).await;
            cli.post(hook("first", 1)).await;
            enqueue(&mut peer, &target, false).await;

            // What the agent inside says is about neither this turn nor this
            // conversation.
            let inner = |at| payload(provider, INNER, "inner", at);
            cli.post_from_inside(&[inner(0), inner(1), inner(2)]).await;
            assert_eq!(
                status(&mut peer, &target).await,
                AgentStatus::Running,
                "{provider:?}"
            );
            assert_eq!(
                queued(&mut peer, &target).await,
                [agent_rpc::PromptState::Queued],
                "{provider:?}"
            );

            // Claude Code's and Codex's Stop is lost: their records end the
            // turn, and only the records of this turn. The others post from
            // inside the agent.
            match provider {
                AgentProvider::ClaudeCode => {
                    let done = |at: &str| {
                        json!({"type": "system", "subtype": "turn_duration",
                            "sessionId": SESSION, "timestamp": at})
                    };
                    cli.record(done("2000-01-01T00:00:00Z"));
                    sleep(Duration::from_millis(700)).await;
                    assert_eq!(status(&mut peer, &target).await, AgentStatus::Running);
                    cli.record(done(&jiff::Timestamp::now().to_string()));
                }
                AgentProvider::Codex => {
                    let done = |turn: &str| {
                        json!({"type": "event_msg",
                            "payload": {"type": "task_complete", "turn_id": turn}})
                    };
                    cli.record(done("another"));
                    sleep(Duration::from_millis(700)).await;
                    assert_eq!(status(&mut peer, &target).await, AgentStatus::Running);
                    cli.record(done("first"));
                }
                AgentProvider::OpenCode | AgentProvider::Pi => cli.post(hook("first", 2)).await,
            }
            let line = format!("{PROMPT}\r");
            until(&format!("{provider:?} to get the prompt"), || {
                String::from_utf8_lossy(&cli.typed()).contains(&line)
            })
            .await;

            // A turn Claude Code begins by itself is not the queued prompt's.
            if provider == AgentProvider::ClaudeCode {
                let mut automatic = hook("automatic", 1);
                automatic["prompt"] = json!("<task-notification>done</task-notification>");
                cli.post(automatic).await;
                assert_eq!(queued(&mut peer, &target).await.len(), 1);
                cli.post(hook("automatic", 2)).await;
            }

            let began = Instant::now();
            cli.post(hook("second", 1)).await;
            assert!(queued(&mut peer, &target).await.is_empty(), "{provider:?}");
            let before = cli.typed().len();
            enqueue(&mut peer, &target, true).await;
            until(&format!("{provider:?} to be interrupted"), || {
                cli.typed().len() > before
            })
            .await;
            assert!(
                began.elapsed() >= Duration::from_secs(1),
                "{provider:?} was interrupted as its turn began"
            );
            fs::write(provider_root.join("exit"), []).unwrap();
        }
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("queued replies deadline");
}
