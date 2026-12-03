use super::{DEADLINE, FIRST_TURN, MAX_OUTPUT, PROFILE, RESUMED_TURN, Turn, installed_fixture};
use crate::{Peer, contracts, create_panels, launch, resume::reply};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_foundation::sha256_hex;
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod, agent_rpc, cli_rpc::CliChange, external_api::TerminalResource,
    terminal_rpc, trust_rpc::TrustChange,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "edits.rs"]
mod edits;
#[path = "interactive.rs"]
mod interactive;

const HOOK_SANDBOX: &str = r#"
(allow process-fork)
(allow process-exec (literal "/bin/bash" (param "bridge")))
(allow file-map-executable file-read* (literal "/bin/bash" (param "bridge")))
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;

fn diagnostics(root: &Path) -> String {
    let mut message = String::new();
    if let Ok(stderr) = fs::File::open(root.join("hook-stderr.log")) {
        let _ = stderr.take(8 * 1024).read_to_string(&mut message);
    }
    message
}

// The wrapper only launches the inspected binary. The real Codex process
// executes the configured Cate hook inside the same native PTY and sandbox.
const WRAPPER: &str = r#"#!/bin/sh
set -eu
umask 077
printf '%s' "$CATE_TOKEN" > "$CATE_FIXTURE_ROOT/caller-token"
exec 2> "$CATE_FIXTURE_ROOT/hook-stderr.log"
terminal=/dev/null
# Adapt the production resume arguments to the pinned CLI's noninteractive
# mode so the isolated Responses fixture can verify the follow-up turn.
if [ "$CATE_FIXTURE_INTERACTIVE" = 1 ]; then
  terminal=$(/usr/bin/tty)
  case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
  set -- --no-alt-screen -a never -- "$CATE_FIXTURE_PROMPT"
elif [ "${1-}" = resume ]; then
  test "$#" -eq 2
  set -- exec --json --skip-git-repo-check resume "$2" "$CATE_FIXTURE_RESUME_PROMPT"
else
  set -- exec --json --skip-git-repo-check -- "$CATE_FIXTURE_PROMPT"
fi
if [ "$CATE_FIXTURE_INTERACTIVE" = 0 ]; then
  exec > "$CATE_FIXTURE_ROOT/codex-events.jsonl"
fi
exec /usr/bin/sandbox-exec \
  -D "root=$CATE_FIXTURE_ROOT" \
  -D "endpoint=$CATE_FIXTURE_ENDPOINT" \
  -D "executable=$CATE_FIXTURE_EXECUTABLE" \
  -D "bridge=$CATE_FIXTURE_BRIDGE" \
  -D "tty=$terminal" \
  -D "socket=$CATE_SOCKET" \
  -f "$CATE_FIXTURE_SANDBOX" "$CATE_FIXTURE_EXECUTABLE" \
  "$@"
"#;

fn approve_hooks(home: &Path, workspace: &Path, bridge: &Path, interactive: bool) {
    let config = home.join("config.toml");
    let mut config = OpenOptions::new().append(true).open(config).unwrap();
    let workspace_key = serde_json::to_string(workspace).unwrap();
    let hook = workspace.join(".codex/hooks.json");
    let command = format!("CATE_HOOK_PROVIDER=codex '{}' agent-hook", bridge.display());
    // The pinned CLI hashes the canonical JSON of the normalized hook identity.
    writeln!(
        config,
        "\nhooks = true\n\n[projects.{workspace_key}]\ntrust_level = \"trusted\""
    )
    .unwrap();
    let session = [("session_start", 60)];
    let turn = [
        ("user_prompt_submit", 60),
        ("permission_request", 60),
        ("pre_tool_use", 60),
        ("post_tool_use", 60),
        ("stop", 60),
        ("interrupt", 3),
    ];
    for &(event, timeout) in session.iter().chain(turn.iter().filter(|_| interactive)) {
        let identity = json!({"event_name": event, "hooks": [{
            "async": false, "command": command, "timeout": timeout, "type": "command"
        }]});
        let hash = sha256_hex(&serde_json::to_vec(&identity).unwrap());
        let key = serde_json::to_string(&format!("{}:{event}:0:0", hook.display())).unwrap();
        writeln!(
            config,
            "\n[hooks.state.{key}]\ntrusted_hash = \"sha256:{hash}\""
        )
        .unwrap();
    }
}

fn profile(
    run: &Path,
    command: &Command,
    endpoint: std::net::SocketAddr,
    interactive: bool,
) -> AgentLaunchProfile {
    let bridge = run.join("cate");
    let source =
        PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected Cate CLI artifact"));
    assert!(source.is_absolute());
    fs::copy(source, &bridge).unwrap();
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o500)).unwrap();
    let bin = run.join("fixture-bin");
    fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("codex");
    fs::write(&wrapper, WRAPPER).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o500)).unwrap();
    let sandbox = run.join("codex-hook.sb");
    fs::write(
        &sandbox,
        [
            PROFILE,
            HOOK_SANDBOX,
            "(allow file-ioctl (literal (param \"tty\")))\n",
        ]
        .concat(),
    )
    .unwrap();
    let mut environment: BTreeMap<String, String> = command
        .get_envs()
        .filter_map(|(key, value)| Some((key.to_str()?.to_owned(), value?.to_str()?.to_owned())))
        .collect();
    let workspace = command.get_current_dir().unwrap();
    approve_hooks(
        Path::new(&environment["CODEX_HOME"]),
        workspace,
        &bridge,
        interactive,
    );
    environment.extend([
        ("SHELL".into(), "/bin/bash".into()),
        ("TERM".into(), "xterm-256color".into()),
        (
            "CATE_FIXTURE_INTERACTIVE".into(),
            u8::from(interactive).to_string(),
        ),
        ("CATE_FIXTURE_ROOT".into(), run.to_str().unwrap().into()),
        (
            "CATE_FIXTURE_ENDPOINT".into(),
            format!("localhost:{}", endpoint.port()),
        ),
        (
            "CATE_FIXTURE_EXECUTABLE".into(),
            command.get_program().to_str().unwrap().into(),
        ),
        (
            "CATE_FIXTURE_BRIDGE".into(),
            bridge.to_str().unwrap().into(),
        ),
        (
            "CATE_FIXTURE_SANDBOX".into(),
            sandbox.to_str().unwrap().into(),
        ),
        ("CATE_FIXTURE_PROMPT".into(), FIRST_TURN.prompt.into()),
        (
            "CATE_FIXTURE_RESUME_PROMPT".into(),
            RESUMED_TURN.prompt.into(),
        ),
    ]);
    AgentLaunchProfile {
        executable: wrapper,
        environment,
        hook_bridge: Some(bridge),
    }
}

async fn reject_unrelated_hook(root: &Path, socket: &Path) {
    let token_path = root.join("caller-token");
    let token = fs::read_to_string(&token_path).unwrap();
    fs::remove_file(token_path).unwrap();
    let mut hook = tokio::process::Command::new(root.join("cate"))
        .arg("agent-hook")
        .env_clear()
        .env("CATE_SOCKET", socket)
        .env("CATE_TOKEN", token)
        .env("CATE_AGENT_PROVIDER", "codex")
        .env("CATE_HOOK_PROVIDER", "codex")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    hook.stdin
        .take()
        .unwrap()
        .write_all(br#"{"hook_event_name":"SessionStart","session_id":"unrelated"}"#)
        .await
        .unwrap();
    let output = hook.wait_with_output().await.unwrap();
    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "cate: API request rejected (Unauthorized)"
    );
}

async fn verify_codex_turn(root: &Path, session: &str, turn: &Turn) {
    timeout(Duration::from_secs(5), async {
        loop {
            let mut output = String::new();
            fs::File::open(root.join("codex-events.jsonl"))
                .unwrap()
                .take(MAX_OUTPUT + 1)
                .read_to_string(&mut output)
                .unwrap();
            assert!(output.len() as u64 <= MAX_OUTPUT);
            if let Some((lines, _)) = output.rsplit_once('\n') {
                let events: Vec<Value> = lines
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                if events.iter().any(|event| event["type"] == "turn.completed") {
                    assert!(events.iter().any(|event| {
                        event["type"] == "thread.started" && event["thread_id"] == session
                    }));
                    assert!(events.iter().any(|event| {
                        event["type"] == "item.completed"
                            && event["item"]["type"] == "agent_message"
                            && event["item"]["text"] == turn.reply
                    }));
                    break;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("real Codex turn did not complete\n{}", diagnostics(root)));
}

async fn exited(peer: &mut Peer) -> terminal_rpc::SessionInfo {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<terminal_rpc::Sessions>(peer, &()).await {
                Reply::Ok(value) => {
                    let mut catalog = terminal_rpc::Sessions::decode_output(value).unwrap();
                    assert_eq!(catalog.sessions.len(), 1);
                    let session = catalog.sessions.pop().unwrap();
                    if session.state == terminal_rpc::SessionState::Exited {
                        assert!(
                            session.can_resume_agent,
                            "the authenticated Codex exit was not resumable"
                        );
                        return session;
                    }
                }
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                response => panic!("installed Codex terminal request failed: {response:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("installed Codex PTY exit deadline")
}

async fn authenticated_conversation(
    peer: &mut Peer,
    terminal: TerminalResource,
    root: &Path,
) -> agent_rpc::ConversationPage {
    let request = agent_rpc::ConversationRequest {
        terminal,
        older_than: None,
    };
    // Codex rollouts only become visible after a provider hook reports its
    // path through an authenticated caller on the exact terminal session.
    let mut last = String::new();
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::Conversation>(peer, &request).await {
                Reply::Ok(value) => {
                    break agent_rpc::Conversation::decode_output(value).unwrap();
                }
                Reply::Error(error)
                    if matches!(
                        error.code,
                        RpcErrorCode::Conflict
                            | RpcErrorCode::ResourceExhausted
                            | RpcErrorCode::Gone
                    ) =>
                {
                    last = format!("{error:?}");
                }
                response => panic!("installed Codex conversation request failed: {response:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "authenticated Codex transcript was not visible: {last}\n{}",
            diagnostics(root)
        )
    })
}

#[tokio::test]
#[ignore = "requires the pinned macOS Codex executable, Cate CLI, and native sandbox access"]
async fn installed_codex_authenticates_its_native_session_hook() {
    timeout(DEADLINE + Duration::from_secs(10), async {
        let (run, fixture, command) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let workspace = command.get_current_dir().unwrap();
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let profiles = BTreeMap::from([(
            AgentProvider::Codex,
            profile(&root, &command, fixture.address(), false),
        )]);
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(profiles.clone()).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        let codex = contracts()
            .into_iter()
            .find(|contract| contract.provider == AgentProvider::Codex)
            .unwrap();
        create_panels(&mut peer, epoch, &[codex]).await;
        let session = peer
            .call::<terminal_rpc::Sessions>(&())
            .await
            .sessions
            .remove(0)
            .id;
        let request = launch(AgentProvider::Codex, session.clone());
        let outcome = peer
            .call::<terminal_rpc::LaunchAgent>(&request)
            .await
            .outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("installed Codex launch failed: {outcome:?}");
        };
        let terminal = TerminalResource { terminal, session };
        // Only the reviewed SessionStart hook can move the launched Codex
        // terminal from Unknown to Idle before the Responses turn completes.
        let started = agent_rpc::ActivityEntry {
            session: terminal.session.clone(),
            terminal: terminal.terminal,
            provider: AgentProvider::Codex,
            status: AgentStatus::Idle,
        };
        timeout(Duration::from_secs(5), async {
            loop {
                if peer
                    .call::<agent_rpc::Activity>(&())
                    .await
                    .entries
                    .contains(&started)
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Codex did not authenticate its SessionStart hook\n{}",
                diagnostics(&root)
            )
        });
        // Allow the unrelated process to negotiate the general caller API so
        // the rejection proves that hook dispatch also checks native ownership.
        let cli = trust.cli_snapshot().await.unwrap();
        let mut policy = cli.policy;
        policy.enabled = true;
        trust
            .change_cli_policy(CliChange {
                expected: cli.cursor,
                policy,
            })
            .await
            .unwrap();
        reject_unrelated_hook(&root, &config.runtime.socket()).await;
        let page = authenticated_conversation(&mut peer, terminal.clone(), &root).await;
        assert_eq!(page.terminal, terminal);
        assert_eq!(page.provider, AgentProvider::Codex);
        assert_eq!(page.provider_session.len(), 36);
        let response = fixture
            .serve_once(&FIRST_TURN)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "installed Codex fixture response failed: {error}\n{}",
                    diagnostics(&root)
                );
            });
        assert!(
            response,
            "installed Codex made an unexpected fixture request"
        );
        verify_codex_turn(&root, &page.provider_session, &FIRST_TURN).await;
        println!("pinned Codex SessionStart hook authenticated to its owned terminal");
        let original = exited(&mut peer).await;
        assert_eq!(original.id, terminal.session);
        assert_eq!(original.terminal, Some(terminal.terminal));
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let recovered = exited(&mut peer).await;
        assert_ne!(recovered.id.epoch, original.id.epoch);
        assert_eq!(recovered.id.panel, original.id.panel);
        let source = peer
            .call::<terminal_rpc::List>(&())
            .await
            .terminals
            .into_iter()
            .find(|entry| Some(entry.cursor.terminal) == recovered.terminal)
            .unwrap()
            .cursor;
        let request = terminal_rpc::ResumeAgentRequest {
            session: recovered.id.clone(),
            operation: 1,
            source,
        };
        let resumed = peer.call::<terminal_rpc::ResumeAgent>(&request).await;
        assert!(resumed.matches(&request));
        let terminal_rpc::LaunchOutcome::Started { terminal } = resumed.outcome else {
            panic!("installed Codex production resume failed: {resumed:?}");
        };
        assert_ne!(Some(terminal), recovered.terminal);
        assert_eq!(peer.call::<terminal_rpc::ResumeAgent>(&request).await, resumed);
        let resumed_terminal = TerminalResource { terminal, session: recovered.id.clone() };
        let continued = authenticated_conversation(&mut peer, resumed_terminal.clone(), &root).await;
        assert_eq!(continued.terminal, resumed_terminal);
        assert_eq!(continued.provider, AgentProvider::Codex);
        assert_eq!(continued.provider_session, page.provider_session);
        let response = fixture
            .serve_once(&RESUMED_TURN)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "installed Codex resumed response failed: {error}\n{}",
                    diagnostics(&root)
                );
            });
        assert!(response, "installed Codex resume request omitted its verified prior exchange");
        verify_codex_turn(&root, &page.provider_session, &RESUMED_TURN).await;
        let completed = exited(&mut peer).await;
        assert_eq!(completed.terminal, Some(terminal));
        assert_eq!(completed.id, recovered.id);
        println!("pinned Codex resumed the authenticated thread across a fresh runtime epoch with its prior model context");
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("installed Codex authenticated hook deadline");
    if std::env::var("CATE_TEST_CODEX_RELEASE").as_deref() == Ok("0.155.0") {
        interactive::verify_interrupt().await;
    }
}
