use crate::{Peer, contracts, create_panels, launch, resume::reply};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_foundation::{sha256_hex, sha256_reader};
use cate_model::{AgentProvider, AgentStatus, EpochId};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod, agent_rpc, cli_rpc::CliChange,
    external_api::TerminalResource, terminal_rpc, trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "installed_pi/attachments.rs"]
mod attachments;
#[path = "installed_pi/edits.rs"]
mod edits;
#[path = "installed_pi/interrupt.rs"]
mod interrupt;
#[path = "installed_pi/model.rs"]
mod model;
#[path = "installed_pi/queue.rs"]
mod queue;
#[path = "installed_pi/reset.rs"]
mod reset;
#[path = "installed_pi/signed.rs"]
mod signed;

const PINS: &str = include_str!("../../../../fixtures/agents/installed-pi-macos-arm64.json");
const ENTRY: &str = "@earendil-works/pi-coding-agent/dist/bundle/cli.js";
const PROFILE: &str = r#"
(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow sysctl-read)
(allow process-info* (target self))
(allow process-fork)
(allow process-exec (literal (param "node") (param "bridge")))
(allow file-map-executable
    (literal (param "node") (param "bridge"))
    (subpath (param "modules")) (subpath "/System/Library") (subpath "/usr/lib"))
(allow file-read-metadata file-test-existence
    (path-ancestors (param "run")) (path-ancestors (param "node")) (path-ancestors (param "modules")))
(allow file-read*
    (literal (param "node") (param "bridge")) (subpath (param "run")) (subpath (param "modules"))
    (subpath "/System/Library") (subpath "/usr/lib")
    (literal "/dev/null" "/dev/random" "/dev/urandom" "/private/etc/localtime"))
(allow file-write* (subpath (param "run")) (literal "/dev/null"))
(allow file-ioctl (literal (param "tty")))
(allow network-outbound (remote tcp (param "endpoint")))
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;

// The wrapper enters the reviewed sandbox before executing the pinned Node
// binary. Pi discovers Cate's extension through its ordinary project loader.
const WRAPPER: &str = r#"#!/bin/sh
set -eu
umask 077
printf '%s' "$CATE_TOKEN" > "$CATE_PI_RUN/caller-token"
terminal=$(/usr/bin/tty)
case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
exec /usr/bin/sandbox-exec \
  -D "run=$CATE_PI_RUN" -D "node=$CATE_PI_NODE" -D "modules=$CATE_PI_MODULES" \
  -D "bridge=$CATE_PI_BRIDGE" -D "tty=$terminal" -D "socket=$CATE_SOCKET" \
  -D "endpoint=$CATE_PI_MODEL_ENDPOINT" \
  -f "$CATE_PI_RUN/pi.sb" "$CATE_PI_NODE" "$CATE_PI_MODULES/@earendil-works/pi-coding-agent/dist/bundle/cli.js" \
  --no-context-files --no-mcp "$@"
"#;

fn path_input(variable: &str) -> PathBuf {
    let input =
        PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("missing {variable}")));
    assert!(input.is_absolute(), "{variable} must be absolute");
    input.canonicalize().unwrap()
}

fn digest(path: &Path, limit: u64) -> (u64, String) {
    let file = File::open(path).unwrap();
    let metadata = file.metadata().unwrap();
    assert!(metadata.is_file() && metadata.len() <= limit, "{path:?}");
    let (length, hash) = sha256_reader(file.take(limit + 1)).unwrap();
    assert_eq!(length, metadata.len());
    (
        length,
        hash.iter().map(|byte| format!("{byte:02x}")).collect(),
    )
}

fn module_rows(root: &Path, directory: &Path, rows: &mut Vec<(String, String)>) {
    assert!(directory.strip_prefix(root).unwrap().components().count() < 32);
    for entry in fs::read_dir(directory).unwrap() {
        assert!(
            rows.len() < 25_000,
            "Pi fixture installation exceeds its entry limit"
        );
        let entry = entry.unwrap();
        let path = entry.path();
        let name = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(!name.contains(['\r', '\n', '\0']));
        let kind = entry.file_type().unwrap();
        let row = if kind.is_dir() {
            rows.push((name.clone(), format!("D {name}\n")));
            module_rows(root, &path, rows);
            continue;
        } else if kind.is_symlink() {
            let target = path.read_link().unwrap();
            let target = target.to_str().unwrap();
            assert!(!target.contains(['\r', '\n', '\0']));
            assert!(path.canonicalize().unwrap().starts_with(root));
            format!("L {name} {target}\n")
        } else {
            assert!(kind.is_file());
            let (length, hash) = digest(&path, 32 * 1024 * 1024);
            format!("F {name} {length} {hash}\n")
        };
        rows.push((name, row));
    }
}

fn verify_install(nodes: &Path, expected: &Value) {
    assert!(nodes.is_dir());
    let mut rows = Vec::new();
    module_rows(nodes, nodes, &mut rows);
    rows.sort_unstable_by(|first, second| first.0.cmp(&second.0));
    let contents: String = rows.into_iter().map(|(_, row)| row).collect();
    assert_eq!(
        sha256_hex(contents.as_bytes()),
        expected["node_modules_sha256"]
    );
}

fn confined_command(root: &Path, environment: &BTreeMap<String, String>, socket: &Path) -> Command {
    let mut sandbox = Command::new("/usr/bin/sandbox-exec");
    for (key, var) in [
        ("run", "CATE_PI_RUN"),
        ("node", "CATE_PI_NODE"),
        ("modules", "CATE_PI_MODULES"),
        ("bridge", "CATE_PI_BRIDGE"),
        ("endpoint", "CATE_PI_MODEL_ENDPOINT"),
    ] {
        sandbox.args(["-D", &format!("{key}={}", environment[var])]);
    }
    sandbox
        .env_clear()
        .envs(environment)
        .current_dir(root)
        .kill_on_drop(true)
        .args([
            "-D",
            "tty=/dev/null",
            "-D",
            &format!("socket={}", socket.display()),
        ])
        .arg("-f")
        .arg(root.join("pi.sb"))
        .arg(&environment["CATE_PI_NODE"]);
    sandbox
}

async fn verify_confinement(root: &Path, environment: &BTreeMap<String, String>, socket: &Path) {
    let outside = TestRun::new_in(Path::new("/tmp")).unwrap();
    let file = outside.root().join("outside");
    fs::write(&file, b"must not be visible").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let script = r#"
      const fs = require('node:fs'), net = require('node:net');
      try { fs.readFileSync(process.argv[1]); process.exit(10); }
      catch (error) { if (!['EPERM', 'EACCES'].includes(error.code)) process.exit(11); }
      const socket = net.connect(Number(process.argv[2]), '127.0.0.1');
      socket.on('connect', () => process.exit(12));
      socket.on('error', error => process.exit(['EPERM', 'EACCES'].includes(error.code) ? 0 : 13));
    "#;
    let outcome = timeout(
        Duration::from_secs(5),
        confined_command(root, environment, socket)
            .args(["-e", script])
            .arg(file)
            .arg(listener.local_addr().unwrap().port().to_string())
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(outcome.status.success(), "confinement failed: {outcome:?}");
}

async fn reject_unrelated_bridge(root: &Path, socket: &Path) {
    let token_file = root.join("caller-token");
    let token = fs::read_to_string(&token_file).unwrap();
    fs::remove_file(token_file).unwrap();
    let mut child = Command::new(root.join("cate"))
        .arg("agent-hook")
        .env_clear()
        .env("CATE_SOCKET", socket)
        .env("CATE_TOKEN", token)
        .env("CATE_AGENT_PROVIDER", "pi")
        .env("CATE_HOOK_PROVIDER", "pi")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"type":"session_start","sessionId":"unrelated"}"#)
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(
        !output.status.success(),
        "an unrelated caller authenticated as Pi"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "cate: API request rejected (Unauthorized)"
    );
}

async fn activity(peer: &mut Peer, expected: &agent_rpc::ActivityEntry) {
    timeout(Duration::from_secs(8), async {
        while !peer
            .call::<agent_rpc::Activity>(&())
            .await
            .entries
            .contains(expected)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Pi did not report {:?} for its owned terminal",
            expected.status
        )
    });
}

async fn terminal_input(
    peer: &mut Peer,
    epoch: EpochId,
    terminal: u64,
    sequence: u64,
    input: &str,
) {
    let bytes = format!("{input}\r").into_bytes();
    let accepted = u32::try_from(bytes.len()).unwrap();
    let command = terminal_rpc::TerminalCommand {
        epoch,
        sequence,
        terminal,
        action: terminal_rpc::TerminalAction::Input { bytes },
    };
    let ack = peer.call::<terminal_rpc::Control>(&command).await;
    assert!(ack.matches(&command));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input { accepted }
    );
}

async fn wait_for_exit(peer: &mut Peer, terminal: u64) {
    timeout(Duration::from_secs(8), async {
        loop {
            let exit = match reply::<terminal_rpc::List>(peer, &()).await {
                Reply::Ok(value) => terminal_rpc::List::decode_output(value)
                    .unwrap()
                    .terminals
                    .into_iter()
                    .find(|info| info.cursor.terminal == terminal)
                    .and_then(|info| info.exit),
                Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    ..
                }) => None,
                other => panic!("could not read Pi terminal exit: {other:?}"),
            };
            if let Some(exit) = exit {
                assert_eq!(exit.code, Some(0));
                assert_eq!(exit.signal, None);
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Pi did not exit its owned PTY");
}

async fn verify_model_turn(
    peer: &mut Peer,
    epoch: &EpochId,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
    turn: &model::Turn,
) -> String {
    let request = begin_model_turn(peer, epoch, started, model, turn).await;
    model::reply(request, turn).await;
    activity(peer, started).await;
    verify_transcript(peer, started, turn).await
}

async fn begin_model_turn(
    peer: &mut Peer,
    epoch: &EpochId,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
    turn: &model::Turn,
) -> tokio::net::TcpStream {
    terminal_input(peer, epoch.clone(), started.terminal, 1, turn.prompt).await;

    // Hold the real streaming reply until the authenticated turn-start hook is observed.
    let request = model.request(turn).await;
    let running = agent_rpc::ActivityEntry {
        status: AgentStatus::Running,
        ..started.clone()
    };
    activity(peer, &running).await;
    request
}

async fn verify_transcript(
    peer: &mut Peer,
    started: &agent_rpc::ActivityEntry,
    turn: &model::Turn,
) -> String {
    let terminal = TerminalResource {
        session: started.session.clone(),
        terminal: started.terminal,
    };
    let page = peer
        .call::<agent_rpc::Conversation>(&agent_rpc::ConversationRequest {
            terminal: terminal.clone(),
            older_than: None,
        })
        .await;
    assert_eq!(page.terminal, terminal);
    assert_eq!(page.provider, AgentProvider::Pi);
    assert_eq!(page.state, AgentStatus::Idle);
    assert!(!page.provider_session.is_empty());
    let messages = page
        .messages
        .iter()
        .map(|message| (message.role, message.text.as_str()));
    assert!(
        model::same_messages(messages, turn.transcript()),
        "Pi transcript did not contain the expected exchange"
    );
    page.provider_session
}

async fn prepare_profile(
    root: &Path,
    workspace: &Path,
    socket: &Path,
    model: &model::ModelFixture,
) -> AgentLaunchProfile {
    let release = std::env::var("CATE_TEST_PI_RELEASE").unwrap();
    let pins: Value = serde_json::from_str(PINS).unwrap();
    let pin = &pins[&release];
    assert!(pin.is_object(), "no Pi fixture pin for release {release}");
    let nodes = path_input("CATE_TEST_PI_INSTALL")
        .join("node_modules")
        .canonicalize()
        .unwrap();
    verify_install(&nodes, pin);

    let node = root.join("node");
    let node_source = path_input("CATE_TEST_PI_NODE");
    let node_license = node_source
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("LICENSE");
    assert_eq!(
        digest(&node_license, 256 * 1024).1,
        pin["node_license_sha256"]
    );
    fs::copy(node_source, &node).unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(
        digest(&node, 256 * 1024 * 1024).1,
        pin["node_executable_sha256"]
    );
    let bridge = root.join("cate");
    fs::copy(path_input("CATE_TEST_CLI"), &bridge).unwrap();
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o500)).unwrap();
    let home = root.join("home");
    let pi = home.join("pi");
    let temp = root.join("tmp");
    for directory in [&home, &pi, &temp] {
        fs::create_dir(directory).unwrap();
    }
    fs::write(
        pi.join("settings.json"),
        model::ModelFixture::settings().to_string(),
    )
    .unwrap();
    fs::write(pi.join("models.json"), model.models().to_string()).unwrap();
    fs::write(root.join("pi.sb"), PROFILE).unwrap();
    let mut environment: BTreeMap<String, String> = [
        ("CATE_PI_RUN", root),
        ("CATE_PI_NODE", &node),
        ("CATE_PI_MODULES", &nodes),
        ("CATE_PI_BRIDGE", &bridge),
        ("HOME", &home),
        ("PI_CODING_AGENT_DIR", &pi),
        ("TMPDIR", &temp),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value.to_str().unwrap().into()))
    .collect();
    environment.extend([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("TERM".into(), "xterm-256color".into()),
        ("PI_OFFLINE".into(), "1".into()),
        (
            "CATE_PI_MODEL_ENDPOINT".into(),
            format!("localhost:{}", model.address().port()),
        ),
    ]);
    for kind in ["CONFIG", "CACHE", "DATA", "STATE"] {
        let path = home.join(kind.to_ascii_lowercase());
        fs::create_dir(&path).unwrap();
        environment.insert(format!("XDG_{kind}_HOME"), path.to_str().unwrap().into());
    }
    verify_confinement(root, &environment, socket).await;
    let version = confined_command(root, &environment, socket)
        .arg(nodes.join(ENTRY))
        .arg("--version")
        .current_dir(workspace)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(version.status.success(), "{version:?}");
    assert_eq!(String::from_utf8(version.stdout).unwrap().trim(), release);
    let executable = root.join("pi");
    fs::write(&executable, WRAPPER).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o500)).unwrap();
    AgentLaunchProfile {
        executable,
        hook_bridge: Some(bridge),
        environment,
    }
}

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_authenticates_its_native_session_hook() {
    timeout(Duration::from_secs(60), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let pi = root.join("home/pi");
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let socket = config.runtime.socket();
        let model = model::ModelFixture::bind().await;
        let profile = prepare_profile(&root, &workspace, &socket, &model).await;
        let provider = AgentProvider::Pi;
        let contracts: Vec<_> = contracts()
            .into_iter()
            .filter(|item| item.provider == provider)
            .collect();
        let mut first: Option<(EpochId, String)> = None;
        for turn in [&model::FIRST, &model::AFTER_QUEUE] {
            let mut runtime = config.start_local_terminals().await.unwrap();
            runtime
                .configure_agent_launches(BTreeMap::from([(provider, profile.clone())]))
                .unwrap();
            let trust = runtime.trust();
            let epoch = runtime.endpoint().epoch().clone();
            let (stop, stopped) = oneshot::channel();
            let serving = tokio::spawn(runtime.serve(async {
                let _ = stopped.await;
            }));
            let mut peer = Peer::open(&config).await;
            if let Some((previous_epoch, _)) = &first {
                assert_ne!(&epoch, previous_epoch);
                assert!(trust.current().trusted);
            } else {
                trust
                    .change(TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                create_panels(&mut peer, epoch.clone(), &contracts).await;
            }
            let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
            let [owned] = catalog.sessions.as_slice() else {
                panic!("expected one launch terminal");
            };
            let session = owned.id.clone();
            let outcome = if let Some((_, previous_session)) = &first {
                assert_eq!(owned.state, terminal_rpc::SessionState::Exited);
                assert!(owned.can_resume_agent);
                let source = peer.call::<terminal_rpc::List>(&()).await.terminals.into_iter()
                    .find(|info| Some(info.cursor.terminal) == owned.terminal).unwrap().cursor;
                let mut request = terminal_rpc::ResumeAgentRequest { session: session.clone(), source, operation: 1 };
                let transcript = pi_transcript(&pi, previous_session);
                let saved = root.join("original-pi-transcript");
                fs::rename(&transcript, &saved).unwrap();
                fs::copy(&saved, &transcript).unwrap();
                let replaced = peer.call::<terminal_rpc::ResumeAgent>(&request).await;
                assert_eq!(replaced.outcome, terminal_rpc::LaunchOutcome::Rejected { reason: terminal_rpc::LaunchRejection::Gone });
                fs::rename(&saved, &transcript).unwrap();
                assert_eq!(peer.call::<terminal_rpc::ResumeAgent>(&request).await, replaced);
                request.operation += 1;
                let mut changed = fs::OpenOptions::new().append(true).open(&transcript).unwrap();
                let length = changed.metadata().unwrap().len();
                changed.write_all(b"{\"type\":\"custom\",\"id\":\"unexpected-leaf\"}\n").unwrap();
                let different_leaf = peer.call::<terminal_rpc::ResumeAgent>(&request).await;
                assert_eq!(different_leaf.outcome, replaced.outcome);
                changed.set_len(length).unwrap();
                drop(changed);
                request.operation += 1;
                let resumed = peer.call::<terminal_rpc::ResumeAgent>(&request).await;
                assert!(resumed.matches(&request));
                assert_eq!(peer.call::<terminal_rpc::ResumeAgent>(&request).await, resumed);
                resumed.outcome
            } else {
                let mut launch = launch(provider, session.clone());
                launch.prompt = None;
                peer.call::<terminal_rpc::LaunchAgent>(&launch).await.outcome
            };
            let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
                panic!("Pi launch failed: {outcome:?}");
            };
            let started = agent_rpc::ActivityEntry {
                session,
                terminal,
                provider,
                status: AgentStatus::Idle,
            };
            activity(&mut peer, &started).await;
            let (pi_session, quit_sequence) = if first.is_none() {
                let (reconnected, pi_session) = queue::verify_queued_turn(peer, &config, &started, &model).await;
                peer = reconnected;
                (pi_session, 1)
            } else {
                let session = verify_model_turn(&mut peer, &epoch, &started, &model, turn).await;
                queue::verify_failed_head_withdrawal(&mut peer, &config, &started, &model).await;
                interrupt::verify_interrupt(&mut peer, &started, &model).await;
                reset::verify_conversation_reset(&mut peer, &config, &pi, &started, &model, &session).await;
                (session, 6)
            };
            if let Some((_, previous_session)) = &first {
                assert_eq!(&pi_session, previous_session);
            } else {
                verify_historical_usage(&mut peer).await;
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
                reject_unrelated_bridge(&root, &socket).await;
            }
            terminal_input(&mut peer, epoch.clone(), terminal, quit_sequence, "/quit").await;
            wait_for_exit(&mut peer, terminal).await;
            drop(peer);
            stop.send(()).unwrap();
            serving.await.unwrap().unwrap();
            if first.is_none() {
                first = Some((epoch, pi_session));
            }
        }
        println!("pinned Pi resumed the authenticated session in a new owned PTY and carried the earlier exchange into the follow-up model request");
    })
    .await
    .expect("installed Pi hook deadline");
}

async fn verify_historical_usage(peer: &mut Peer) {
    let end_day = jiff::Timestamp::now().as_second().div_euclid(86_400) + 1;
    let request = agent_rpc::HistoricalUsageRequest {
        provider: AgentProvider::Pi,
        end_day,
        days: 2,
        boundaries_ms: None,
        scan: None,
    };
    let agent_rpc::HistoricalUsageReply::Complete { buckets, .. } =
        peer.call::<agent_rpc::HistoricalUsage>(&request).await
    else {
        panic!("the installed Pi fixture should need one history request");
    };
    assert!(
        (1..=2).contains(&buckets.len()),
        "unexpected Pi usage: {buckets:?}"
    );
    let mut totals = (0, 0);
    for bucket in buckets {
        assert_eq!(bucket.tokens.model, "cate-fixture/cate-fixture-model");
        assert_eq!(bucket.cost, None);
        totals.0 += bucket.tokens.uncached_input;
        totals.1 += bucket.tokens.output;
    }
    assert_eq!(totals, (22, 6));
    println!("pinned Pi history reported 22 input and 6 output tokens from its two real PTY turns");
}

fn pi_transcript(config: &Path, session: &str) -> PathBuf {
    let suffix = format!("_{session}.jsonl");
    let paths: Vec<_> = fs::read_dir(config.join("sessions"))
        .unwrap()
        .flat_map(|directory| fs::read_dir(directory.unwrap().path()).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(&suffix))
        })
        .collect();
    let [path]: [PathBuf; 1] = paths.try_into().expect("the exact Pi session transcript");
    path
}
