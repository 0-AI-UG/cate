use crate::{Peer, contracts, create_panels, launch, panel, resume::reply};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_foundation::sha256_reader;
use cate_model::{
    AgentProvider, AgentStatus, Batch, ClientId, DockId, EpochId, Operation, Panel, PanelKind,
    PlacementTarget, TERMINAL_DEFINITION, WindowId,
};
use cate_protocol::{
    DocumentMutation, DocumentRpcResult, OperationKey, Reply, RpcError, RpcErrorCode, RpcMethod,
    agent_rpc::{self, ConversationRole, PromptAction, PromptState, TerminalPromptChange},
    document_rpc,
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
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "installed_claude/edits.rs"]
mod edits;
#[path = "installed_claude/escape.rs"]
mod escape;

const PROMPT: &str = "Return the Claude Code fixture marker.";
const ANSWER: &str = "Cate Claude fixture ready.";
const FOLLOW_UP: &str = "Continue the same Claude Code fixture conversation.";
const FOLLOW_UP_ANSWER: &str = "Cate Claude fixture continued.";
const ATTACHMENT_CONTEXT: &str = "The paths below are staged copies of files the user selected";
const INTERRUPT_PROMPT: &str = "Hold this Claude Code fixture turn until interrupted.";
const CLAUDE_TITLE: &str = "Cate Claude fixture title";
const RECOVERY_PROMPT: &str = "Complete this manually submitted Claude Code recovery turn.";
const RECOVERY_ANSWER: &str = "Cate Claude manual turn completed.";
const MODEL: &str = "claude-haiku-4-5-20251001";
const KEY: &str = "cate-loopback-fixture-key";
const SIGNER: &str = r#"=identifier "com.anthropic.claude-code" and anchor apple generic and certificate leaf[subject.OU] = "Q6L2SF6YDW""#;
const RELEASES: &str =
    include_str!("../../../../fixtures/agents/installed-claude-macos-arm64.json");
const INTERRUPT_HOOKS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "Stop",
    "StopFailure",
    "SessionEnd",
];

fn install_interrupt_hook_observer(workspace: &Path) {
    let command = r#"payload=; IFS= read -r payload || :; printf '%s\n' "$payload" >> "$CATE_CLAUDE_RUN/interrupt-hooks.jsonl""#;
    let hooks: serde_json::Map<_, _> = INTERRUPT_HOOKS
        .iter()
        .map(|event| {
            (
                (*event).to_owned(),
                json!([{"hooks":[{"type":"command","command":command,"timeout":5}]}]),
            )
        })
        .collect();
    let settings = workspace.join(".claude/settings.local.json");
    fs::create_dir(settings.parent().unwrap()).unwrap();
    fs::write(
        settings,
        serde_json::to_vec(&json!({"hooks":hooks})).unwrap(),
    )
    .unwrap();
}

fn observed_hooks(root: &Path) -> Vec<Value> {
    let mut file = match File::open(root.join("interrupt-hooks.jsonl")) {
        Ok(file) => file.take(1024 * 1024 + 1),
        Err(error) if error.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!("could not read the private Claude hook observation: {error}"),
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert!(bytes.len() <= 1024 * 1024);
    bytes
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| line.last() == Some(&b'\n'))
        .map(|line| serde_json::from_slice(line).expect("native Claude hook JSON"))
        .collect()
}

fn observed_interrupt_hooks(root: &Path, session: &str, transcript: &Path) -> Vec<String> {
    observed_hooks(root)
        .into_iter()
        .map(|hook| {
            let event = hook["hook_event_name"]
                .as_str()
                .expect("native Claude hook name");
            assert!(INTERRUPT_HOOKS.contains(&event));
            assert_eq!(hook["session_id"], session);
            assert_eq!(hook["cwd"], root.join("p").to_str().unwrap());
            assert_eq!(hook["transcript_path"], transcript.to_str().unwrap());
            event.to_owned()
        })
        .collect()
}

const PROFILE: &str = r#"
(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
;; Bun initializes JavaScriptCore before processing a print request.
(allow dynamic-code-generation)
(allow sysctl-read)
(allow process-info* (target self))
(allow process-fork)
(allow process-exec (literal (param "binary") (param "bridge") "/usr/bin/git" "/bin/sh" "/bin/bash"))
(allow file-map-executable (subpath "/System/Library") (subpath "/usr/lib")
    (literal (param "binary") (param "bridge") "/usr/bin/git" "/bin/sh" "/bin/bash"))
(allow file-read-metadata file-test-existence (path-ancestors (param "run")))
(allow file-read* (subpath (param "run")) (subpath "/System/Library") (subpath "/usr/lib")
    (subpath "/usr/share/icu") (subpath "/private/var/db/timezone")
    (literal (param "tty") "/usr/bin/git" "/bin/sh" "/bin/bash" "/private/var/select/sh"
        "/dev/null" "/dev/random" "/dev/urandom" "/private/etc/localtime"))
(allow file-write* (subpath (param "run")) (literal (param "tty") "/dev/null"))
(allow file-ioctl (literal (param "tty")))
(allow network-outbound (remote tcp (param "endpoint")))
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;

const WRAPPER: &str = r#"#!/bin/sh
set -eu
case "$#" in
  1) set -- -- "$1" ;;
  2)
    test "$1" = --resume
    set -- "$1" "$2" -- "$CATE_CLAUDE_FOLLOW_UP"
    ;;
  *) exit 64 ;;
esac
if [ "$CATE_CLAUDE_INTERACTIVE" != 1 ]; then
  set -- --print "$@"
fi
terminal=$(/usr/bin/tty)
case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
umask 077
printf '%s' "$CATE_TOKEN" > "$CATE_CLAUDE_RUN/caller-token"
/usr/bin/sandbox-exec \
  -D "run=$CATE_CLAUDE_RUN" -D "binary=$CATE_CLAUDE_BINARY" \
  -D "bridge=$CATE_CLAUDE_BRIDGE" -D "endpoint=$CATE_CLAUDE_ENDPOINT" \
  -D "socket=$CATE_SOCKET" -D "tty=$terminal" -f "$CATE_CLAUDE_RUN/claude.sb" \
  "$CATE_CLAUDE_BINARY" --debug-file "$CATE_CLAUDE_RUN/claude-debug" \
    --setting-sources local --tools "$CATE_CLAUDE_TOOLS" "$@"
if [ "$CATE_CLAUDE_INTERACTIVE" = 1 ]; then
  exit 0
fi
IFS= read -r result
test "$result" = "fixture complete"
"#;

async fn launch_profile(
    root: &Path,
    listener: &TcpListener,
    interactive: bool,
    tools: &str,
) -> AgentLaunchProfile {
    let release = std::env::var("CATE_TEST_CLAUDE_RELEASE").unwrap();
    let pins: Value = serde_json::from_str(RELEASES).unwrap();
    let source = PathBuf::from(std::env::var_os("CATE_TEST_CLAUDE").unwrap());
    assert!(source.is_absolute());
    let source = source.canonicalize().unwrap();
    let metadata = source.metadata().unwrap();
    let limit = 320 * 1024 * 1024;
    assert!(metadata.is_file() && (1..=limit).contains(&metadata.len()));
    let binary = root.join("claude-pinned");
    let mut snapshot = File::create_new(&binary).unwrap();
    assert_eq!(
        std::io::copy(
            &mut File::open(source).unwrap().take(limit + 1),
            &mut snapshot
        )
        .unwrap(),
        metadata.len()
    );
    drop(snapshot);
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o500)).unwrap();
    let (_, hash) = sha256_reader(File::open(&binary).unwrap().take(limit + 1)).unwrap();
    let digest: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(digest, pins[&release]["executable_sha256"]);
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "-R", SIGNER])
            .arg(&binary)
            .status()
            .await
            .unwrap()
            .success()
    );
    let bridge = root.join("cate");
    fs::copy(
        PathBuf::from(std::env::var_os("CATE_TEST_CLI").unwrap()),
        &bridge,
    )
    .unwrap();
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o500)).unwrap();
    let executable = root.join("claude");
    fs::write(&executable, WRAPPER).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o500)).unwrap();
    fs::write(root.join("claude.sb"), PROFILE).unwrap();
    let address = listener.local_addr().unwrap();
    let mut environment = BTreeMap::from([
        ("CATE_CLAUDE_RUN".into(), root.to_str().unwrap().into()),
        ("CATE_CLAUDE_BINARY".into(), binary.to_str().unwrap().into()),
        ("CATE_CLAUDE_BRIDGE".into(), bridge.to_str().unwrap().into()),
        (
            "CATE_CLAUDE_ENDPOINT".into(),
            format!("localhost:{}", address.port()),
        ),
        ("ANTHROPIC_BASE_URL".into(), format!("http://{address}")),
        ("ANTHROPIC_API_KEY".into(), KEY.into()),
        ("ANTHROPIC_MODEL".into(), MODEL.into()),
        ("CATE_CLAUDE_FOLLOW_UP".into(), FOLLOW_UP.into()),
        ("CATE_CLAUDE_TOOLS".into(), tools.into()),
        (
            "CATE_CLAUDE_INTERACTIVE".into(),
            if interactive { "1" } else { "0" }.into(),
        ),
        (
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
            "1".into(),
        ),
        ("DISABLE_AUTOUPDATER".into(), "1".into()),
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("SHELL".into(), "/bin/sh".into()),
        ("TERM".into(), "xterm-256color".into()),
    ]);
    for (variable, directory) in [
        ("HOME", "home"),
        ("CLAUDE_CONFIG_DIR", "config"),
        ("CLAUDE_CODE_TMPDIR", "tmp"),
        ("TMPDIR", "tmp"),
    ] {
        let path = root.join(directory);
        fs::create_dir_all(&path).unwrap();
        environment.insert(variable.into(), path.to_str().unwrap().into());
    }
    if interactive {
        let workspace = root.join("p");
        let key_suffix = &KEY[KEY.len().saturating_sub(20)..];
        // Use a pre-onboarded private fixture with only this synthetic key.
        let configuration = json!({
            "hasCompletedOnboarding": true,
            "lastOnboardingVersion": release,
            "customApiKeyResponses": {"approved": [key_suffix], "rejected": []},
            "projects": {(workspace.to_str().unwrap()): {"hasTrustDialogAccepted": true}},
        });
        fs::write(
            root.join("config/.claude.json"),
            serde_json::to_vec(&configuration).unwrap(),
        )
        .unwrap();
    }
    AgentLaunchProfile {
        executable,
        hook_bridge: Some(bridge),
        environment,
    }
}

async fn model_request(listener: &TcpListener, expected: &[(&str, &str)]) -> TcpStream {
    let (client, request) = next_model_request(listener).await;
    assert_eq!(model_messages(&request), expected);
    client
}

async fn next_model_request(listener: &TcpListener) -> (TcpStream, Value) {
    let (mut client, address) = listener.accept().await.unwrap();
    assert!(address.ip().is_loopback());
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        assert!(headers.len() < 16 * 1024);
        headers.push(client.read_u8().await.unwrap());
    }
    let mut lines = std::str::from_utf8(&headers).unwrap().split("\r\n");
    assert_eq!(lines.next(), Some("POST /v1/messages?beta=true HTTP/1.1"));
    let mut size = None;
    let mut authenticated = false;
    for (key, value) in lines.filter_map(|line| line.split_once(':')) {
        match key.to_ascii_lowercase().as_str() {
            "content-length" => assert!(
                size.replace(value.trim().parse::<usize>().unwrap())
                    .is_none()
            ),
            "x-api-key" => {
                assert!(!authenticated);
                assert_eq!(value.trim(), KEY);
                authenticated = true;
            }
            "cookie"
            | "authorization"
            | "proxy-authorization"
            | "transfer-encoding"
            | "content-encoding" => {
                panic!("unexpected model request header {key}");
            }
            _ => {}
        }
    }
    assert!(authenticated);
    let mut bytes = vec![0; size.filter(|size| (1..=128 * 1024).contains(size)).unwrap()];
    client.read_exact(&mut bytes).await.unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    (client, request)
}

fn model_messages(request: &Value) -> Vec<(&str, &str)> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| {
            let role = message["role"].as_str().unwrap();
            let content = &message["content"];
            let text = content.as_str().or_else(|| {
                content
                    .as_array()?
                    .iter()
                    .rev()
                    .filter_map(|part| part["text"].as_str())
                    .find(|text| !text.contains(ATTACHMENT_CONTEXT))
            })?;
            (!text.contains(ATTACHMENT_CONTEXT)).then_some((role, text))
        })
        .collect()
}

async fn interactive_model_request(listener: &TcpListener, prompt: &str) -> TcpStream {
    interactive_request_matching(listener, prompt, |messages, _| {
        (messages == [("user", prompt)]).then_some(())
    })
    .await
    .0
}

async fn interactive_request_matching<T>(
    listener: &TcpListener,
    initial_prompt: &str,
    select: impl Fn(&[(&str, &str)], &Value) -> Option<T>,
) -> (TcpStream, T) {
    loop {
        let (client, request) = next_model_request(listener).await;
        let messages = model_messages(&request);
        if let Some(selected) = select(&messages, &request) {
            return (client, selected);
        }
        answer_title_request(client, &messages, initial_prompt).await;
    }
}

async fn answer_title_request(client: TcpStream, messages: &[(&str, &str)], initial_prompt: &str) {
    // An interactive session may title its opening prompt, or a newly
    // submitted prefix during recovery.
    let [("user", request)] = messages else {
        panic!("unexpected Claude Code fixture request: {messages:?}");
    };
    assert!(
        request
            .strip_prefix("<session>\n")
            .and_then(|text| text.split_once("\n</session>"))
            .is_some_and(|(session, instruction)| {
                instruction.contains("Write the title")
                    && [initial_prompt, RECOVERY_PROMPT, FOLLOW_UP]
                        .into_iter()
                        .any(|expected| session.contains(expected))
            }),
        "unexpected Claude Code title request"
    );
    answer_model(
        client,
        "msg_03CateFixture",
        &json!({ "title": CLAUDE_TITLE }).to_string(),
    )
    .await;
}

fn attachment_path(input: &Value) -> Option<PathBuf> {
    match input {
        Value::String(text) if text.contains(ATTACHMENT_CONTEXT) => text
            .lines()
            .find_map(|line| serde_json::from_str::<[PathBuf; 1]>(line.trim()).ok())
            .map(|[path]| path),
        Value::Array(values) => values.iter().find_map(attachment_path),
        Value::Object(values) => values.values().find_map(attachment_path),
        _ => None,
    }
}

async fn answer_model(client: TcpStream, id: &str, answer: &str) {
    send_model_block(
        client,
        id,
        json!({"type": "text", "text": ""}),
        json!({"type": "text_delta", "text": answer}),
        "end_turn",
    )
    .await;
}

async fn send_model_block(
    mut client: TcpStream,
    id: &str,
    block: Value,
    delta: Value,
    stop_reason: &str,
) {
    let events = [
        (
            "message_start",
            json!({"message": {
                "id": id, "type": "message", "role": "assistant",
                "content": [], "model": MODEL, "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 10, "output_tokens": 0}
            }}),
        ),
        (
            "content_block_start",
            json!({"index": 0, "content_block": block}),
        ),
        ("content_block_delta", json!({"index": 0, "delta": delta})),
        ("content_block_stop", json!({"index": 0})),
        (
            "message_delta",
            json!({"delta": {"stop_reason": stop_reason, "stop_sequence": null}, "usage": {"output_tokens": 6}}),
        ),
        ("message_stop", json!({})),
    ];
    let body: String = events
        .into_iter()
        .map(|(event, mut data)| {
            data["type"] = json!(event);
            format!("event: {event}\ndata: {data}\n\n")
        })
        .collect();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    client.write_all(response.as_bytes()).await.unwrap();
    client.shutdown().await.unwrap();
}

async fn verify_transcript(
    peer: &mut Peer,
    terminal: &TerminalResource,
    expected: &[(ConversationRole, &str)],
    title_fixture: Option<&Path>,
) -> String {
    let request = agent_rpc::ConversationRequest {
        terminal: terminal.clone(),
        older_than: None,
    };
    let mut last_partial = Vec::new();
    let mut last_page = None;
    let observed = timeout(Duration::from_secs(8), async {
        loop {
            match reply::<agent_rpc::Conversation>(peer, &request).await {
                Reply::Ok(value) => {
                    let page = agent_rpc::Conversation::decode_output(value).unwrap();
                    assert_eq!(&page.terminal, terminal);
                    assert_eq!(page.provider, AgentProvider::ClaudeCode);
                    let messages: Vec<_> = page
                        .messages
                        .iter()
                        .map(|message| (message.role, message.text.as_str()))
                        .collect();
                    if messages == expected {
                        break page.provider_session;
                    }
                    // Claude can append attachment links after their assistant
                    // record. The completed page still has to contain every
                    // expected message in order.
                    let mut remaining = expected.iter();
                    assert!(
                        messages
                            .iter()
                            .all(|message| remaining.any(|item| item == message)),
                        "unexpected Claude Code transcript: {messages:?}"
                    );
                    last_partial = messages
                        .into_iter()
                        .map(|(role, text)| (role, text.to_owned()))
                        .collect();
                    if title_fixture.is_some() {
                        last_page = Some((page.provider_session, page.older.is_some()));
                    }
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("Claude Code transcript unavailable: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    observed.unwrap_or_else(|_| {
        if let (Some(root), Some((session, older))) = (title_fixture, last_page) {
            eprintln!("Claude title fixture page has an older cursor: {older}");
            describe_title_transcript(root, &session, expected);
        }
        panic!("Claude Code did not publish its exact transcript. Last partial snapshot: {last_partial:?}")
    })
}

fn describe_title_transcript(root: &Path, session: &str, expected: &[(ConversationRole, &str)]) {
    fn identifier(value: &Value) -> Option<&str> {
        value.as_str().filter(|value| {
            value.len() <= 128
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    }

    let path = owned_native_transcript(root, session);
    let limit = 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() as u64 <= limit);
    for (index, line) in bytes
        .split_inclusive(|&byte| byte == b'\n')
        .enumerate()
        .take(128)
    {
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            eprintln!("Claude native record {index}: incomplete or invalid JSON");
            continue;
        };
        let content = &record["message"]["content"];
        let text_parts: Vec<_> = content.as_str().map_or_else(
            || {
                content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str())
                    .collect()
            },
            |text| vec![text],
        );
        let matches: Vec<_> = expected
            .iter()
            .map(|(_, expected)| {
                (
                    text_parts.iter().any(|part| part.trim() == *expected),
                    text_parts.iter().any(|part| part.contains(*expected)),
                )
            })
            .collect();
        let command_prefix = text_parts.first().is_some_and(|part| {
            part.trim_start().starts_with("<local-command-")
                || part.trim_start().starts_with("<command-")
        });
        eprintln!(
            "Claude native record {index}: type={:?} subtype={:?} same_session={} uuid={:?} parent={:?} logical_parent={:?} sidechain={} meta={} compact={} system_prompt={} origin={:?} command_prefix={command_prefix} text_parts={} expected_exact_and_contains={matches:?}",
            identifier(&record["type"]),
            identifier(&record["subtype"]),
            record["sessionId"] == session,
            identifier(&record["uuid"]),
            identifier(&record["parentUuid"]),
            identifier(&record["logicalParentUuid"]),
            record["isSidechain"] == true,
            record["isMeta"] == true,
            record["isCompactSummary"] == true,
            record["promptSource"] == "system",
            identifier(&record["origin"]["kind"]),
            text_parts.len(),
        );
    }
}

async fn wait_activity(peer: &mut Peer, expected: &agent_rpc::ActivityEntry, root: &Path) {
    let observed = timeout(Duration::from_secs(8), async {
        loop {
            let state = retry_rpc::<agent_rpc::Activity>(peer, &(), "reading agent activity").await;
            if state.entries.contains(expected) {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if observed.is_err() {
        let mut log = String::new();
        if let Ok(file) = File::open(root.join("claude-debug"))
            && file.take(128 * 1024).read_to_string(&mut log).is_ok()
        {
            for line in log
                .lines()
                .filter(|line| {
                    line.contains("Hooks:") || line.contains("Hook ") && line.contains("[ERROR]")
                })
                .take(30)
            {
                eprintln!("{line}");
            }
        }
        panic!("Claude Code did not report {:?}", expected.status);
    }
}

async fn retry_rpc<M: RpcMethod>(peer: &mut Peer, params: &M::Params, phase: &str) -> M::Output {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<M>(peer, params).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                failure => panic!("Claude Code fixture failed while {phase}: {failure:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Claude Code fixture timed out while {phase}"))
}

async fn reject_unrelated_hook(root: &Path, socket: &Path) {
    let token_path = root.join("caller-token");
    let token = fs::read_to_string(&token_path).unwrap();
    fs::remove_file(token_path).unwrap();
    let mut hook = Command::new(root.join("cate"))
        .arg("agent-hook")
        .env_clear()
        .env("CATE_SOCKET", socket)
        .env("CATE_TOKEN", token)
        .env("CATE_AGENT_PROVIDER", "claude-code")
        .env("CATE_HOOK_PROVIDER", "claude-code")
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
    assert!(matches!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "cate: API request rejected (Unauthorized)"
            | "cate: runtime refused caller admission or closed the API connection"
    ));
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_reports_an_authenticated_model_turn() {
    run_installed_claude(Scenario::Turn).await;
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_resumes_across_a_runtime_restart() {
    run_installed_claude(Scenario::Resume).await;
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_interrupts_an_interactive_turn() {
    run_installed_claude(Scenario::Interrupt).await;
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_advances_its_queue_after_escape_during_a_streamed_answer() {
    run_installed_claude(Scenario::Escape).await;
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_publishes_its_native_conversation_title() {
    run_installed_claude(Scenario::Title).await;
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_records_its_native_edit() {
    run_installed_claude(Scenario::Edit).await;
}

#[tokio::test]
#[ignore = "requires pinned Claude Code on arm64 macOS"]
async fn installed_claude_records_its_sub_agent_edit() {
    run_installed_claude(Scenario::SubAgentEdit).await;
}

#[derive(Clone, Copy)]
enum Scenario {
    Turn,
    Resume,
    Interrupt,
    Escape,
    Title,
    Edit,
    SubAgentEdit,
}

async fn run_installed_claude(scenario: Scenario) {
    use ConversationRole::{Assistant, User};
    timeout(Duration::from_secs(80), async {
        let interactive = matches!(scenario, Scenario::Interrupt | Scenario::Escape | Scenario::Title);
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        if matches!(scenario, Scenario::Interrupt | Scenario::Escape) {
            install_interrupt_hook_observer(&workspace);
        }
        if matches!(scenario, Scenario::Edit | Scenario::SubAgentEdit) {
            edits::prepare_workspace(&workspace);
        }
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let tools = match scenario {
            Scenario::Edit => "Read,Edit,Write",
            Scenario::SubAgentEdit => "Agent,Read,Edit",
            _ => "",
        };
        let profile = launch_profile(&root, &listener, interactive, tools).await;
        let provider = AgentProvider::ClaudeCode;
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, profile.clone())])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let contracts: Vec<_> = contracts().into_iter().filter(|item| item.provider == provider).collect();
        if matches!(scenario, Scenario::Title) {
            create_title_panel(&mut peer, &epoch).await;
        } else {
            create_panels(&mut peer, epoch.clone(), &contracts).await;
        }
        let catalog = retry_rpc::<terminal_rpc::Sessions>(&mut peer, &(), "reading sessions").await;
        let [owned] = catalog.sessions.as_slice() else { panic!("expected one Claude Code terminal") };
        let mut request = launch(provider, owned.id.clone());
        let prompt = match scenario {
            Scenario::Interrupt | Scenario::Escape => INTERRUPT_PROMPT,
            Scenario::Edit => edits::PROMPT,
            Scenario::SubAgentEdit => edits::SUB_AGENT_PROMPT,
            _ => PROMPT,
        };
        request.prompt = Some(prompt.into());
        let outcome = retry_rpc::<terminal_rpc::LaunchAgent>(&mut peer, &request, "launching Claude Code").await.outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("Claude Code launch failed: {outcome:?}");
        };
        let prompt = format!("Complete this coding task:\n\n{prompt}");
        let mut delegate = String::new();
        let model = timeout(Duration::from_secs(20), async {
            if matches!(scenario, Scenario::SubAgentEdit) {
                let (model, tool) = edits::sub_agent_request(&listener, &prompt).await;
                delegate = tool;
                model
            } else if interactive {
                interactive_model_request(&listener, &prompt).await
            } else if matches!(scenario, Scenario::Edit) {
                edits::initial_request(&listener, &prompt).await
            } else {
                model_request(&listener, &[("user", &prompt)]).await
            }
        })
            .await.expect("Claude Code did not make the fixture model request");
        let activity = agent_rpc::ActivityEntry {
            session: owned.id.clone(), terminal, provider, status: AgentStatus::Running,
        };
        wait_activity(&mut peer, &activity, &root).await;
        reject_unrelated_hook(&root, &config.runtime.socket()).await;
        let first = TerminalResource { session: owned.id.clone(), terminal };
        let mut edit_record = None;
        let provider_session = if matches!(scenario, Scenario::Interrupt) {
            verify_interruption(peer, &first, &activity, model, &prompt, &listener, &config).await;
            None
        } else if matches!(scenario, Scenario::Escape) {
            escape::verify(peer, &first, &activity, model, &prompt, &listener, &config).await;
            None
        } else if matches!(scenario, Scenario::Title) {
            answer_model(model, "msg_01CateFixture", ANSWER).await;
            verify_native_title(&mut peer, &first, &activity, &prompt, &listener, &root).await;
            drop(peer);
            None
        } else if matches!(scenario, Scenario::Edit) {
            edits::apply_edit(&workspace, &listener, model).await;
            wait_activity(&mut peer, &agent_rpc::ActivityEntry { status: AgentStatus::Idle, ..activity }, &root).await;
            let session = verify_transcript(&mut peer, &first, &[(User, &prompt), (Assistant, ANSWER)], None).await;
            finish_terminal(&mut peer, epoch, terminal).await;
            edit_record = Some(edits::verify_record(&mut peer, &first, &session).await);
            drop(peer);
            None
        } else if matches!(scenario, Scenario::SubAgentEdit) {
            edits::apply_sub_agent_edit(&workspace, &listener, model, &delegate).await;
            wait_activity(&mut peer, &agent_rpc::ActivityEntry { status: AgentStatus::Idle, ..activity }, &root).await;
            let session = verify_transcript(&mut peer, &first, &[(User, &prompt), (Assistant, ANSWER)], None).await;
            finish_terminal(&mut peer, epoch, terminal).await;
            edits::verify_sub_agent_record(&mut peer, &first, &session).await;
            drop(peer);
            None
        } else {
            answer_model(model, "msg_01CateFixture", ANSWER).await;
            wait_activity(&mut peer, &agent_rpc::ActivityEntry { status: AgentStatus::Idle, ..activity }, &root).await;
            let session = verify_transcript(&mut peer, &first, &[(User, &prompt), (Assistant, ANSWER)], None).await;
            let usage = retry_rpc::<agent_rpc::LiveUsage>(&mut peer, &first, "reading live usage").await;
            assert!(usage.valid());
            assert_eq!(usage.models, [agent_rpc::LiveUsageModel {
                model: MODEL.into(),
                uncached_input: 10,
                cache_read: 0,
                cache_write: 0,
                output: 6,
                reasoning: 0,
            }]);
            let historical = retry_rpc::<agent_rpc::HistoricalUsage>(
                &mut peer,
                &agent_rpc::HistoricalUsageRequest {
                    provider: AgentProvider::ClaudeCode,
                    end_day: jiff::Timestamp::now().as_second().div_euclid(86_400) + 1,
                    days: 2,
                    boundaries_ms: None,
                    scan: None,
                },
                "reading historical usage",
            ).await;
            let agent_rpc::HistoricalUsageReply::Complete { buckets, .. } = historical else {
                panic!("one Claude Code conversation did not fit in one usage request");
            };
            assert_eq!(buckets.len(), 1);
            assert_eq!(buckets[0].tokens, usage.models[0]);
            finish_terminal(&mut peer, epoch, terminal).await;
            drop(peer);
            Some(session)
        };
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        match scenario {
            Scenario::Resume => {
                verify_resumed_turn(&config, profile, &listener, &root, &first, &provider_session.unwrap(), &prompt).await;
                println!("pinned Claude Code resumed the same native conversation across a runtime restart and carried history into a follow-up turn");
            }
            Scenario::Turn => println!("pinned Claude Code reported an authenticated turn, exposed matching live and historical token usage, rejected an unrelated relay, and exited its owned PTY cleanly"),
            Scenario::Interrupt => println!("pinned Claude Code canceled its live request, kept the follow-up queued, and advanced the queue on the same PTY after authenticated completion with the workspace client disconnected"),
            Scenario::Escape => println!("pinned Claude Code wrote its interrupt marker after Escape during a streamed answer, and Cate ended the turn from that marker and submitted the queued follow-up"),
            Scenario::Title => println!("pinned Claude Code persisted its native title and Cate published the same title with the authenticated conversation and terminal caption"),
            Scenario::SubAgentEdit => println!("pinned Claude Code delegated to a sub-agent whose native Edit Cate recorded once in Review for the parent conversation"),
            Scenario::Edit => {
                let record = edit_record.expect("native edit record before runtime restart");
                let runtime = config.start_local_terminals().await.unwrap();
                assert_ne!(runtime.endpoint().epoch(), &first.session.epoch);
                let (stop, stopped) = oneshot::channel();
                let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
                let mut peer = Peer::open(&config).await;
                assert_eq!(edits::verify_record(&mut peer, &first, &record.conversation).await, record);
                drop(peer);
                stop.send(()).unwrap();
                serving.await.unwrap().unwrap();
                println!("pinned Claude Code applied its native Edit and Cate retained the exact authenticated Review record and fragment across runtime restart");
            }
        }
    }).await.expect("installed Claude Code fixture deadline");
}

async fn create_title_panel(peer: &mut Peer, epoch: &EpochId) {
    let applied = peer
        .call::<document_rpc::Apply>(&DocumentMutation {
            epoch: epoch.clone(),
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("provider-contracts").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel(AgentProvider::ClaudeCode),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: TERMINAL_DEFINITION.default_title.into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        })
        .await;
    assert!(
        matches!(applied, DocumentRpcResult::Value(_)),
        "{applied:?}"
    );
}

async fn verify_native_title(
    peer: &mut Peer,
    terminal: &TerminalResource,
    activity: &agent_rpc::ActivityEntry,
    prompt: &str,
    listener: &TcpListener,
    root: &Path,
) {
    use ConversationRole::{Assistant, User};

    let observe = async {
        wait_activity(
            peer,
            &agent_rpc::ActivityEntry {
                status: AgentStatus::Idle,
                ..activity.clone()
            },
            root,
        )
        .await;
        let session = verify_transcript(
            peer,
            terminal,
            &[(User, prompt), (Assistant, ANSWER)],
            Some(root),
        )
        .await;
        let transcript = owned_native_transcript(root, &session);
        let request = agent_rpc::ConversationRequest {
            terminal: terminal.clone(),
            older_than: None,
        };
        let baseline =
            retry_rpc::<agent_rpc::Conversation>(peer, &request, "reading the title fixture page")
                .await;

        let mut kinds = BTreeMap::new();
        let observed = timeout(Duration::from_secs(8), async {
            loop {
                if native_title_record(&transcript, &session, &mut kinds) {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(
            observed.is_ok(),
            "Claude Code emitted no matching native title record. Title record types: {kinds:?}"
        );

        let id = panel(AgentProvider::ClaudeCode);
        timeout(Duration::from_secs(5), async {
            loop {
                let DocumentRpcResult::Value(document) =
                    peer.call::<document_rpc::Snapshot>(&()).await
                else {
                    panic!("workspace title comparison has no document snapshot")
                };
                if document.document.panels[&id].title == CLAUDE_TITLE {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("verified Claude title did not reach the eligible terminal caption");

        let update = retry_rpc::<agent_rpc::PollConversation>(
            peer,
            &agent_rpc::ConversationPoll {
                terminal: terminal.clone(),
                after: None,
            },
            "observing the Claude conversation title",
        )
        .await;
        let agent_rpc::ConversationUpdate::Snapshot { snapshot, .. } = update else {
            panic!("initial Claude title observation must deliver a snapshot")
        };
        assert_eq!(snapshot.provider_title.as_deref(), Some(CLAUDE_TITLE));
        assert_eq!(snapshot.generation, baseline.generation);
        assert!(snapshot.page.as_ref() == Some(&baseline));
    };
    tokio::select! {
        () = observe => {}
        () = async {
            loop {
                let (client, request) = next_model_request(listener).await;
                answer_title_request(client, &model_messages(&request), prompt).await;
            }
        } => unreachable!("title fixture model service ended before its observations"),
    }
}

fn owned_native_transcript(root: &Path, session: &str) -> PathBuf {
    assert!(
        session.len() == 36
            && session
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    );
    let file = format!("{session}.jsonl");
    let paths = fs::read_dir(root.join("config/projects"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.path().join(&file))
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()))
        .collect::<Vec<_>>();
    let [path] = paths.as_slice() else {
        panic!("authenticated Claude Code session does not own exactly one native transcript");
    };
    path.clone()
}

fn native_title_record(path: &Path, session: &str, kinds: &mut BTreeMap<String, bool>) -> bool {
    let limit = 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() as u64 <= limit);
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        if line.last() != Some(&b'\n') {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(kind) = record["type"]
            .as_str()
            .filter(|kind| kind.contains("title"))
        else {
            continue;
        };
        let matches_session = record["sessionId"] == session;
        kinds.insert(kind.to_owned(), matches_session);
        if kind == "ai-title" && matches_session && record["aiTitle"] == CLAUDE_TITLE {
            return true;
        }
    }
    false
}

async fn verify_interruption(
    mut peer: Peer,
    target: &TerminalResource,
    activity: &agent_rpc::ActivityEntry,
    mut model: TcpStream,
    prompt: &str,
    listener: &TcpListener,
    config: &EngineConfig,
) {
    use ConversationRole::{Assistant, User};

    let workspace = config.runtime.workspace();
    let root = workspace.parent().expect("private fixture root");
    let original = verify_transcript(&mut peer, target, &[(User, prompt)], None).await;
    let transcript = owned_native_transcript(root, &original);
    let initial_hooks = timeout(Duration::from_secs(3), async {
        loop {
            let hooks = observed_interrupt_hooks(root, &original, &transcript);
            if hooks.len() >= 2 {
                break hooks;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("private native Claude hook observer did not record the held turn");
    assert_eq!(initial_hooks, ["SessionStart", "UserPromptSubmit"]);
    let queue =
        retry_rpc::<agent_rpc::TerminalPrompts>(&mut peer, target, "reading the queue").await;
    assert!(queue.terminal == *target && queue.prompts.is_empty());
    assert!(queue.text_files);
    assert_eq!(queue.attachment_checkout.as_deref(), workspace.to_str());
    let attachment = workspace.join("fixture.txt");
    fs::write(&attachment, "original Claude fixture bytes").unwrap();
    let queued = retry_rpc::<agent_rpc::ChangeTerminalPrompt>(
        &mut peer,
        &TerminalPromptChange {
            terminal: target.clone(),
            expected_revision: queue.revision,
            action: PromptAction::EnqueueWithFiles {
                text: FOLLOW_UP.into(),
                files: vec!["fixture.txt".into()],
            },
        },
        "queueing the follow-up",
    )
    .await;
    let [pending] = queued.prompts.as_slice() else {
        panic!("Claude Code did not retain the follow-up");
    };
    assert!(queued.terminal == *target && queued.revision > queue.revision);
    assert_eq!(pending.text, FOLLOW_UP);
    assert_eq!(pending.state, PromptState::Queued);
    assert_eq!(pending.files, 1);
    fs::write(attachment, "changed after enqueue").unwrap();
    retry_rpc::<agent_rpc::Interrupt>(&mut peer, target, "interrupting the model turn").await;
    let disconnected = timeout(Duration::from_secs(8), model.read(&mut [0; 1]))
        .await
        .expect("Claude Code did not cancel its pending model connection after Interrupt");
    assert!(
        matches!(disconnected, Ok(0))
            || disconnected.as_ref().is_err_and(|error| {
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
                )
            }),
        "Claude Code sent unexpected data on the held connection: {disconnected:?}"
    );
    let sessions =
        retry_rpc::<terminal_rpc::Sessions>(&mut peer, &(), "reading live sessions").await;
    assert!(sessions.sessions.iter().any(|session| {
        session.id == target.session
            && session.terminal == Some(target.terminal)
            && session.state == terminal_rpc::SessionState::Running
    }));

    // Observe native hooks and the admitted queue independently of TCP EOF.
    sleep(Duration::from_secs(1)).await;
    let after_escape = observed_interrupt_hooks(root, &original, &transcript);
    assert_eq!(
        after_escape, initial_hooks,
        "native Claude hooks after Escape during the held request"
    );
    println!("native Claude hooks after Escape during the held request: {after_escape:?}");
    let after =
        retry_rpc::<agent_rpc::TerminalPrompts>(&mut peer, target, "reading the held queue").await;
    assert!(after == queued);
    let observed =
        retry_rpc::<agent_rpc::Activity>(&mut peer, &(), "reading interrupted activity").await;
    assert!(observed.entries.contains(activity));

    // Claude restores the interrupted draft. Ctrl-U replaces the last line
    // while leaving the launch wrapper's earlier lines in the prompt editor.
    let wrapped_recovery = format!("Complete this coding task:\n\n{RECOVERY_PROMPT}");
    let mut bytes = vec![0x15];
    bytes.extend_from_slice(RECOVERY_PROMPT.as_bytes());
    bytes.push(b'\r');
    let accepted = bytes.len() as u32;
    let input = terminal_rpc::TerminalCommand {
        epoch: target.session.epoch.clone(),
        sequence: 1,
        terminal: target.terminal,
        action: terminal_rpc::TerminalAction::Input { bytes },
    };
    let ack =
        retry_rpc::<terminal_rpc::Control>(&mut peer, &input, "submitting a manual turn").await;
    assert!(ack.matches(&input));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input { accepted },
    );
    let (recovery, recovery_prompt) = timeout(
        Duration::from_secs(12),
        interactive_request_matching(listener, prompt, |messages, request| {
            assert!(attachment_path(request).is_none());
            [RECOVERY_PROMPT, wrapped_recovery.as_str()]
                .into_iter()
                .find(|expected| messages == [("user", *expected)])
        }),
    )
    .await
    .expect("the Claude Code manual turn did not reach the model");
    let before =
        retry_rpc::<agent_rpc::TerminalPrompts>(&mut peer, target, "reading the active queue")
            .await;
    assert!(before == queued);

    // The queue belongs to the runtime even after the only workspace client disconnects.
    drop(peer);
    answer_model(recovery, "msg_04CateFixture", RECOVERY_ANSWER).await;

    let (follow_up, staged) = timeout(
        Duration::from_secs(12),
        interactive_request_matching(listener, prompt, |messages, request| {
            (messages
                == [
                    ("user", recovery_prompt),
                    ("assistant", RECOVERY_ANSWER),
                    ("user", FOLLOW_UP),
                ])
            .then(|| {
                attachment_path(request)
                    .expect("authenticated Claude Code prompt hook attachment context")
            })
        }),
    )
    .await
    .expect("the Claude Code follow-up did not advance with the workspace client disconnected");
    let mut peer = Peer::open(config).await;
    wait_activity(&mut peer, activity, root).await;
    let consumed =
        retry_rpc::<agent_rpc::TerminalPrompts>(&mut peer, target, "reading the advanced queue")
            .await;
    assert!(consumed.terminal == *target && consumed.revision > queued.revision);
    assert!(consumed.prompts.is_empty());
    assert!(staged.starts_with(config.runtime.data_root()));
    assert_eq!(
        fs::read_to_string(&staged).unwrap(),
        "original Claude fixture bytes"
    );
    answer_model(follow_up, "msg_05CateFixture", FOLLOW_UP_ANSWER).await;
    wait_activity(
        &mut peer,
        &agent_rpc::ActivityEntry {
            status: AgentStatus::Idle,
            ..activity.clone()
        },
        root,
    )
    .await;
    assert!(!staged.exists());
    let continued = verify_transcript(
        &mut peer,
        target,
        &[
            (User, prompt),
            (User, recovery_prompt),
            (Assistant, RECOVERY_ANSWER),
            (User, FOLLOW_UP),
            (Assistant, FOLLOW_UP_ANSWER),
        ],
        None,
    )
    .await;
    assert_eq!(continued, original);
    let completed_hooks = timeout(Duration::from_secs(3), async {
        loop {
            let hooks = observed_interrupt_hooks(root, &original, &transcript);
            if hooks
                .iter()
                .filter(|event| event.as_str() == "Stop")
                .count()
                >= 2
            {
                break hooks;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("native Claude hook observer did not record normal completion after recovery");
    assert_eq!(
        completed_hooks,
        [
            "SessionStart",
            "UserPromptSubmit",
            "UserPromptSubmit",
            "Stop",
            "UserPromptSubmit",
            "Stop"
        ]
    );
    println!("native Claude hooks after the completed recovery and follow-up: {completed_hooks:?}");
    verify_native_clear(&mut peer, target, root, &original, &transcript, listener).await;
}

async fn verify_native_clear(
    peer: &mut Peer,
    target: &TerminalResource,
    root: &Path,
    original_session: &str,
    original_transcript: &Path,
    listener: &TcpListener,
) {
    use ConversationRole::{Assistant, User};
    use agent_rpc::{ConversationPoll, ConversationUpdate, PollConversation};

    let mut poll = ConversationPoll {
        terminal: target.clone(),
        after: None,
    };
    let ConversationUpdate::Snapshot { revision, snapshot } =
        retry_rpc::<PollConversation>(peer, &poll, "reading the conversation before clear").await
    else {
        panic!("initial Claude conversation observation must deliver a snapshot");
    };
    let old = snapshot.page.expect("Claude conversation before clear");
    assert_eq!(old.provider_session, original_session);
    assert!(!old.messages.is_empty());
    poll.after = Some(revision);

    let command = terminal_rpc::TerminalCommand {
        epoch: target.session.epoch.clone(),
        sequence: 1,
        terminal: target.terminal,
        action: terminal_rpc::TerminalAction::Input {
            bytes: b"/clear\r".to_vec(),
        },
    };
    let ack = retry_rpc::<terminal_rpc::Control>(peer, &command, "clearing Claude Code").await;
    assert!(ack.matches(&command));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input { accepted: 7 }
    );
    timeout(Duration::from_secs(8), async {
        loop {
            match retry_rpc::<PollConversation>(peer, &poll, "observing the cleared conversation")
                .await
            {
                ConversationUpdate::Snapshot { revision, snapshot } => {
                    poll.after = Some(revision);
                    assert_eq!(&snapshot.terminal, target);
                    if snapshot.generation > old.generation
                        && snapshot
                            .page
                            .as_ref()
                            .is_none_or(|page| page.messages.is_empty())
                    {
                        assert!(snapshot.provider_title.is_none());
                        break;
                    }
                }
                ConversationUpdate::Patch { revision, .. } => poll.after = Some(revision),
                ConversationUpdate::Unchanged { .. } => {}
            }
        }
    })
    .await
    .expect("native Claude /clear did not retire the old conversation");

    let next = terminal_rpc::TerminalCommand {
        sequence: 2,
        action: terminal_rpc::TerminalAction::Input {
            bytes: format!("{PROMPT}\r").into_bytes(),
        },
        ..command
    };
    let ack =
        retry_rpc::<terminal_rpc::Control>(peer, &next, "typing into the cleared conversation")
            .await;
    assert!(ack.matches(&next));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input {
            accepted: (PROMPT.len() + 1) as u32
        }
    );
    let response = timeout(
        Duration::from_secs(10),
        interactive_model_request(listener, PROMPT),
    )
    .await
    .expect("Claude did not send a fresh model request after clear");
    answer_model(response, "msg_06CateFixture", ANSWER).await;
    let fresh_session =
        verify_transcript(peer, target, &[(User, PROMPT), (Assistant, ANSWER)], None).await;
    let fresh_transcript = owned_native_transcript(root, &fresh_session);
    let workspace = root.join("p");
    let hooks = observed_hooks(root);
    let end = hooks
        .iter()
        .position(|hook| {
            hook["hook_event_name"] == "SessionEnd"
                && hook["session_id"] == original_session
                && hook["reason"] == "clear"
                && hook["cwd"] == workspace.to_str().unwrap()
                && hook["transcript_path"] == original_transcript.to_str().unwrap()
        })
        .expect("native Claude SessionEnd with the exact clear reason and prior session");
    assert!(
        hooks[end + 1..].iter().any(|hook| {
            hook["hook_event_name"] == "SessionStart"
                && hook["source"] == "clear"
                && hook["session_id"] == fresh_session
                && hook["cwd"] == workspace.to_str().unwrap()
                && hook["transcript_path"] == fresh_transcript.to_str().unwrap()
        }),
        "native Claude SessionStart must identify the cleared conversation"
    );
    println!(
        "pinned Claude Code cleared its authenticated conversation and started a fresh model turn on the same owned PTY"
    );
}

async fn finish_terminal(peer: &mut Peer, epoch: EpochId, terminal: u64) {
    let command = terminal_rpc::TerminalCommand {
        epoch,
        sequence: 1,
        terminal,
        action: terminal_rpc::TerminalAction::Input {
            bytes: b"fixture complete\r".to_vec(),
        },
    };
    let ack = retry_rpc::<terminal_rpc::Control>(peer, &command, "releasing the held PTY").await;
    assert!(ack.matches(&command));
    timeout(Duration::from_secs(8), async {
        loop {
            let catalog = retry_rpc::<terminal_rpc::List>(peer, &(), "reading terminal exit").await;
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
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Claude Code did not exit its owned PTY");
}

async fn verify_resumed_turn(
    config: &EngineConfig,
    profile: AgentLaunchProfile,
    listener: &TcpListener,
    root: &Path,
    first: &TerminalResource,
    provider_session: &str,
    prompt: &str,
) {
    use ConversationRole::{Assistant, User};
    let provider = AgentProvider::ClaudeCode;
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    assert_ne!(epoch, first.session.epoch);
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(config).await;
    let catalog =
        retry_rpc::<terminal_rpc::Sessions>(&mut peer, &(), "reading restored sessions").await;
    let [restored] = catalog.sessions.as_slice() else {
        panic!("expected one restored Claude Code terminal")
    };
    assert_eq!(restored.id.panel, first.session.panel);
    assert_eq!(restored.id.epoch, epoch);
    assert_eq!(restored.state, terminal_rpc::SessionState::Exited);
    assert!(restored.can_resume_agent);
    let terminals =
        retry_rpc::<terminal_rpc::List>(&mut peer, &(), "reading the restored cursor").await;
    let restored_terminal = restored.terminal.expect("restored session has a terminal");
    let source = terminals
        .terminals
        .into_iter()
        .find(|terminal| terminal.cursor.terminal == restored_terminal)
        .expect("missing restored terminal")
        .cursor;
    let request = terminal_rpc::ResumeAgentRequest {
        session: restored.id.clone(),
        source,
        operation: 1,
    };
    let resumed =
        retry_rpc::<terminal_rpc::ResumeAgent>(&mut peer, &request, "resuming Claude Code").await;
    assert!(resumed.matches(&request));
    let terminal_rpc::LaunchOutcome::Started { terminal } = resumed.outcome else {
        panic!("Claude Code resume failed: {resumed:?}");
    };
    assert_ne!(terminal, restored_terminal);
    let model = timeout(
        Duration::from_secs(20),
        model_request(
            listener,
            &[("user", prompt), ("assistant", ANSWER), ("user", FOLLOW_UP)],
        ),
    )
    .await
    .expect("resumed Claude Code did not make the follow-up model request");
    let activity = agent_rpc::ActivityEntry {
        session: restored.id.clone(),
        terminal,
        provider,
        status: AgentStatus::Running,
    };
    wait_activity(&mut peer, &activity, root).await;
    answer_model(model, "msg_02CateFixture", FOLLOW_UP_ANSWER).await;
    wait_activity(
        &mut peer,
        &agent_rpc::ActivityEntry {
            status: AgentStatus::Idle,
            ..activity
        },
        root,
    )
    .await;
    let target = TerminalResource {
        session: restored.id.clone(),
        terminal,
    };
    let continued_session = verify_transcript(
        &mut peer,
        &target,
        &[
            (User, prompt),
            (Assistant, ANSWER),
            (User, FOLLOW_UP),
            (Assistant, FOLLOW_UP_ANSWER),
        ],
        None,
    )
    .await;
    assert_eq!(continued_session, provider_session);
    finish_terminal(&mut peer, epoch, terminal).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}
