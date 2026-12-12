//! Undo of a closed agent terminal, for each provider with a CLI that records
//! how it was started. No real agent, account or session takes part.
use super::*;
use std::process::Command;

const LEAF: &str = "last-entry";

/// `starts` gets a line per start: its folder, then its arguments. A started
/// agent reports `start.json`, then `turn.json` and, unless it is closed in
/// its turn, `end.json`. `typed` gets every byte a resumed agent receives.
const AGENT: &str = r#"#!/bin/sh
set -eu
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
exec /bin/cat >> "$CATE_FIXTURE/typed"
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

/// The agent's own store for the session, the variable that names it, and the
/// arguments that continue the session.
fn store(
    provider: AgentProvider,
    root: &Path,
    workspace: &Path,
) -> (PathBuf, (&'static str, PathBuf), [String; 2]) {
    let session = session_id(provider);
    match provider {
        AgentProvider::ClaudeCode => {
            let bucket = workspace
                .to_str()
                .unwrap()
                .replace(|character: char| !character.is_ascii_alphanumeric(), "-");
            let home = root.join("claude-home");
            let file = home.join(format!("projects/{bucket}/{session}.jsonl"));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let user = serde_json::json!({
                "type": "user", "sessionId": session, "cwd": workspace,
                "uuid": "125a7d46-4cc0-4d64-a0d8-e341d229ac29", "parentUuid": null,
                "message": {"role": "user", "content": "Keep the first prompt."}
            });
            fs::write(&file, format!("{user}\n")).unwrap();
            let args = ["--resume".into(), session.into()];
            (file, ("CLAUDE_CONFIG_DIR", home), args)
        }
        AgentProvider::Pi => {
            let home = root.join("pi-home");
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
            (file, ("PI_CODING_AGENT_DIR", home), args)
        }
        AgentProvider::OpenCode => {
            let file = root.join("opencode.db");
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
            (file.clone(), ("OPENCODE_DB", file), args)
        }
        AgentProvider::Codex => unreachable!("resume.rs covers Codex"),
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
        AgentProvider::Codex => unreachable!("resume.rs covers Codex"),
    }
}

async fn undo_twice(provider: AgentProvider, closed: Closed) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    fs::create_dir(&workspace).unwrap();
    let (file, (variable, home), resume) = store(provider, &root, &workspace);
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
            (variable.into(), home.to_str().unwrap().into()),
            ("HOME".into(), root.to_str().unwrap().into()),
            ("CATE_FIXTURE".into(), root.to_str().unwrap().into()),
            ("CATE_FIXTURE_CLI".into(), cli),
        ]),
    };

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
