use crate::{Peer, contracts, create_panels, launch, resume::reply};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_foundation::sha256_reader;
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    agent_rpc::{
        self, ConversationRole, PromptAction, PromptState, TerminalPromptChange,
        TerminalPromptQueue,
    },
    external_api::TerminalResource,
    terminal_rpc,
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{ErrorKind, Read},
    net::Ipv4Addr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "installed_opencode/attachments.rs"]
mod attachments;
#[path = "installed_opencode/edits.rs"]
mod edits;
#[path = "installed_opencode/projected.rs"]
mod projected;
#[path = "installed_opencode/title.rs"]
mod title;

const PROMPT: &str = "Return the OpenCode fixture marker.";
const ANSWER: &str = "Cate OpenCode fixture ready.";
const FOLLOW_UP: &str = "Continue the same OpenCode fixture conversation.";
const FOLLOW_UP_ANSWER: &str = "Cate OpenCode fixture continued.";
const MODEL: &str = "cate-fixture-model";
const KEY: &str = "cate-loopback-fixture-key";

#[derive(Clone, Copy)]
enum Scenario {
    Run,
    Edit(edits::Edit),
    QueuedTurn,
    AttachedTurn,
    Interrupt,
    Resume,
}

const PROFILE: &str = r#"
(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow sysctl-read)
(allow process-info* (target self))
(allow process-fork)
(allow process-exec (literal (param "binary") (param "bridge") "/usr/bin/git" "/bin/sh"))
(allow file-map-executable (subpath "/System/Library") (subpath "/usr/lib")
    (literal (param "binary") (param "bridge") "/usr/bin/git" "/bin/sh"))
(allow file-read-metadata file-test-existence (path-ancestors (param "run")))
(allow file-read* (subpath (param "run")) (subpath "/System/Library") (subpath "/usr/lib")
    (subpath "/usr/share/icu") (subpath "/private/var/db/timezone")
    (literal (param "tty") "/usr/bin/git" "/bin/sh" "/dev/null" "/dev/random" "/dev/urandom" "/private/etc/localtime"))
(allow file-write* (subpath (param "run")) (literal (param "tty") "/dev/null"))
(allow file-ioctl (literal (param "tty")))
(allow network-outbound (remote tcp (param "endpoint")))
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;

// Keep the fixture PTY live until the client has read the completed transcript.
// A failed OpenCode command exits the wrapper with the same failure status.
const WRAPPER: &str = r#"#!/bin/sh
set -eu
terminal=$(/usr/bin/tty)
case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
case "$#:${1-}" in
  0:) ;;
  2:--session) test "$CATE_OPENCODE_INTERACTIVE" = 1 ;;
  *) exit 64 ;;
esac
if [ "$CATE_OPENCODE_INTERACTIVE" = 0 ]; then
  set -- run --title "$CATE_OPENCODE_TITLE" -- "$CATE_FIXTURE_PROMPT"
fi
/usr/bin/sandbox-exec \
  -D "run=$CATE_OPENCODE_RUN" -D "binary=$CATE_OPENCODE_BINARY" \
  -D "bridge=$CATE_OPENCODE_BRIDGE" -D "endpoint=$CATE_OPENCODE_ENDPOINT" \
  -D "socket=$CATE_SOCKET" -D "tty=$terminal" -f "$CATE_OPENCODE_RUN/opencode.sb" \
  "$CATE_OPENCODE_BINARY" "$@"
if [ "$CATE_OPENCODE_INTERACTIVE" = 0 ]; then
  IFS= read -r result
  test "$result" = "fixture complete"
fi
"#;

fn model_prompt(prompt: &str, interactive: bool) -> String {
    if interactive {
        prompt.to_owned()
    } else {
        // OpenCode's run command quotes a positional argument containing spaces.
        format!("\"{prompt}\"")
    }
}

fn input(variable: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(variable).unwrap());
    assert!(path.is_absolute());
    path.canonicalize().unwrap()
}

async fn launch_profile(
    root: &Path,
    listener: &TcpListener,
    interactive: bool,
) -> AgentLaunchProfile {
    let release = std::env::var("CATE_TEST_OPENCODE_RELEASE").unwrap();
    let pins: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/agents/installed-opencode-macos-arm64.json"
    ))
    .unwrap();
    let binary = root.join("opencode-pinned");
    fs::copy(input("CATE_TEST_OPENCODE"), &binary).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o500)).unwrap();
    let file = File::open(&binary).unwrap();
    let limit = 192 * 1024 * 1024;
    let (length, hash) = sha256_reader(file.take(limit + 1)).unwrap();
    assert!(length <= limit);
    let digest: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(digest, pins[&release]["executable_sha256"]);
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&binary)
            .status()
            .await
            .unwrap()
            .success()
    );

    let bridge = root.join("cate");
    fs::copy(input("CATE_TEST_CLI"), &bridge).unwrap();
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o500)).unwrap();
    let executable = root.join("opencode");
    fs::write(&executable, WRAPPER).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o500)).unwrap();
    fs::write(root.join("opencode.sb"), PROFILE).unwrap();
    let address = listener.local_addr().unwrap();
    let settings = root.join("opencode.json");
    fs::write(
        &settings,
        json!({
            "autoupdate": false,
            "share": "disabled",
            "agent": {"title": {"disable": true}},
            "username": "cate-fixture",
            "enabled_providers": ["cate-fixture"],
            "model": format!("cate-fixture/{MODEL}"),
            "provider": {
                "cate-fixture": {
                    "npm": "@ai-sdk/openai-compatible",
                    "name": "Cate loopback fixture",
                    "options": {"baseURL": format!("http://{address}/v1"), "apiKey": KEY},
                    "models": {(MODEL): {"name": "Fixture model", "limit": {"context": 32768, "output": 1024}}}
                }
            },
            "permission": "deny"
        })
        .to_string(),
    )
    .unwrap();
    let provider_store = root.join("opencode-store");
    fs::create_dir(&provider_store).unwrap();
    let mut environment = BTreeMap::from([
        ("CATE_OPENCODE_RUN".into(), root.to_str().unwrap().into()),
        (
            "CATE_OPENCODE_INTERACTIVE".into(),
            u8::from(interactive).to_string(),
        ),
        ("CATE_OPENCODE_TITLE".into(), title::NATIVE_TITLE.into()),
        (
            "CATE_OPENCODE_BINARY".into(),
            binary.to_str().unwrap().into(),
        ),
        (
            "CATE_OPENCODE_BRIDGE".into(),
            bridge.to_str().unwrap().into(),
        ),
        (
            "CATE_OPENCODE_ENDPOINT".into(),
            format!("localhost:{}", address.port()),
        ),
        ("OPENCODE_CONFIG".into(), settings.to_str().unwrap().into()),
        (
            "OPENCODE_DB".into(),
            provider_store.join("opencode.db").to_str().unwrap().into(),
        ),
        ("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into()),
        ("OPENCODE_DISABLE_DEFAULT_PLUGINS".into(), "1".into()),
        ("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into()),
        ("OPENCODE_DISABLE_LSP_DOWNLOAD".into(), "1".into()),
        ("npm_config_offline".into(), "true".into()),
        ("npm_config_fetch_retries".into(), "0".into()),
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("TERM".into(), "xterm-256color".into()),
    ]);
    for (variable, directory) in [
        ("HOME", "home"),
        ("TMPDIR", "tmp"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_STATE_HOME", "state"),
    ] {
        let path = root.join(directory);
        fs::create_dir(&path).unwrap();
        environment.insert(variable.into(), path.to_str().unwrap().into());
    }
    AgentLaunchProfile {
        executable,
        hook_bridge: Some(bridge),
        environment,
    }
}

async fn model_request(listener: &TcpListener, expected: &[(&str, &str)]) -> TcpStream {
    read_model_request(listener, expected, true).await
}

async fn read_model_request(
    listener: &TcpListener,
    expected: &[(&str, &str)],
    expect_authorization: bool,
) -> TcpStream {
    let (client, request) = receive_model_request(listener, expect_authorization).await;
    assert_text_messages(&request, expected);
    client
}

async fn receive_model_request(
    listener: &TcpListener,
    expect_authorization: bool,
) -> (TcpStream, Value) {
    let (mut client, address) = listener.accept().await.unwrap();
    assert!(address.ip().is_loopback());
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        assert!(headers.len() < 16 * 1024);
        headers.push(client.read_u8().await.unwrap());
    }
    let mut lines = std::str::from_utf8(&headers).unwrap().split("\r\n");
    assert_eq!(lines.next(), Some("POST /v1/chat/completions HTTP/1.1"));
    let mut size = None;
    let mut authenticated = false;
    for (key, value) in lines.filter_map(|line| line.split_once(':')) {
        match key.to_ascii_lowercase().as_str() {
            "content-length" => assert!(
                size.replace(value.trim().parse::<usize>().unwrap())
                    .is_none()
            ),
            "authorization" => {
                assert!(!authenticated);
                assert_eq!(value.trim(), format!("Bearer {KEY}"));
                authenticated = true;
            }
            "cookie" | "proxy-authorization" | "transfer-encoding" | "content-encoding" => {
                panic!("unexpected model request header {key}");
            }
            _ => {}
        }
    }
    assert_eq!(authenticated, expect_authorization);
    let mut bytes = vec![0; size.filter(|size| (1..=128 * 1024).contains(size)).unwrap()];
    client.read_exact(&mut bytes).await.unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    (client, request)
}

fn assert_text_messages(request: &Value, expected: &[(&str, &str)]) {
    let messages: Vec<_> = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| {
            let role = message["role"].as_str().unwrap();
            if !matches!(role, "user" | "assistant") {
                return None;
            }
            let content = &message["content"];
            let text = content.as_str().or_else(|| {
                let [part] = content.as_array()?.as_slice() else {
                    return None;
                };
                if part["type"] != "text" {
                    return None;
                }
                part["text"].as_str()
            });
            Some((role, text.expect("fixture model message contains text")))
        })
        .collect();
    assert_eq!(messages, expected);
}

async fn answer_model(client: TcpStream, answer: &str) {
    reply_model(
        client,
        json!({"role": "assistant", "content": answer}),
        "stop",
    )
    .await;
}

async fn reply_model(mut client: TcpStream, delta: Value, finish: &str) {
    let chunk = |delta, finish| {
        json!({
            "id": "cate-opencode-fixture", "object": "chat.completion.chunk",
            "created": 1, "model": MODEL,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
        })
    };
    let content = chunk(delta, Value::Null);
    let end = chunk(json!({}), json!(finish));
    let mut usage = chunk(json!({}), json!(finish));
    usage["choices"] = json!([]);
    usage["usage"] = json!({
        "prompt_tokens": 12,
        "completion_tokens": 4,
        "total_tokens": 16,
    });
    let body = format!("data: {content}\n\ndata: {end}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(response.as_bytes()).await.unwrap();
    client.shutdown().await.unwrap();
}

async fn verify_transcript(
    peer: &mut Peer,
    terminal: &TerminalResource,
    expected: &[(ConversationRole, &str)],
) -> (String, u64) {
    let request = agent_rpc::ConversationRequest {
        terminal: terminal.clone(),
        older_than: None,
    };
    timeout(Duration::from_secs(8), async {
        loop {
            match reply::<agent_rpc::Conversation>(peer, &request).await {
                Reply::Ok(value) => {
                    let page = agent_rpc::Conversation::decode_output(value).unwrap();
                    assert_eq!(&page.terminal, terminal);
                    assert_eq!(page.provider, AgentProvider::OpenCode);
                    assert!(page.provider_session.starts_with("ses_"));
                    let messages: Vec<_> = page
                        .messages
                        .iter()
                        .map(|message| (message.role, message.text.as_str()))
                        .collect();
                    if messages == expected {
                        return (page.provider_session, page.generation);
                    }
                    assert!(
                        expected.starts_with(&messages),
                        "unexpected OpenCode transcript: {messages:?}"
                    );
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("OpenCode transcript unavailable: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("OpenCode did not publish its complete exchange")
}

async fn verify_usage(peer: &mut Peer, terminal: &TerminalResource, generation: u64) {
    let expected = agent_rpc::LiveUsageSnapshot {
        generation,
        models: vec![agent_rpc::LiveUsageModel {
            model: MODEL.into(),
            uncached_input: 12,
            cache_read: 0,
            cache_write: 0,
            output: 4,
            reasoning: 0,
        }],
    };
    timeout(Duration::from_secs(8), async {
        loop {
            match reply::<agent_rpc::LiveUsage>(peer, terminal).await {
                Reply::Ok(value) => {
                    let usage = agent_rpc::LiveUsage::decode_output(value).unwrap();
                    assert_eq!(usage.generation, generation);
                    if !usage.models.is_empty() {
                        assert_eq!(usage, expected);
                        break;
                    }
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("OpenCode usage unavailable: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("OpenCode did not publish usage for its completed turn");
    assert_eq!(peer.call::<agent_rpc::LiveUsage>(terminal).await, expected);
    let historical = peer
        .call::<agent_rpc::HistoricalUsage>(&agent_rpc::HistoricalUsageRequest {
            provider: AgentProvider::OpenCode,
            end_day: jiff::Timestamp::now().as_second().div_euclid(86_400) + 1,
            days: 2,
            boundaries_ms: None,
            scan: None,
            refresh_prices: false,
        })
        .await;
    let agent_rpc::HistoricalUsageReply::Complete { buckets, .. } = historical else {
        panic!("one OpenCode conversation did not fit in a historical usage request");
    };
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].tokens, expected.models[0]);
}

#[tokio::test]
#[ignore = "requires pinned OpenCode on arm64 macOS"]
async fn installed_opencode_reports_a_native_model_turn() {
    drive_fixture(Scenario::Run).await;
}

#[tokio::test]
#[ignore = "requires pinned OpenCode on arm64 macOS"]
async fn installed_opencode_continues_an_interactive_conversation() {
    drive_fixture(Scenario::QueuedTurn).await;
}

#[tokio::test]
#[ignore = "requires pinned OpenCode on arm64 macOS"]
async fn installed_opencode_delivers_a_queued_attachment_for_its_exact_turn() {
    drive_fixture(Scenario::AttachedTurn).await;
}

#[tokio::test]
#[ignore = "requires pinned OpenCode on arm64 macOS"]
async fn installed_opencode_interrupts_an_interactive_turn() {
    drive_fixture(Scenario::Interrupt).await;
}

#[tokio::test]
#[ignore = "requires pinned OpenCode on arm64 macOS"]
async fn installed_opencode_resumes_across_a_runtime_restart() {
    drive_fixture(Scenario::Resume).await;
}

async fn wait_for_activity(peer: &mut Peer, activity: &agent_rpc::ActivityEntry) {
    timeout(Duration::from_secs(8), async {
        while !peer
            .call::<agent_rpc::Activity>(&())
            .await
            .entries
            .contains(activity)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "OpenCode did not report authenticated {:?}",
            activity.status
        )
    });
}

async fn prompts(peer: &mut Peer, terminal: &TerminalResource) -> TerminalPromptQueue {
    let queue =
        retry_terminal::<agent_rpc::TerminalPrompts>(peer, terminal, "reading the prompt queue")
            .await;
    assert!(queue.terminal == *terminal);
    queue
}

async fn change_prompt(
    peer: &mut Peer,
    before: &TerminalPromptQueue,
    action: PromptAction,
) -> TerminalPromptQueue {
    let request = TerminalPromptChange {
        terminal: before.terminal.clone(),
        expected_revision: before.revision,
        action,
    };
    let after = peer.call::<agent_rpc::ChangeTerminalPrompt>(&request).await;
    assert!(after.terminal == before.terminal);
    assert!(after.revision > before.revision);
    after
}

async fn continue_interactively(
    peer: &mut Peer,
    listener: &TcpListener,
    mut first_request: TcpStream,
    terminal: &TerminalResource,
    running: &agent_rpc::ActivityEntry,
    first_prompt: &str,
    interrupted: bool,
) {
    use ConversationRole::{Assistant, User};
    let original_session = verify_transcript(peer, terminal, &[(User, first_prompt)]).await;
    let idle = agent_rpc::ActivityEntry {
        background: false,
        status: AgentStatus::Idle,
        ..running.clone()
    };
    if interrupted {
        peer.call::<agent_rpc::Interrupt>(terminal).await;
        let disconnected = timeout(Duration::from_secs(8), first_request.read_u8())
            .await
            .expect("OpenCode did not abort the held model request");
        assert!(
            disconnected.as_ref().is_err_and(|error| matches!(
                error.kind(),
                ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
            )),
            "unexpected model request data after interrupt: {disconnected:?}"
        );
        wait_for_activity(peer, &idle).await;
    }
    let before = prompts(peer, terminal).await;
    assert!(before.prompts.is_empty());
    let queued = if interrupted {
        change_prompt(
            peer,
            &before,
            PromptAction::Enqueue {
                text: FOLLOW_UP.into(),
                now: false,
            },
        )
        .await
    } else {
        // While the first request is held, the queue remains editable. Release
        // OpenCode only after the withdrawn head and superseded text are gone.
        let queued = change_prompt(
            peer,
            &before,
            PromptAction::Enqueue {
                text: "Withdraw this queued head.".into(),
                now: false,
            },
        )
        .await;
        let [head] = queued.prompts.as_slice() else {
            panic!("OpenCode must acknowledge the first queued prompt");
        };
        let head_id = head.id;
        assert_eq!(head.state, PromptState::Queued);
        let queued = change_prompt(
            peer,
            &queued,
            PromptAction::Enqueue {
                text: "Replace this queued draft.".into(),
                now: false,
            },
        )
        .await;
        let [head, draft] = queued.prompts.as_slice() else {
            panic!("OpenCode must acknowledge both queued prompts");
        };
        assert_eq!(head.id, head_id);
        assert_eq!(draft.state, PromptState::Queued);
        let draft_id = draft.id;
        let edited = change_prompt(
            peer,
            &queued,
            PromptAction::Edit {
                id: draft_id,
                text: FOLLOW_UP.into(),
            },
        )
        .await;
        let [head, draft] = edited.prompts.as_slice() else {
            panic!("editing must preserve both queued prompts");
        };
        assert_eq!(head.id, head_id);
        assert_eq!(draft.id, draft_id);
        assert_eq!(draft.text, FOLLOW_UP);
        let withdrawn = change_prompt(peer, &edited, PromptAction::Withdraw { id: head_id }).await;
        assert_eq!(
            withdrawn.prompts.first().map(|prompt| prompt.id),
            Some(draft_id)
        );
        withdrawn
    };
    let [pending] = queued.prompts.as_slice() else {
        panic!("OpenCode must acknowledge the queued follow-up");
    };
    assert_eq!(pending.text, FOLLOW_UP);
    assert_eq!(pending.state, PromptState::Queued);

    let mut previous = vec![("user", first_prompt)];
    let mut expected_transcript = vec![(User, first_prompt)];
    if !interrupted {
        answer_model(first_request, ANSWER).await;
        previous.push(("assistant", ANSWER));
        expected_transcript.push((Assistant, ANSWER));
    }
    previous.push(("user", FOLLOW_UP));
    let second = timeout(Duration::from_secs(15), model_request(listener, &previous))
        .await
        .expect("coordinated OpenCode follow-up did not reach the model");
    wait_for_activity(peer, running).await;
    let after = prompts(peer, terminal).await;
    assert!(after.prompts.is_empty());
    assert!(after.revision > queued.revision);
    answer_model(second, FOLLOW_UP_ANSWER).await;
    wait_for_activity(peer, &idle).await;
    expected_transcript.extend([(User, FOLLOW_UP), (Assistant, FOLLOW_UP_ANSWER)]);
    let continued = verify_transcript(peer, terminal, &expected_transcript).await;
    assert_eq!(continued, original_session);
}

async fn terminal_input(
    peer: &mut Peer,
    resource: &TerminalResource,
    sequence: u64,
    bytes: Vec<u8>,
) {
    let accepted = bytes.len() as u32;
    let command = terminal_rpc::TerminalCommand {
        epoch: resource.session.epoch.clone(),
        sequence,
        terminal: resource.terminal,
        action: terminal_rpc::TerminalAction::Input { bytes },
    };
    let ack =
        retry_terminal::<terminal_rpc::Control>(peer, &command, "writing terminal input").await;
    assert!(ack.matches(&command));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input { accepted }
    );
}

async fn retry_terminal<M: RpcMethod>(
    peer: &mut Peer,
    request: &M::Params,
    phase: &str,
) -> M::Output {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<M>(peer, request).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("OpenCode failed while {phase}: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("OpenCode timed out while {phase}"))
}

async fn wait_exit(peer: &mut Peer, terminal: u64) {
    timeout(Duration::from_secs(8), async {
        loop {
            match reply::<terminal_rpc::List>(peer, &()).await {
                Reply::Ok(value) => {
                    let catalog = terminal_rpc::List::decode_output(value).unwrap();
                    if let Some(exit) = catalog
                        .terminals
                        .iter()
                        .find(|info| info.cursor.terminal == terminal)
                        .and_then(|info| info.exit.as_ref())
                    {
                        assert_eq!(exit.code, Some(0));
                        assert_eq!(exit.signal, None);
                        break;
                    }
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("OpenCode terminal exit unavailable: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("OpenCode did not exit its owned PTY");
}

async fn wait_resumed_display(peer: &mut Peer, terminal: u64) {
    timeout(Duration::from_secs(12), async {
        let mut search = 0;
        loop {
            let list =
                retry_terminal::<terminal_rpc::List>(peer, &(), "observing the resumed display")
                    .await;
            let current = list
                .terminals
                .into_iter()
                .find(|item| item.cursor.terminal == terminal)
                .unwrap();
            assert!(
                current.exit.is_none(),
                "resumed OpenCode exited before rendering its conversation"
            );
            search += 1;
            let request = terminal_rpc::TerminalSearchRequest {
                search,
                cursor: current.cursor,
                query: ANSWER.into(),
                case_sensitive: true,
                direction: terminal_rpc::TerminalSearchDirection::Next,
                origin: None,
            };
            match reply::<terminal_rpc::Search>(peer, &request).await {
                Reply::Ok(value) => {
                    let result = terminal_rpc::Search::decode_output(value).unwrap();
                    assert!(result.matches(&request));
                    if result.found.is_some() {
                        break;
                    }
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("could not observe resumed OpenCode's terminal: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the resumed TUI did not render its previous exchange");
}

async fn verify_resumed_turn(
    config: &EngineConfig,
    profile: AgentLaunchProfile,
    listener: &TcpListener,
    first: &TerminalResource,
    provider_session: &str,
    first_prompt: &str,
) {
    use ConversationRole::{Assistant, User};
    let provider = AgentProvider::OpenCode;
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(config).await;
    let catalog =
        retry_terminal::<terminal_rpc::Sessions>(&mut peer, &(), "observing recovered terminals")
            .await;
    let [restored] = catalog.sessions.as_slice() else {
        panic!("expected one restored OpenCode terminal");
    };
    assert_eq!(restored.id.panel, first.session.panel);
    assert_ne!(restored.id.epoch, first.session.epoch);
    assert!(restored.can_resume_agent);
    let source =
        retry_terminal::<terminal_rpc::List>(&mut peer, &(), "observing the recovered cursor")
            .await
            .terminals
            .into_iter()
            .find(|item| Some(item.cursor.terminal) == restored.terminal)
            .unwrap()
            .cursor;
    let request = terminal_rpc::ResumeAgentRequest {
        session: restored.id.clone(),
        operation: 1,
        source,
    };
    let result =
        retry_terminal::<terminal_rpc::ResumeAgent>(&mut peer, &request, "requesting resume").await;
    let terminal_rpc::LaunchOutcome::Started { terminal } = result.outcome else {
        panic!("OpenCode resume failed: {result:?}");
    };
    assert!(result.matches(&request));
    assert_eq!(
        retry_terminal::<terminal_rpc::ResumeAgent>(
            &mut peer,
            &request,
            "retrying the resume receipt"
        )
        .await,
        result
    );
    assert_ne!(Some(terminal), restored.terminal);
    let resource = TerminalResource {
        session: restored.id.clone(),
        terminal,
    };
    wait_resumed_display(&mut peer, terminal).await;
    terminal_input(
        &mut peer,
        &resource,
        1,
        format!("{FOLLOW_UP}\r").into_bytes(),
    )
    .await;
    let resumed_request = timeout(
        Duration::from_secs(15),
        model_request(
            listener,
            &[
                ("user", first_prompt),
                ("assistant", ANSWER),
                ("user", FOLLOW_UP),
            ],
        ),
    )
    .await
    .expect("OpenCode did not submit in its resumed conversation");
    let activity = agent_rpc::ActivityEntry {
        background: false,
        context_pending: false,
        context_sent_at: None,
        session: resource.session.clone(),
        terminal,
        provider,
        status: AgentStatus::Running,
    };
    wait_for_activity(&mut peer, &activity).await;
    answer_model(resumed_request, FOLLOW_UP_ANSWER).await;
    let idle = agent_rpc::ActivityEntry {
        background: false,
        status: AgentStatus::Idle,
        ..activity
    };
    wait_for_activity(&mut peer, &idle).await;
    let (continued, _) = verify_transcript(
        &mut peer,
        &resource,
        &[
            (User, first_prompt),
            (Assistant, ANSWER),
            (User, FOLLOW_UP),
            (Assistant, FOLLOW_UP_ANSWER),
        ],
    )
    .await;
    assert_eq!(continued, provider_session);
    terminal_input(&mut peer, &resource, 2, vec![4]).await;
    wait_exit(&mut peer, terminal).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

async fn drive_fixture(scenario: Scenario) {
    timeout(Duration::from_secs(70), async {
        let interactive = !matches!(scenario, Scenario::Run | Scenario::Edit(_));
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut profile = launch_profile(&root, &listener, interactive).await;
        let prompt = if let Scenario::Edit(edit) = scenario {
            edits::prepare_workspace(&workspace, &profile, edit);
            edit.prompt
        } else {
            PROMPT
        };
        // Cate types the prompt of an interactive session; a one-shot run
        // takes it from its wrapper.
        profile.environment.insert("CATE_FIXTURE_PROMPT".into(), prompt.into());
        let provider = AgentProvider::OpenCode;
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, profile.clone())])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let contracts: Vec<_> = contracts().into_iter().filter(|item| item.provider == provider).collect();
        if matches!(scenario, Scenario::Run) {
            title::create_panel(&mut peer, &epoch).await;
        } else {
            create_panels(&mut peer, epoch.clone(), &contracts).await;
        }
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
        let [owned] = catalog.sessions.as_slice() else {
            panic!("expected one OpenCode launch terminal");
        };
        let mut request = launch(provider, owned.id.clone());
        request.prompt = interactive.then(|| prompt.into());
        request.terminal.history_lines = 100;
        let outcome = peer.call::<terminal_rpc::LaunchAgent>(&request).await.outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("OpenCode launch failed: {outcome:?}");
        };
        let first_prompt = model_prompt(prompt, interactive);
        let (model, first_request) = match timeout(Duration::from_secs(15), receive_model_request(&listener, true)).await {
            Ok(request) => request,
            Err(_) => {
                let catalog = peer.call::<terminal_rpc::List>(&()).await;
                panic!("OpenCode did not make the fixture model request: {catalog:?}");
            }
        };
        assert_text_messages(&first_request, &[("user", &first_prompt)]);
        let activity = agent_rpc::ActivityEntry { background: false,  context_pending: false, context_sent_at: None,
            session: owned.id.clone(), terminal, provider, status: AgentStatus::Running,
        };
        wait_for_activity(&mut peer, &activity).await;
        let resource = TerminalResource { session: owned.id.clone(), terminal };
        if matches!(scenario, Scenario::Run) {
            title::observe_and_pin_caption(&mut peer, &resource).await;
        }
        let mut provider_session = None;
        let (sequence, bytes) = if matches!(scenario, Scenario::QueuedTurn | Scenario::Interrupt) {
            let interrupted = matches!(scenario, Scenario::Interrupt);
            continue_interactively(&mut peer, &listener, model, &resource, &activity, &first_prompt, interrupted).await;
            (1, vec![4]) // Ctrl+D exits the TUI when its prompt is empty.
        } else if matches!(scenario, Scenario::AttachedTurn) {
            provider_session = Some(attachments::verify(&config, &mut peer, &listener, model, &resource, &activity, &first_prompt).await);
            (3, vec![4])
        } else {
            if let Scenario::Edit(edit) = scenario {
                edits::apply_edit(&workspace, &listener, model, &first_request, edit).await;
            } else {
                answer_model(model, ANSWER).await;
            }
            if interactive {
                wait_for_activity(&mut peer, &agent_rpc::ActivityEntry { status: AgentStatus::Idle, ..activity }).await;
            }
            let (session, generation) = verify_transcript(&mut peer, &resource, &[
                (ConversationRole::User, &first_prompt),
                (ConversationRole::Assistant, ANSWER),
            ]).await;
            if matches!(scenario, Scenario::Run) {
                title::verify_conversation_title(&mut peer, &resource, &session, generation).await;
                verify_usage(&mut peer, &resource, generation).await;
            }
            provider_session = Some(session);
            (1, if interactive { vec![4] } else { b"fixture complete\r".to_vec() })
        };
        terminal_input(&mut peer, &resource, sequence, bytes).await;
        wait_exit(&mut peer, terminal).await;
        let edit_record = if let Scenario::Edit(edit) = scenario {
            Some(edits::verify_record(&mut peer, &resource, provider_session.as_deref().unwrap(), edit).await)
        } else {
            None
        };
        if matches!(scenario, Scenario::AttachedTurn) {
            attachments::verify_stored_transcript(Path::new(&profile.environment["OPENCODE_DB"]), provider_session.as_deref().unwrap());
        }
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        match scenario {
            Scenario::Run => println!("pinned OpenCode published its native title before any Conversation read, preserved an explicit caption, exposed its SQLite exchange and matching live and historical tokens, and exited its owned PTY cleanly"),
            Scenario::Edit(edit) => {
                let record = edit_record.unwrap();
                let runtime = config.start_local_terminals().await.unwrap();
                assert_ne!(runtime.endpoint().epoch(), &resource.session.epoch);
                let (stop, stopped) = oneshot::channel();
                let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
                let mut peer = Peer::open(&config).await;
                assert_eq!(edits::verify_record(&mut peer, &resource, &record.conversation, edit).await, record);
                drop(peer);
                stop.send(()).unwrap();
                serving.await.unwrap().unwrap();
                println!("pinned OpenCode applied its native edit for {:?} and preserved the exact authenticated {:?} Review record across runtime restart", edit.prompt, record.files[0].changed.kind);
            }
            Scenario::QueuedTurn => println!("pinned OpenCode delivered only the edited queued follow-up after withdrawal of the queue head, retained it in the same conversation, and exited its owned PTY cleanly"),
            Scenario::AttachedTurn => println!("pinned OpenCode received the surviving attachment path for its exact queued turn and kept the withdrawn prompt and file contents out of the saved conversation and the next manual request"),
            Scenario::Interrupt => println!("pinned OpenCode interrupted the held model request, completed a queued turn in the same conversation, and exited its owned PTY cleanly"),
            Scenario::Resume => {
                verify_resumed_turn(&config, profile, &listener, &resource, &provider_session.unwrap(), &first_prompt).await;
                println!("pinned OpenCode resumed the authenticated SQLite conversation after a runtime restart and carried its history into a new model request");
            }
        }
    }).await.expect("installed OpenCode fixture deadline");
}
