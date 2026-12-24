//! Undo of a closed agent terminal and a restart of the runtime, for each provider with a CLI that records
//! how it was started. No real agent, account or session takes part.
use super::*;
use std::process::Command;

const LEAF: &str = "last-entry";

/// `starts` gets a line per start: its folder, then its arguments. A started
/// agent reports `start.json`, then `turn.json` and, unless it is closed in
/// its turn, `end.json`. `typed` gets every byte a resumed agent receives.
const AGENT: &str = r#"#!/bin/sh
set -eu
# The runtime asks Codex about its hooks this way.
if [ "${1-}" = app-server ]; then exit 0; fi
cd "$PWD"
{ pwd -P; for arg in "$@"; do printf '%s\n' "$arg"; done; echo --; } >> "$CATE_FIXTURE/starts"
report() {
    if [ -f "$CATE_FIXTURE/$1.json" ]; then
        "$CATE_FIXTURE_CLI" agent-hook < "$CATE_FIXTURE/$1.json"
    fi
}
export CATE_HOOK_PROVIDER="$CATE_AGENT_PROVIDER"
if [ $# = 0 ]; then
    report start
    report turn
    report end
    : > "$CATE_FIXTURE/ready"
    while :; do /bin/sleep 0.05; done
fi
/bin/stty raw -echo
/bin/cat >> "$CATE_FIXTURE/typed" < /dev/tty &
while [ ! -f "$CATE_FIXTURE/quit" ]; do /bin/sleep 0.05; done
kill $!
"#;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Closed {
    Idle,
    InItsTurn,
}

#[tokio::test]
async fn undo_continues_the_session_of_a_closed_claude_code() {
    check(AgentProvider::ClaudeCode).await;
}

#[tokio::test]
async fn undo_continues_the_session_of_a_closed_pi() {
    check(AgentProvider::Pi).await;
}

#[tokio::test]
async fn undo_continues_the_session_of_a_closed_opencode() {
    check(AgentProvider::OpenCode).await;
}

#[tokio::test]
async fn undo_continues_the_session_of_a_closed_codex() {
    check(AgentProvider::Codex).await;
}

async fn check(provider: AgentProvider) {
    for closed in [Closed::Idle, Closed::InItsTurn] {
        timeout(Duration::from_secs(30), undo_twice(provider, closed))
            .await
            .unwrap_or_else(|_| panic!("{provider:?} closed {closed:?}: deadline"));
    }
}

fn session_id(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::OpenCode => "ses_fixture123",
        _ => "341e6a85-2dd3-4f97-a0d8-8471ad223648",
    }
}

/// The session in the agent's own store, where it is by default, and the
/// arguments that continue the session.
fn store(provider: AgentProvider, root: &Path, workspace: &Path) -> (PathBuf, [String; 2]) {
    let session = session_id(provider);
    match provider {
        AgentProvider::ClaudeCode => {
            let bucket = workspace
                .to_str()
                .unwrap()
                .replace(|character: char| !character.is_ascii_alphanumeric(), "-");
            let home = root.join(".claude");
            let file = home.join(format!("projects/{bucket}/{session}.jsonl"));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let user = serde_json::json!({
                "type": "user", "sessionId": session, "cwd": workspace,
                "uuid": "125a7d46-4cc0-4d64-a0d8-e341d229ac29", "parentUuid": null,
                "message": {"role": "user", "content": "Keep the first prompt."}
            });
            fs::write(&file, format!("{user}\n")).unwrap();
            let args = ["--resume".into(), session.into()];
            (file, args)
        }
        AgentProvider::Pi => {
            let home = root.join(".pi/agent");
            let file = home.join(format!("sessions/project/date_{session}.jsonl"));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let header = serde_json::json!({
                "type": "session", "version": 3, "id": session, "cwd": workspace
            });
            let entry = serde_json::json!({
                "type": "message", "id": LEAF, "parentId": null,
                "message": {"role": "user", "content": "Keep the first prompt."}
            });
            fs::write(&file, format!("{header}\n{entry}\n")).unwrap();
            let args = ["--session".into(), file.to_str().unwrap().into()];
            (file, args)
        }
        AgentProvider::OpenCode => {
            let file = root.join(".local/share/opencode/opencode.db");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let db = rusqlite::Connection::open(&file).unwrap();
            db.execute_batch(
                "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, parent_id TEXT, time_created INTEGER, title TEXT);
                 CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO session VALUES (?1, ?2, NULL, 100, 'Fixture')",
                [session, workspace.to_str().unwrap()],
            )
            .unwrap();
            let args = ["--session".into(), session.into()];
            (file, args)
        }
        AgentProvider::Codex => {
            let home = root.join(".codex");
            let file = home.join(format!("sessions/rollout-cate-{session}.jsonl"));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let header = serde_json::json!({
                "type": "session_meta", "payload": {"id": session, "cwd": workspace}
            });
            fs::write(&file, format!("{header}\n")).unwrap();
            let args = ["resume".into(), session.into()];
            (file, args)
        }
    }
}

/// The hook reports of one turn, in the provider's own form.
fn hooks(provider: AgentProvider, workspace: &Path, file: &Path) -> [serde_json::Value; 3] {
    let session = session_id(provider);
    match provider {
        AgentProvider::ClaudeCode => ["SessionStart", "UserPromptSubmit", "Stop"].map(|kind| {
            serde_json::json!({
                "hook_event_name": kind, "session_id": session,
                "cwd": workspace, "transcript_path": file
            })
        }),
        AgentProvider::Pi => {
            let report = |kind| {
                serde_json::json!({
                    "type": kind, "sessionId": session, "cwd": workspace,
                    "transcriptPath": file, "turnId": "fixture-turn"
                })
            };
            let mut end = report("agent_settled");
            end["leafId"] = LEAF.into();
            [report("session_start"), report("before_agent_start"), end]
        }
        AgentProvider::OpenCode => {
            let report =
                |kind| serde_json::json!({"type": kind, "sessionID": session, "cwd": workspace});
            let status = |now| {
                let mut report = report("session.status");
                report["status"]["type"] = now;
                report
            };
            [
                report("session.created"),
                status("busy".into()),
                status("idle".into()),
            ]
        }
        AgentProvider::Codex => ["SessionStart", "UserPromptSubmit", "Stop"].map(|kind| {
            serde_json::json!({
                "hook_event_name": kind, "source": "startup", "session_id": session,
                "turn_id": "fixture-turn", "cwd": workspace, "transcript_path": file
            })
        }),
    }
}

/// A folder with the agent, its store and what it reports.
struct Prepared {
    root: PathBuf,
    workspace: PathBuf,
    file: PathBuf,
    resume: [String; 2],
    profile: AgentLaunchProfile,
}

fn prepare(fixture: &TestRun, provider: AgentProvider, closed: Closed) -> Prepared {
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    fs::create_dir(&workspace).unwrap();
    let (file, resume) = store(provider, &root, &workspace);
    let cli = std::env::var("CATE_TEST_CLI").expect("injected CLI artifact");
    for (name, hook) in ["start", "turn", "end"]
        .into_iter()
        .zip(hooks(provider, &workspace, &file))
    {
        if name != "end" || closed == Closed::Idle {
            fs::write(root.join(format!("{name}.json")), hook.to_string()).unwrap();
        }
    }
    let executable = root.join(provider.definition().executable);
    fs::write(&executable, AGENT).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        Command::new("/bin/sh")
            .arg("-n")
            .arg(&executable)
            .status()
            .unwrap()
            .success()
    );
    let profile = AgentLaunchProfile {
        executable,
        hook_bridge: Some(PathBuf::from(&cli)),
        environment: BTreeMap::from([
            ("HOME".into(), root.to_str().unwrap().into()),
            ("CATE_FIXTURE".into(), root.to_str().unwrap().into()),
            ("CATE_FIXTURE_CLI".into(), cli),
        ]),
    };
    Prepared {
        root,
        workspace,
        file,
        resume,
        profile,
    }
}

async fn undo_twice(provider: AgentProvider, closed: Closed) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let Prepared {
        root,
        workspace,
        file,
        resume,
        profile,
    } = prepare(&fixture, provider, closed);

    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let trust = runtime.trust();
    let expected = trust.current().cursor;
    let change = TrustChange {
        expected,
        trusted: true,
    };
    trust.change(change).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contract = contracts()
        .into_iter()
        .find(|contract| contract.provider == provider)
        .unwrap();
    let epoch = snapshot(&mut peer).await.epoch;
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    // Waits for the agent's turn, or was typed, when the panel closes.
    let mut request = launch(provider, session.clone());
    request.prompt = Some("Only once.".into());
    let launched = peer.call::<rpc::LaunchAgent>(&request).await;
    assert!(
        matches!(launched.outcome, rpc::LaunchOutcome::Started { .. }),
        "{launched:?}"
    );
    wait_file(&root.join("ready")).await;
    if closed == Closed::InItsTurn && provider == AgentProvider::Pi {
        // Pi writes on during its turn.
        use std::io::Write;
        let entry = serde_json::json!({
            "type": "message", "id": "newer", "parentId": LEAF,
            "message": {"role": "assistant", "content": "Working."}
        });
        let mut file = fs::File::options().append(true).open(&file).unwrap();
        writeln!(file, "{entry}").unwrap();
    }

    // The second round closes an agent that did nothing since it was resumed.
    let starts = root.join("starts");
    let first = format!("{}\n--\n", workspace.display());
    let resumed = format!(
        "{}\n{}\n{}\n--\n",
        workspace.display(),
        resume[0],
        resume[1]
    );
    for round in 1..=2 {
        let open = snapshot(&mut peer).await;
        let remove = Operation::RemovePanel {
            id: session.panel.clone(),
        };
        apply(&mut peer, round * 2, Some(&session.panel), remove).await;
        let now = snapshot(&mut peer).await;
        let undo = Operation::CompareStatelessClosure {
            closure: Box::new(open.document.stateless_closure(&now.document).unwrap()),
            reopen: true,
        };
        apply(&mut peer, round * 2 + 1, None, undo).await;
        let row = wait_settled(&mut peer).await;
        assert_eq!(
            row.state,
            rpc::SessionState::Running,
            "{provider:?} closed {closed:?}, round {round}"
        );
        let expected = first.clone() + &resumed.repeat(round as usize);
        timeout(WAIT, async {
            while fs::read_to_string(&starts).unwrap().len() < expected.len() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the resumed agent starts");
        assert_eq!(fs::read_to_string(&starts).unwrap(), expected);
        // Longer than the runtime waits before it types a queued prompt.
        sleep(Duration::from_millis(3500)).await;
        assert_eq!(fs::read(root.join("typed")).unwrap(), b"");
    }
    drop((peer, trust));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

/// The returned terminal once the runtime has resumed its agent or given up.
async fn wait_settled(peer: &mut Peer) -> rpc::SessionInfo {
    timeout(WAIT, async {
        loop {
            let row = retry_capacity::<rpc::Sessions>(peer, &())
                .await
                .sessions
                .remove(0);
            if row.state != rpc::SessionState::Starting {
                return row;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the returned terminal settles")
}

#[tokio::test]
async fn a_restarted_runtime_continues_the_session_of_claude_code() {
    check_restart(AgentProvider::ClaudeCode).await;
}

#[tokio::test]
async fn a_restarted_runtime_continues_the_session_of_codex() {
    check_restart(AgentProvider::Codex).await;
}

#[tokio::test]
async fn a_restarted_runtime_continues_the_session_of_opencode() {
    check_restart(AgentProvider::OpenCode).await;
}

#[tokio::test]
async fn a_restarted_runtime_continues_the_session_of_pi() {
    check_restart(AgentProvider::Pi).await;
}

async fn check_restart(provider: AgentProvider) {
    for stopped in [Closed::Idle, Closed::InItsTurn] {
        timeout(Duration::from_secs(60), restart(provider, stopped))
            .await
            .unwrap_or_else(|_| panic!("{provider:?} stopped {stopped:?}: deadline"));
    }
}

/// The agent runs when the runtime stops, continues in the next runtime and
/// in the one after it, and not once it ended by itself.
async fn restart(provider: AgentProvider, stopped: Closed) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let prepared = prepare(&fixture, provider, stopped);
    let (root, workspace) = (&prepared.root, &prepared.workspace);
    let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
    let starts = || fs::read_to_string(root.join("starts")).unwrap_or_default();
    let mut expected = format!("{}\n--\n", workspace.display());
    let resumed = format!(
        "{}\n{}\n{}\n--\n",
        workspace.display(),
        prepared.resume[0],
        prepared.resume[1]
    );
    for run in 0..4 {
        let shell = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: Vec::new(),
            }),
            fallbacks: Vec::new(),
            home: root.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(provider, prepared.profile.clone())]))
            .unwrap();
        runtime.continue_terminals();
        let trust = runtime.trust();
        if run == 0 {
            let expected = trust.current().cursor;
            let change = TrustChange {
                expected,
                trusted: true,
            };
            trust.change(change).await.unwrap();
        }
        let (stop, stopping) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = Peer::open(&config).await;
        if run == 0 {
            let contract = contracts()
                .into_iter()
                .find(|contract| contract.provider == provider)
                .unwrap();
            let epoch = snapshot(&mut peer).await.epoch;
            create_panels(&mut peer, epoch, &[contract]).await;
            let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
            let launched = peer
                .call::<rpc::LaunchAgent>(&launch(provider, session))
                .await;
            assert!(
                matches!(launched.outcome, rpc::LaunchOutcome::Started { .. }),
                "{launched:?}"
            );
            wait_file(&root.join("ready")).await;
            // The runtime writes down the session a moment after the hook.
            sleep(Duration::from_millis(500)).await;
        } else if run < 3 {
            let row = wait_settled(&mut peer).await;
            assert_eq!(
                row.state,
                rpc::SessionState::Running,
                "{provider:?} stopped {stopped:?}, run {run}"
            );
            expected += &resumed;
            timeout(WAIT, async {
                while starts().len() < expected.len() {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the agent continues");
        } else {
            // The agent of the last run had ended, so its terminal is empty.
            let row = wait_settled(&mut peer).await;
            assert_eq!(row.state, rpc::SessionState::Idle, "{provider:?}");
        }
        assert_eq!(starts(), expected, "{provider:?} stopped {stopped:?}");
        if run == 2 {
            let row = retry_capacity::<rpc::Sessions>(&mut peer, &())
                .await
                .sessions
                .remove(0);
            fs::write(root.join("quit"), []).unwrap();
            // A shell follows the agent that ended.
            timeout(WAIT, async {
                loop {
                    let now = retry_capacity::<rpc::Sessions>(&mut peer, &())
                        .await
                        .sessions
                        .remove(0);
                    if now.state == rpc::SessionState::Running && now.terminal != row.terminal {
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("a shell follows the agent");
        }
        drop((peer, trust));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }
}

/// The runtime writes the session down while the agent runs, and forgets it
/// when the person stops the agent.
#[tokio::test]
async fn an_agent_the_person_stopped_has_no_session_to_continue() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let provider = AgentProvider::ClaudeCode;
        let prepared = prepare(&fixture, provider, Closed::Idle);
        let config = EngineConfig::new(&prepared.workspace, &prepared.root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(provider, prepared.profile)]))
            .unwrap();
        let trust = runtime.trust();
        let expected = trust.current().cursor;
        let change = TrustChange {
            expected,
            trusted: true,
        };
        trust.change(change).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        let contract = contracts()
            .into_iter()
            .find(|contract| contract.provider == provider)
            .unwrap();
        let epoch = snapshot(&mut peer).await.epoch;
        create_panels(&mut peer, epoch, &[contract]).await;
        let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
        peer.call::<rpc::LaunchAgent>(&launch(provider, session.clone()))
            .await;
        let store = config.runtime.directory().join("claude-resume.json");
        let kept = || -> usize {
            let state: serde_json::Value =
                serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
            state["entries"].as_array().unwrap().len()
        };
        wait_file(&store).await;
        assert_eq!(kept(), 1);
        let request = rpc::StopRequest {
            session,
            operation: 1,
            discard: true,
        };
        peer.call::<rpc::Stop>(&request).await;
        while kept() != 0 {
            sleep(Duration::from_millis(10)).await;
        }
        drop((peer, trust));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("stopped agent fixture deadline");
}

/// As the app runs it: the engine is a process of its own that is killed, and
/// the agent is only on the PATH of the login shell.
#[tokio::test]
async fn a_killed_engine_finds_its_agent_after_the_login_and_continues_it() {
    timeout(Duration::from_secs(60), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let provider = AgentProvider::ClaudeCode;
        let prepared = prepare(&fixture, provider, Closed::InItsTurn);
        let (root, workspace) = (&prepared.root, &prepared.workspace);
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let mut wrapper = String::from("#!/bin/sh\n");
        for (key, value) in &prepared.profile.environment {
            wrapper += &format!("export {key}='{value}'\n");
        }
        wrapper += &format!("exec '{}' \"$@\"\n", prepared.profile.executable.display());
        let agent = bin.join("claude");
        fs::write(&agent, wrapper).unwrap();
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.join(".profile"),
            format!("export PATH=\"{}:$PATH\"\n", bin.display()),
        )
        .unwrap();
        let serve = || {
            tokio::process::Command::new(
                std::env::var_os("CATE_TEST_ENGINE").expect("injected engine artifact"),
            )
            .env_clear()
            .arg("serve")
            .arg(workspace)
            .arg("--data-root")
            .arg(root.join("d"))
            .args(["--shell", "/bin/sh", "--shell-arg=-l", "--shell-home"])
            .arg(root)
            .args(["--shell-env=PATH=/usr/bin:/bin"])
            .args(["--login-environment-program", "/usr/bin/env"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
        };
        let starts = || fs::read_to_string(root.join("starts")).unwrap_or_default();

        // Claude Code writes its transcript a moment after its first hooks.
        let late = root.join("late-transcript");
        fs::rename(&prepared.file, &late).unwrap();
        let mut engine = serve();
        let mut peer = open_when_ready(&config).await;
        let trust = peer.call::<cate_protocol::trust_rpc::Snapshot>(&()).await;
        let changed = peer
            .call::<cate_protocol::trust_rpc::Change>(&TrustChange {
                expected: trust.cursor,
                trusted: true,
            })
            .await;
        assert!(changed.trusted);
        let contract = contracts()
            .into_iter()
            .find(|contract| contract.provider == provider)
            .unwrap();
        let epoch = snapshot(&mut peer).await.epoch;
        create_panels(&mut peer, epoch, &[contract]).await;
        while retry_capacity::<rpc::AgentProviders>(&mut peer, &())
            .await
            .is_empty()
        {
            sleep(Duration::from_millis(50)).await;
        }
        let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
        let launched =
            retry_capacity::<rpc::LaunchAgent>(&mut peer, &launch(provider, session)).await;
        assert!(
            matches!(launched.outcome, rpc::LaunchOutcome::Started { .. }),
            "{launched:?}"
        );
        wait_file(&root.join("ready")).await;
        let first = starts();
        fs::rename(&late, &prepared.file).unwrap();
        wait_file(&config.runtime.directory().join("claude-resume.json")).await;
        drop(peer);
        engine.kill().await.unwrap();

        let _engine = serve();
        let mut peer = open_when_ready(&config).await;
        let row = wait_settled(&mut peer).await;
        assert_eq!(row.state, rpc::SessionState::Running);
        while starts().len() <= first.len() {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(100)).await;
        assert_eq!(
            starts(),
            format!(
                "{first}{}\n{}\n{}\n--\n",
                workspace.display(),
                prepared.resume[0],
                prepared.resume[1]
            )
        );
    })
    .await
    .expect("killed engine fixture deadline");
}

async fn open_when_ready(config: &EngineConfig) -> Peer {
    while connect_local(&config.runtime.socket()).await.is_err() {
        sleep(Duration::from_millis(20)).await;
    }
    Peer::open(config).await
}
