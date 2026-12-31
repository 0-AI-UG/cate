use super::{DEADLINE, FIRST_TURN, PROFILE, RESUMED_TURN, installed_fixture};
use crate::{Peer, contracts, create_panels, launch, resume::reply};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod, agent_rpc, external_api::TerminalResource, terminal_rpc,
    trust_rpc::TrustChange,
};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "edits.rs"]
mod edits;
#[path = "interactive.rs"]
mod interactive;

/// The interactive Codex is two programs: a server that Cate's bridge starts,
/// and the screen in the terminal, which joins it over loopback.
const SESSION_SANDBOX: &str = r#"
(allow process-fork)
(allow file-ioctl (literal (param "tty")))
(allow file-read* file-write* (literal (param "tty")))
(allow network-bind network-inbound (local ip "localhost:*"))
(allow network-outbound (remote ip "localhost:*"))
"#;

// Cate's launcher runs it as the terminal's `codex`, the bridge as the server.
const WRAPPER: &str = r#"#!/bin/sh
set -eu
umask 077
if [ "${1-}" = app-server ]; then
  terminal=/dev/null
else
  terminal=$(/usr/bin/tty)
  case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
  set -- "$@" --no-alt-screen
fi
exec /usr/bin/sandbox-exec \
  -D "root=$CATE_FIXTURE_ROOT" \
  -D "endpoint=$CATE_FIXTURE_ENDPOINT" \
  -D "executable=$CATE_FIXTURE_EXECUTABLE" \
  -D "tty=$terminal" \
  -f "$CATE_FIXTURE_SANDBOX" "$CATE_FIXTURE_EXECUTABLE" \
  "$@"
"#;

fn profile(run: &Path, command: &Command, endpoint: std::net::SocketAddr) -> AgentLaunchProfile {
    let bin = run.join("fixture-bin");
    fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("codex");
    fs::write(&wrapper, WRAPPER).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o500)).unwrap();
    let sandbox = run.join("codex-session.sb");
    fs::write(&sandbox, [PROFILE, SESSION_SANDBOX].concat()).unwrap();
    let mut environment: BTreeMap<String, String> = command
        .get_envs()
        .filter_map(|(key, value)| Some((key.to_str()?.to_owned(), value?.to_str()?.to_owned())))
        .collect();
    // The person trusts the folder, so Codex asks nothing before its prompt.
    let workspace = serde_json::to_string(command.get_current_dir().unwrap()).unwrap();
    let config = Path::new(&environment["CODEX_HOME"]).join("config.toml");
    let mut config = OpenOptions::new().append(true).open(config).unwrap();
    writeln!(
        config,
        "\n[projects.{workspace}]\ntrust_level = \"trusted\""
    )
    .unwrap();
    environment.extend([
        ("SHELL".into(), "/bin/bash".into()),
        ("TERM".into(), "xterm-256color".into()),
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
            "CATE_FIXTURE_SANDBOX".into(),
            sandbox.to_str().unwrap().into(),
        ),
    ]);
    AgentLaunchProfile {
        executable: wrapper,
        environment,
    }
}

/// Runs the engine with this Codex, and its terminal with `prompt`.
struct Session {
    peer: Peer,
    owner: TerminalResource,
    stop: oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl Session {
    async fn start(config: &EngineConfig, profile: &AgentLaunchProfile, prompt: &str) -> Self {
        let (mut peer, epoch, stop, serving) = serve(config, profile).await;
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
        let mut request = launch(AgentProvider::Codex, session.clone());
        request.prompt = Some(prompt.into());
        let outcome = peer
            .call::<terminal_rpc::LaunchAgent>(&request)
            .await
            .outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("interactive Codex launch failed: {outcome:?}");
        };
        Self {
            peer,
            owner: TerminalResource { terminal, session },
            stop,
            serving,
        }
    }

    async fn stop(self) {
        drop(self.peer);
        self.stop.send(()).unwrap();
        self.serving.await.unwrap();
    }
}

async fn serve(
    config: &EngineConfig,
    profile: &AgentLaunchProfile,
) -> (
    Peer,
    cate_model::EpochId,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let mut runtime = config.start_local_terminals().await.unwrap();
    // Codex's launcher runs the bridge, which is a command of the CLI's.
    let cli = std::env::var_os("CATE_TEST_CLI").expect("injected Cate CLI artifact");
    runtime.use_cli(cli.into());
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile.clone())]))
        .unwrap();
    let trust = runtime.trust();
    let now = trust.current();
    if !now.trusted {
        let change = TrustChange {
            expected: now.cursor,
            trusted: true,
        };
        trust.change(change).await.unwrap();
    }
    drop(trust);
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(async move {
        let stopped = async {
            let _ = stopped.await;
        };
        runtime.serve(stopped).await.unwrap();
    });
    (Peer::open(config).await, epoch, stop, serving)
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
) -> agent_rpc::ConversationPage {
    let request = agent_rpc::ConversationRequest {
        terminal,
        older_than: None,
    };
    // Its thread is known once the bridge has said so.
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
    .unwrap_or_else(|_| panic!("authenticated Codex transcript was not visible: {last}"))
}

#[tokio::test]
#[ignore = "requires the pinned macOS Codex executable, Cate CLI, and native sandbox access"]
async fn installed_codex_continues_its_session_across_a_runtime_restart() {
    timeout(DEADLINE + Duration::from_secs(20), async {
        let (run, fixture, command) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let workspace = command.get_current_dir().unwrap();
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let profile = profile(&root, &command, fixture.address());
        let mut first = Session::start(&config, &profile, FIRST_TURN.prompt).await;
        let owner = first.owner.clone();
        interactive::turn(&mut first.peer, &owner, &fixture, &FIRST_TURN).await;
        let page = authenticated_conversation(&mut first.peer, owner.clone()).await;
        assert_eq!(page.terminal, owner);
        assert_eq!(page.provider, AgentProvider::Codex);
        assert_eq!(page.provider_session.len(), 36);
        interactive::input(&mut first.peer, &owner, 1, &[4]).await;
        let original = exited(&mut first.peer).await;
        assert_eq!(original.id, owner.session);
        first.stop().await;

        let (mut peer, _, stop, serving) = serve(&config, &profile).await;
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
        let owner = TerminalResource {
            terminal,
            session: recovered.id.clone(),
        };
        interactive::enqueue(&mut peer, &owner, RESUMED_TURN.prompt).await;
        interactive::turn(&mut peer, &owner, &fixture, &RESUMED_TURN).await;
        let continued = authenticated_conversation(&mut peer, owner.clone()).await;
        assert_eq!(continued.provider_session, page.provider_session);
        interactive::input(&mut peer, &owner, 1, &[4]).await;
        exited(&mut peer).await;
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap();
        println!("pinned Codex took both prompts from Cate and continued its thread across a fresh runtime epoch");
    })
    .await
    .expect("installed Codex session deadline");
}
