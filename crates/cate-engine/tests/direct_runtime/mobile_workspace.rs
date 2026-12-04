use super::*;
use cate_client::{DocumentBulkKind, DocumentConnectionState, TrustState};
use cate_mobile::{
    MobileDirectInvitation, MobileDirectPairing, MobileDirectTransport, MobileNavigation,
    MobileWorkspace, MobileWorkspaceControl,
};
use cate_protocol::{terminal_rpc as terminal, terminal_screen::Size};
use std::num::NonZeroU64;

async fn connect_mobile(
    endpoint: SocketAddr,
    runtime: &DirectIdentity,
    device: &DirectIdentity,
) -> io::Result<MobileDirectTransport> {
    MobileDirectTransport::connect(
        loopback(),
        device,
        *runtime.public_key(),
        endpoint,
        VersionInfo::default(),
        declare(device),
        Instant::now() + WAIT,
    )
    .await
}

async fn exchange(transport: &mut MobileDirectTransport, requests: Vec<Message>) -> Vec<Message> {
    let count = requests.len();
    transport
        .send(requests, Instant::now() + WAIT)
        .await
        .unwrap();
    let mut replies = Vec::new();
    for _ in 0..count {
        let reply = transport.receive(Instant::now() + WAIT).await.unwrap();
        assert!(matches!(reply, Message::Response { .. }));
        replies.push(reply);
    }
    replies
}

async fn mobile_rpc<M: RpcMethod>(
    transport: &mut MobileDirectTransport,
    id: u64,
    params: &M::Params,
) -> M::Output {
    let replies = exchange(transport, vec![M::request(id, params).unwrap()]).await;
    let [
        Message::Response {
            id: response,
            reply: Reply::Ok(value),
        },
    ] = replies.as_slice()
    else {
        panic!(
            "expected admitted mobile response for {}: {replies:?}",
            M::SPEC.name
        );
    };
    assert_eq!(*response, id);
    M::decode_output(value.clone()).unwrap()
}

async fn mutate_swift_fixture_panel(
    writer: &mut Peer<UnixStream>,
    counter: u64,
    operation: Operation,
    discard: Option<PanelId>,
) {
    mutate_swift_fixture_panels(writer, counter, vec![operation], discard).await;
}

async fn mutate_swift_fixture_panels(
    writer: &mut Peer<UnixStream>,
    counter: u64,
    operations: Vec<Operation>,
    discard: Option<PanelId>,
) {
    mutate_swift_fixture_document(writer, "swift-fixture-writer", counter, operations, discard)
        .await;
}

async fn mutate_swift_fixture_document(
    writer: &mut Peer<UnixStream>,
    client: &str,
    counter: u64,
    operations: Vec<Operation>,
    discard: Option<PanelId>,
) {
    let snapshot = writer.snapshot().await;
    let change = DocumentMutation {
        epoch: snapshot.epoch,
        base_sequence: snapshot.sequence,
        key: OperationKey {
            client: ClientId::new(client).unwrap(),
            counter,
        },
        batch: Batch {
            operations,
            discard: discard.into_iter().collect(),
        },
    };
    let result = writer.call::<document::Apply>(&change).await;
    assert!(
        matches!(result, document::DocumentRpcResult::Value(_)),
        "document update {counter} failed: {result:?}",
    );
}

fn prepare_swift_fixture_repository(root: &Path) -> String {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(root)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "private Swift fixture Git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr),
        );
        output.stdout
    };
    git(&["init", "-b", "main"]);
    fs::write(root.join("note.txt"), "Private mobile worktree fixture\n").unwrap();
    git(&["add", "--", "note.txt"]);
    git(&[
        "-c",
        "user.name=Cate Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-m",
        "Foundation for the mobile worktree",
    ]);
    String::from_utf8(git(&["rev-parse", "HEAD"]))
        .unwrap()
        .trim_end()
        .to_owned()
}

async fn set_swift_fixture_trust(writer: &mut Peer<UnixStream>, trusted: bool) {
    let current = writer.call::<trust::Snapshot>(&()).await;
    let updated = writer
        .call::<trust::Change>(&trust::TrustChange {
            expected: current.cursor,
            trusted,
        })
        .await;
    assert!(updated.decided && updated.trusted == trusted);
}

async fn launch_swift_fixture_terminal(
    writer: &mut Peer<UnixStream>,
    panel: &PanelId,
    next: &Path,
    history: &Path,
    exit: &Path,
    trace: &Path,
) {
    let catalog = writer.call::<terminal::Sessions>(&()).await;
    let session = catalog
        .sessions
        .into_iter()
        .find(|session| &session.id.panel == panel)
        .expect("fixture Terminal panel has a session");
    let request = terminal::LaunchRequest {
        session: session.id,
        operation: 1,
        program: FilePath::Utf8("/bin/sh".into()),
        args: vec![
            "-c".into(),
            r#"/bin/stty -echo -icanon -icrnl -inlcr -igncr min 1 time 0 || exit 1
verify_no_extra_input() {
    /bin/stty min 0 time 1 || exit 1
    extra=$(/bin/dd bs=1 count=1 2>/dev/null | /usr/bin/wc -c)
    /bin/stty min 1 time 0 || exit 1
    [ "$extra" -eq 0 ]
}
printf '  MOBILE-FIRST\tTAIL \033[8mHIDDEN-MARKER界\033[28m END\n'
while [ ! -f "$CATE_MOBILE_TERMINAL_NEXT" ]; do /bin/sleep 0.05; done
printf 'MOBILE-SECOND [x]\n'
while [ ! -f "$CATE_MOBILE_TERMINAL_HISTORY" ]; do /bin/sleep 0.05; done
printf '%s\n' MOBILE-ROW-1 MOBILE-ROW-2 MOBILE-ROW-3 MOBILE-ROW-4 'MOBILE-ROW-5 x' 'MOBILE-ROW-6 [x]'
expected='  café λ \  '
printf 'waiting-for-committed-text (%s bytes)\n' "${#expected}" >> "$CATE_MOBILE_TERMINAL_TRACE"
received=$(/bin/dd bs=1 count="${#expected}" 2>/dev/null)
if [ "$received" != "$expected" ]; then
    printf 'committed-text-mismatch (%s bytes)\n' "${#received}" >> "$CATE_MOBILE_TERMINAL_TRACE"
    printf 'MOBILE-TEXT-MISMATCH\n'
    exit 1
fi
if ! verify_no_extra_input; then
    printf 'extra-input-before-enter\n' >> "$CATE_MOBILE_TERMINAL_TRACE"
    printf 'MOBILE-INPUT-EARLY\n'
    exit 1
fi
printf 'committed-text-exact\n' >> "$CATE_MOBILE_TERMINAL_TRACE"
printf 'MOBILE-TEXT-EXACT\n'
received=$(/bin/dd bs=1 count=1 2>/dev/null)
[ "$received" = "$(printf '\r')" ] || { printf 'MOBILE-ENTER-MISMATCH\n'; exit 1; }
printf 'MOBILE-ENTER-EXACT\n\033[?2004hMOBILE-PASTE-READY\n'
expected=$(printf '\033[200~  café\rλ\r界\rend\t \033[201~')
received=$(/bin/dd bs=1 count="${#expected}" 2>/dev/null)
[ "$received" = "$expected" ] || { printf 'MOBILE-PASTE-MISMATCH\n'; exit 1; }
verify_no_extra_input || { printf 'MOBILE-PASTE-EXTRA\n'; exit 1; }
printf 'MOBILE-PASTE-EXACT\n'
expected=$(printf '\t\033\033[H\033[F\033[5~\033[6~\033[3~')
received=$(/bin/dd bs=1 count="${#expected}" 2>/dev/null)
[ "$received" = "$expected" ] || { printf 'MOBILE-KEY-MISMATCH\n'; exit 1; }
verify_no_extra_input || { printf 'MOBILE-KEY-EXTRA\n'; exit 1; }
printf '\033[?1hMOBILE-APP-CURSOR-READY\n'
expected=$(printf '\033OH\033OF')
received=$(/bin/dd bs=1 count="${#expected}" 2>/dev/null)
[ "$received" = "$expected" ] || { printf 'MOBILE-APP-CURSOR-MISMATCH\n'; exit 1; }
verify_no_extra_input || { printf 'MOBILE-APP-CURSOR-EXTRA\n'; exit 1; }
printf '\033[?1l\033[>11uMOBILE-KITTY-READY\n'
expected=$(printf '\033[9;1:1u\033[9;1:3u\033[27;1:1u\033[27;1:3u\033[1;1:1H\033[1;1:3H\033[1;1:1F\033[1;1:3F\033[5;1:1~\033[5;1:3~\033[6;1:1~\033[6;1:3~\033[3;1:1~\033[3;1:3~')
received=$(/bin/dd bs=1 count="${#expected}" 2>/dev/null)
[ "$received" = "$expected" ] || { printf 'MOBILE-KITTY-MISMATCH\n'; exit 1; }
verify_no_extra_input || { printf 'MOBILE-KITTY-EXTRA\n'; exit 1; }
printf 'MOBILE-KITTY-EXACT\n'
while [ ! -f "$CATE_MOBILE_TERMINAL_EXIT" ]; do /bin/sleep 0.05; done"#
                .into(),
        ],
        environment: [
            ("LC_ALL".into(), "C".into()),
            (
                "CATE_MOBILE_TERMINAL_NEXT".into(),
                next.to_str().unwrap().into(),
            ),
            (
                "CATE_MOBILE_TERMINAL_HISTORY".into(),
                history.to_str().unwrap().into(),
            ),
            (
                "CATE_MOBILE_TERMINAL_EXIT".into(),
                exit.to_str().unwrap().into(),
            ),
            (
                "CATE_MOBILE_TERMINAL_TRACE".into(),
                trace.to_str().unwrap().into(),
            ),
        ]
        .into(),
        size: Size {
            rows: 6,
            cols: 48,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 24,
        palette: terminal::LaunchPalette {
            ansi: [[0; 3]; 16],
            foreground: [255; 3],
            background: [0; 3],
            cursor: [255; 3],
        },
    };
    let reply = writer.call::<terminal::Launch>(&request).await;
    assert!(reply.matches(&request));
    assert!(matches!(
        reply.outcome,
        terminal::LaunchOutcome::Started { .. }
    ));
}

fn swift_fixture_kiro_directory(home: &Path, workspace: &Path) -> std::path::PathBuf {
    let bucket = cate_foundation::sha256_hex(workspace.as_os_str().as_encoded_bytes());
    home.join("sessions")
        .join(&bucket[..16])
        .join("mobile-kiro")
}

fn swift_fixture_kiro_profile(root: &Path, workspace: &Path) -> cate_engine::AgentLaunchProfile {
    use std::{io::Write, os::unix::fs::PermissionsExt};

    let executable = root.join("kiro-cli");
    fs::write(
        &executable,
        b"#!/bin/sh\n/bin/stty -echo -icanon -isig -icrnl -inlcr -igncr min 1 time 0 || exit 1\nexec \"$CATE_TEST_MOBILE_CONVERSATION_EXECUTABLE\" --ignored --exact mobile_workspace::swift_kiro_conversation_fixture --nocapture\n",
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let home = root.join("kiro-data");
    let directory = swift_fixture_kiro_directory(&home, workspace);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("session.json"),
        serde_json::json!({
            "schemaVersion": "1.0.0",
            "dataModelVersion": 1,
            "id": "mobile-kiro",
            "workspacePaths": [workspace],
            "title": "Mobile Kiro conversation",
        })
        .to_string(),
    )
    .unwrap();
    let mut transcript = fs::File::create(directory.join("messages.jsonl")).unwrap();
    for index in 1..=18 {
        for entry in [
            serde_json::json!({"type": "user", "content": format!("Fixture prompt {index:02}")}),
            serde_json::json!({
                "type": "assistant", "operationType": "Say", "executionId": format!("reply-{index:02}"),
                "content": format!("Fixture reply {index:02}"),
            }),
        ] {
            writeln!(transcript, "{}", serde_json::json!({"payload": entry})).unwrap();
        }
    }
    cate_engine::AgentLaunchProfile {
        executable,
        environment: [
            (
                "KIRO_HOME".into(),
                fs::canonicalize(home).unwrap().to_str().unwrap().into(),
            ),
            (
                "CATE_TEST_MOBILE_CONVERSATION_EXECUTABLE".into(),
                std::env::current_exe().unwrap().to_str().unwrap().into(),
            ),
        ]
        .into(),
        hook_bridge: None,
    }
}

fn swift_fixture_codex_profile(root: &Path, workspace: &Path) -> cate_engine::AgentLaunchProfile {
    use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};

    fs::create_dir(root).unwrap();
    let canonical = root.canonicalize().unwrap();
    let root = canonical.as_path();
    let home = root.join("home");
    fs::create_dir_all(home.join("sessions")).unwrap();
    let transcript = home.join("sessions/rollout-cate-fixture-session.jsonl");
    let executable = root.join("codex");
    let bridge = root.join("hook");
    fs::write(
        &executable,
        include_str!("../../../../fixtures/agents/codex-resume-fixture.sh"),
    )
    .unwrap();
    fs::write(
        &bridge,
        b"#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = agent-hook ] || exit 1\nexec \"$CATE_TEST_MOBILE_RESUME_EXECUTABLE\" --ignored --exact mobile_workspace::swift_codex_resume_hook_fixture --nocapture > \"$CATE_PROVIDER_FIXTURE/hook.log\" 2>&1\n",
    )
    .unwrap();
    for path in [&executable, &bridge] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let header = serde_json::json!({
        "type": "session_meta",
        "payload": { "id": "fixture-session", "cwd": workspace.canonicalize().unwrap() }
    });
    fs::write(root.join("header"), format!("{header}\n")).unwrap();
    let hook = serde_json::json!({
        "hook_event_name": "SessionStart",
        "source": "startup",
        "session_id": "fixture-session",
        "transcript_path": transcript,
    });
    fs::write(root.join("payload"), hook.to_string()).unwrap();
    let fixture_binary = std::env::current_exe().unwrap();
    let mut environment: BTreeMap<String, String> = [
        ("CATE_PROVIDER_FIXTURE", root),
        ("CATE_PROVIDER_BRIDGE", bridge.as_path()),
        ("CATE_PROVIDER_TRANSCRIPT", transcript.as_path()),
        (
            "CATE_TEST_MOBILE_RESUME_EXECUTABLE",
            fixture_binary.as_path(),
        ),
        ("CODEX_HOME", home.as_path()),
        ("HOME", home.as_path()),
    ]
    .into_iter()
    .map(|(key, path)| (key.into(), path.to_str().unwrap().into()))
    .collect();
    environment.insert(
        "CATE_PROVIDER_EXPECT_RESUMED_INPUT".into(),
        "MOBILE RESUME INPUT".into(),
    );
    cate_engine::AgentLaunchProfile {
        executable,
        environment,
        hook_bridge: Some(bridge),
    }
}

async fn swift_fixture_call_retry_capacity<M: RpcMethod>(
    peer: &mut Peer<UnixStream>,
    params: &M::Params,
) -> Result<M::Output, String> {
    let deadline = Instant::now() + WAIT;
    let mut delay = Duration::from_millis(25);
    loop {
        let frame = tokio::time::timeout_at(deadline, async {
            peer.send::<M>(params).await?;
            peer.reader.next_frame().await
        })
        .await
        .map_err(|_| format!("{} response deadline", M::SPEC.name))?
        .map_err(|_| format!("{} transport failed", M::SPEC.name))?;
        let Some(Frame::Control(Message::Response { id, reply })) = frame else {
            return Err(format!("{} missing response", M::SPEC.name));
        };
        if id != peer.id {
            return Err(format!("{} mismatched response", M::SPEC.name));
        }
        match reply {
            Reply::Ok(value) => {
                return M::decode_output(value)
                    .map_err(|_| format!("{} invalid response", M::SPEC.name));
            }
            Reply::Error(error) if error.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                let retry = Instant::now() + delay;
                if retry >= deadline {
                    return Err(format!("{} worker capacity deadline", M::SPEC.name));
                }
                tokio::time::sleep_until(retry).await;
                delay = (delay * 2).min(Duration::from_millis(200));
            }
            Reply::Error(error) => {
                return Err(format!(
                    "{} rejected with {:?}: {}",
                    M::SPEC.name,
                    error.code,
                    error.message,
                ));
            }
        }
    }
}

#[tokio::test]
#[ignore = "spawned in the private Kiro terminal used by the installed Swift fixture"]
async fn swift_kiro_conversation_fixture() {
    use cate_protocol::external_api as api;
    use std::io::{Read, Write};

    fs::write("mobile-kiro-hook-stage", "connecting private PTY caller").unwrap();
    let mut peer = swift_fixture_terminal_caller().await;
    for event in ["SessionStart", "UserPromptSubmit"] {
        fs::write("mobile-kiro-hook-stage", event).unwrap();
        let payload = serde_json::json!({
            "hook_event_name": event,
            "session_id": "mobile-kiro",
            "prompt": "Fixture turn already running",
        });
        let result = swift_fixture_call_retry_capacity::<api::ReportAgentHook>(
            &mut peer,
            &api::AgentHookReport {
                payload: payload.as_object().unwrap().clone(),
            },
        )
        .await;
        if let Err(failure) = result {
            fs::write("mobile-kiro-hook-error", format!("{event}: {failure}")).unwrap();
            panic!("fixture Kiro hook {event} failed: {failure}");
        }
    }
    fs::write("mobile-kiro-hook-stage", "writing PTY readiness").unwrap();
    let mut output = io::stdout().lock();
    output.write_all(b"\r\nMOBILE-KIRO-READY\r\n").unwrap();
    output.flush().unwrap();
    drop(output);
    fs::write("mobile-kiro-hook-ready", []).unwrap();
    // Kiro reports no hook on Ctrl-C, so the runtime ends the turn on the
    // Ctrl-C it writes and then types the next queued prompt (legacy parity).
    // Record every byte up to that prompt's Enter.
    let typed = tokio::task::spawn_blocking(|| {
        let mut input = io::stdin().lock();
        let mut observed = Vec::new();
        while observed.len() < 4096 {
            let mut byte = [0];
            if input.read(&mut byte).unwrap() == 0 {
                break;
            }
            observed.push(byte[0]);
            fs::write("mobile-kiro-input-pending", &observed).unwrap();
            fs::rename("mobile-kiro-input-pending", "mobile-kiro-interrupt-input").unwrap();
            if observed.len() > 1 && byte[0] == b'\r' {
                break;
            }
        }
        observed
    })
    .await
    .unwrap();
    if let [3, prompt @ .., b'\r'] = typed.as_slice() {
        // The typed prompt starts the next Kiro turn, which takes it.
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "mobile-kiro",
            "prompt": String::from_utf8_lossy(prompt),
        });
        swift_fixture_call_retry_capacity::<api::ReportAgentHook>(
            &mut peer,
            &api::AgentHookReport {
                payload: payload.as_object().unwrap().clone(),
            },
        )
        .await
        .expect("report the Kiro turn started by the typed queued prompt");
    }
    // Keep running until the panel is removed; a closed PTY may read EIO.
    let _ = tokio::task::spawn_blocking(|| io::copy(&mut io::stdin().lock(), &mut io::sink()))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "spawned as the caller bridge in the private Swift fixture Codex terminal"]
async fn swift_codex_resume_hook_fixture() {
    use cate_protocol::external_api as api;
    use std::io::Read;

    assert_eq!(std::env::var("CATE_HOOK_PROVIDER").unwrap(), "codex");
    let payload = serde_json::from_reader(io::stdin().lock().take(65536)).unwrap();
    let mut peer = swift_fixture_terminal_caller().await;
    swift_fixture_call_retry_capacity::<api::ReportAgentHook>(
        &mut peer,
        &api::AgentHookReport { payload },
    )
    .await
    .expect("authenticate the private Codex SessionStart hook");
}

async fn swift_fixture_terminal_caller() -> Peer<UnixStream> {
    let socket = std::path::PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
    let token = cate_protocol::CallerToken::parse(std::env::var("CATE_TOKEN").unwrap()).unwrap();
    let connection = NegotiatedConnection::connect_caller(
        connect_local(&socket).await.unwrap(),
        VersionInfo::default(),
        token,
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    Peer::new(connection)
}

async fn launch_swift_fixture_agent(
    writer: &mut Peer<UnixStream>,
    panel: &PanelId,
    provider: cate_model::AgentProvider,
) -> cate_protocol::external_api::TerminalResource {
    let session = writer
        .call::<terminal::Sessions>(&())
        .await
        .sessions
        .into_iter()
        .find(|session| &session.id.panel == panel)
        .expect("fixture agent panel has a terminal session");
    assert_eq!(session.state, terminal::SessionState::Idle);
    assert!(
        session.terminal.is_none(),
        "fixture agent PTY launched early"
    );
    let request = terminal::AgentLaunchRequest {
        provider,
        setup: None,
        prompt: None,
        terminal: terminal::ShellLaunchRequest {
            session: session.id,
            operation: 1,
            size: Size {
                rows: 6,
                cols: 48,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal::LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        },
    };
    let reply = writer.call::<terminal::LaunchAgent>(&request).await;
    let terminal::LaunchOutcome::Started { terminal } = reply.outcome else {
        panic!("fixture agent launch did not start");
    };
    assert_eq!(reply.session, request.terminal.session);
    cate_protocol::external_api::TerminalResource {
        session: reply.session,
        terminal,
    }
}

async fn verify_swift_fixture_conversation(
    writer: &mut Peer<UnixStream>,
    terminal: cate_protocol::external_api::TerminalResource,
) {
    use cate_protocol::agent_rpc as agent;

    let update = swift_fixture_call_retry_capacity::<agent::PollConversation>(
        writer,
        &agent::ConversationPoll {
            terminal: terminal.clone(),
            after: None,
        },
    )
    .await
    .expect("read the fixture Kiro conversation");
    let agent::ConversationUpdate::Snapshot { snapshot, .. } = update else {
        panic!("fixture Kiro conversation did not return an initial snapshot");
    };
    assert_eq!(snapshot.terminal, terminal);
    assert_eq!(snapshot.provider, cate_model::AgentProvider::Kiro);
    assert_eq!(
        snapshot.state,
        cate_model::AgentStatus::Running,
        "fixture Kiro must hold the queue without consuming its next prompt"
    );
    assert!(
        snapshot.provider_title.as_deref() == Some("Mobile Kiro conversation"),
        "fixture Kiro conversation did not return its verified title"
    );
    let page = snapshot
        .page
        .expect("fixture Kiro conversation has no page");
    assert_eq!(page.messages.len(), 32, "fixture Kiro recent page length");
    assert!(
        page.older.is_some(),
        "fixture Kiro page has no older cursor"
    );
    let queue = swift_fixture_call_retry_capacity::<agent::TerminalPrompts>(writer, &terminal)
        .await
        .expect("read the fixture Kiro queue before submission");
    assert_eq!(queue.terminal, terminal);
    assert!(
        queue.prompts.is_empty(),
        "fixture Kiro queue was not empty before mobile submission"
    );
}

async fn verify_swift_fixture_prompts(
    writer: &mut Peer<UnixStream>,
    terminal: &cate_protocol::external_api::TerminalResource,
) -> cate_protocol::agent_rpc::TerminalPromptQueue {
    use cate_protocol::agent_rpc as agent;

    let queue = swift_fixture_call_retry_capacity::<agent::TerminalPrompts>(writer, terminal)
        .await
        .expect("read the fixture Kiro queue after submission");
    assert_eq!(&queue.terminal, terminal);
    let [prompt, sibling] = queue.prompts.as_slice() else {
        panic!(
            "fixture Kiro expected two queued prompts, got {}",
            queue.prompts.len()
        );
    };
    assert_eq!(prompt.state, agent::PromptState::Queued);
    assert_eq!(sibling.state, agent::PromptState::Queued);
    assert!(0 < prompt.id && prompt.id < sibling.id);
    assert_eq!(prompt.files, 0);
    assert_eq!(sibling.files, 0);
    assert!(
        prompt.text == "  Mobile café λ\nQueued follow-up\twith spaces  ",
        "fixture Kiro prompt did not retain the submitted UTF-8 bytes"
    );
    assert!(
        sibling.text == "Keep this sibling prompt ✓",
        "fixture Kiro sibling prompt did not retain its submitted UTF-8 bytes"
    );
    queue
}

async fn verify_swift_fixture_withdrawal(
    writer: &mut Peer<UnixStream>,
    before: &cate_protocol::agent_rpc::TerminalPromptQueue,
) {
    let queue = swift_fixture_call_retry_capacity::<cate_protocol::agent_rpc::TerminalPrompts>(
        writer,
        &before.terminal,
    )
    .await
    .expect("read the fixture Kiro queue after withdrawal");
    assert_eq!(queue.terminal, before.terminal);
    assert_eq!(queue.revision, before.revision.checked_add(1).unwrap());
    assert!(
        queue.prompts.as_slice() == &before.prompts[1..],
        "fixture Kiro withdrawal must preserve exactly the original sibling prompt"
    );
}

async fn verify_swift_fixture_prompt_edit(
    writer: &mut Peer<UnixStream>,
    before: &cate_protocol::agent_rpc::TerminalPromptQueue,
) -> cate_protocol::agent_rpc::TerminalPromptQueue {
    use cate_protocol::agent_rpc::TerminalPrompts;

    let queue = swift_fixture_call_retry_capacity::<TerminalPrompts>(writer, &before.terminal)
        .await
        .expect("read the fixture Kiro queue after editing");
    let mut expected = before.clone();
    expected.revision += 1;
    expected.prompts[0].text = "  Revised café λ\nEdited follow-up\twith spaces  ".into();
    assert!(
        queue == expected,
        "edit must preserve the item, sibling and terminal"
    );
    queue
}

async fn verify_swift_fixture_resume(
    writer: &mut Peer<UnixStream>,
    fixture: &Path,
    workspace: &Path,
    original: &cate_protocol::external_api::TerminalResource,
) {
    timeout(Duration::from_secs(5), async {
        while !fixture.join("resume-input").is_file() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the resumed agent did not read the exact native input");
    assert_eq!(
        fs::read(fixture.join("resume-argv")).unwrap(),
        b"resume\0fixture-session\0"
    );
    let cwd = fs::read_to_string(fixture.join("resume-cwd")).unwrap();
    assert_eq!(
        Path::new(cwd.trim_end_matches('\n')),
        workspace.canonicalize().unwrap()
    );
    let catalog = swift_fixture_call_retry_capacity::<terminal::Sessions>(writer, &())
        .await
        .expect("observe the confirmed resumed terminal");
    let session = catalog
        .sessions
        .iter()
        .find(|session| session.id == original.session)
        .unwrap();
    assert_eq!(session.state, terminal::SessionState::Running);
    assert_ne!(session.terminal.expect("resumed PTY"), original.terminal);
    assert!(!session.can_resume_agent);
}

#[tokio::test]
#[ignore = "supplies an isolated engine and fixture pins to the Swift Direct fixture"]
async fn serve_mobile_swift_direct_fixture() {
    use cate_protocol::presence_rpc::{
        self as presence, Attention, PresencePollRequest, PresenceReport,
    };
    use cate_protocol::repository_rpc as repository;
    use cate_protocol::runtime_rpc::{KeepAwake, PowerStatus};
    use std::{io::Write, os::unix::fs::OpenOptionsExt};

    let output = std::env::var_os("CATE_TEST_MOBILE_DIRECT_FIXTURE_ROOT")
        .map(std::path::PathBuf::from)
        .expect("Swift fixture output directory");
    assert!(output.is_absolute() && output.is_dir());
    assert!(!output.join("direct.json").exists() && !output.join("stop").exists());
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    let codex_fixture = fixture.root().join("codex-resume");
    fs::create_dir(&workspace).unwrap();
    let worktree_mode = std::env::var("CATE_MOBILE_PROBE_WORKTREES").as_deref() == Ok("1");
    let worktree_commit = worktree_mode.then(|| prepare_swift_fixture_repository(&workspace));
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let pin_file = output.join("device.spki");
    // A retained document quarantine intentionally blocks managed worktree publication.
    if pin_file.is_file() && !worktree_mode {
        let endpoint = config.acquire_local_endpoint().unwrap();
        let document = endpoint.paths().directory().join("document.json");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(document)
            .unwrap()
            .write_all(b"{unreadable document")
            .unwrap();
    }
    let shell_home = fixture.root().join("shell-home");
    fs::create_dir(&shell_home).unwrap();
    let mut runtime = config
        .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "printf 'MOBILE-SHELL-READY\\n'; IFS= read -r line; [ \"$line\" = 'continued input' ] || exit 1; printf 'MOBILE-SHELL-INPUT\\n'; IFS= read -r ignored".into(),
                ],
            }),
            fallbacks: Vec::new(),
            home: shell_home,
            terminal_type: "xterm-256color".into(),
            environment: Default::default(),
        })
        .await
        .unwrap();
    runtime
        .configure_agent_launches(
            [
                (
                    cate_model::AgentProvider::Kiro,
                    swift_fixture_kiro_profile(fixture.root(), config.runtime.workspace()),
                ),
                (
                    cate_model::AgentProvider::Codex,
                    swift_fixture_codex_profile(&codex_fixture, config.runtime.workspace()),
                ),
            ]
            .into(),
        )
        .unwrap();
    let host = identity();
    let (device_pin, key) = if pin_file.is_file() {
        assert_eq!(fs::metadata(&pin_file).unwrap().len(), 44);
        let device_pin: [u8; 44] = fs::read(pin_file).unwrap().try_into().unwrap();
        (device_pin, None)
    } else {
        let (device, key) = SigningKey::generate().unwrap();
        (*device.public_key(), Some(key))
    };
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    let mut declaration = serde_json::json!({
        "endpoint": access.local_addr().to_string(),
        "runtime_pin": host.public_key().as_slice(),
        "device_pin": device_pin.as_slice(),
        "worktrees": worktree_mode,
    });
    if let Some(key) = key {
        assert!(access.approve(&device_pin).await.unwrap());
        declaration["device_key"] = serde_json::json!(key.as_bytes());
        declaration["workspace"] = serde_json::json!(workspace);
    } else {
        let invitation = access.invite_portable(&device_pin, None).unwrap();
        declaration["invitation"] = serde_json::json!(invitation.to_code().unwrap().as_str());
    }
    let staged = output.join("direct.pending");
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&staged)
        .unwrap();
    serde_json::to_writer(&mut file, &declaration).unwrap();
    file.flush().unwrap();
    drop(file);
    fs::rename(staged, output.join("direct.json")).unwrap();
    let stop = output.join("stop");
    let terminal_next = workspace.join("mobile-fixture-release-output");
    let terminal_history = workspace.join("mobile-fixture-fill-history");
    let terminal_exit = workspace.join("mobile-fixture-exit-command");
    let kiro_hook_ready = workspace.join("mobile-kiro-hook-ready");
    let kiro_hook_stage = workspace.join("mobile-kiro-hook-stage");
    let kiro_hook_error = workspace.join("mobile-kiro-hook-error");
    let kiro_interrupt_input = workspace.join("mobile-kiro-interrupt-input");
    let kiro_input_after_interrupt =
        [&[3][..], "Keep this sibling prompt ✓".as_bytes(), b"\r"].concat();
    runtime
        .serve(async move {
            timeout(Duration::from_secs(180), async move {
                let mut revoked = false;
                let mut approved = false;
                let mut writer = None;
                let panel = PanelId::new("fixture-mobile-panel").unwrap();
                let terminal_panel = PanelId::new("fixture-mobile-terminal").unwrap();
                let primary_panel = PanelId::new("fixture-mobile-primary").unwrap();
                let mut relation = None;
                let mut worktree_registration = None;
                let agent_panel = PanelId::new("fixture-mobile-conversation").unwrap();
                let resume_panel = PanelId::new("fixture-mobile-resume").unwrap();
                let foreground_panel = PanelId::new("fixture-mobile-foreground").unwrap();
                let mut terminal_started = false;
                let mut terminal_removed = false;
                let mut relation_relabeled = false;
                let mut agent_created = false;
                let mut agent_withdrawn = false;
                let mut agent_terminal = None;
                let mut next_scroll_chunk = 1;
                let scroll_transcript = swift_fixture_kiro_directory(
                    &fixture.root().join("kiro-data"),
                    config.runtime.workspace(),
                )
                .join("messages.jsonl");
                let mut original_prompt_queue = None;
                let mut edited_prompt_queue = None;
                let mut agent_interrupted = false;
                let mut agent_removed = false;
                let mut resume_source = None;
                let mut resume_exit_requested = false;
                let mut resume_removed = false;
                let mut terminal_trust_reset = false;
                let mut timed_power_revision = None;
                let power_off_checked = output.join("direct-app-power-off-checked");
                let mut foreground_interrupted = false;
                let mut foreground_retired = false;
                let mut viewers_created = false;
                let mut viewers_removed = false;
                while !stop.is_file() {
                    if writer.is_none() && output.join("direct-app-panel-add").is_file() {
                        let mut peer = local(&config, &host).await;
                        mutate_swift_fixture_panel(
                            &mut peer,
                            1,
                            Operation::CreatePanel {
                                id: panel.clone(),
                                panel: Panel {
                                    kind: PanelKind::Terminal,
                                    title: "Fixture mobile panel".into(),
                                    canvas: None,
                                    worktree: None,
                                    fields: Default::default(),
                                },
                                target: PlacementTarget::Window {
                                    window: WindowId::main(),
                                    stack: DockId::new("fixture-mobile-stack").unwrap(),
                                },
                            },
                            None,
                        )
                        .await;
                        timeout(Duration::from_secs(5), async {
                            loop {
                                let snapshot = peer
                                    .call::<presence::Poll>(&PresencePollRequest { after: None })
                                    .await;
                                if let Some(mobile) = snapshot
                                    .entries
                                    .iter()
                                    .find(|entry| entry.name == "Cate for iOS")
                                {
                                    assert!(mobile.viewed.is_empty() && mobile.focused.is_none());
                                    assert_eq!(mobile.last_activity_ms, None);
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(30)).await;
                            }
                        })
                        .await
                        .expect("the admitted iOS app publishes its initial view without activity");
                        peer.call::<presence::Update>(&PresenceReport {
                            report: 1,
                            viewed: [panel.clone()].into_iter().collect(),
                            focused: None,
                            attention: Attention::Active,
                            active: false,
                        })
                        .await;
                        fs::write(output.join("direct-app-peer-presence-published"), []).unwrap();
                        writer = Some(peer);
                    }
                    if !revoked && output.join("direct-app-revoke").is_file() {
                        assert!(access.revoke(&device_pin).await.unwrap());
                        revoked = true;
                    }
                    if revoked && !approved && output.join("direct-app-reapprove").is_file() {
                        if let Some(peer) = writer.as_mut() {
                            mutate_swift_fixture_panel(
                                peer,
                                2,
                                Operation::RemovePanel { id: panel.clone() },
                                None,
                            )
                            .await;
                        }
                        assert!(access.approve(&device_pin).await.unwrap());
                        fs::write(output.join("direct-app-reapproved"), []).unwrap();
                        approved = true;
                    }
                    if approved && let Some(peer) = writer.as_mut() {
                        if timed_power_revision.is_none()
                            && output.join("direct-app-power-timed-check").is_file()
                        {
                            let snapshot =
                                swift_fixture_call_retry_capacity::<PowerStatus>(peer, &())
                                    .await
                                    .expect(
                                        "a second admitted client can read the timed power request",
                                    );
                            assert!(snapshot.supported && snapshot.expires_at_ms.is_some());
                            assert_eq!(snapshot.mode, KeepAwake::Timed { seconds: 1_800 });
                            timed_power_revision = Some(snapshot.revision);
                            fs::write(output.join("direct-app-power-timed-checked"), []).unwrap();
                        }
                        if let Some(revision) = timed_power_revision
                            && !power_off_checked.is_file()
                            && output.join("direct-app-power-off-check").is_file()
                        {
                            let snapshot =
                                swift_fixture_call_retry_capacity::<PowerStatus>(peer, &())
                                    .await
                                    .expect(
                                        "a second admitted client can read the power cancellation",
                                    );
                            assert_eq!(snapshot.mode, KeepAwake::Off);
                            assert_eq!(snapshot.revision, revision + 1);
                            assert_eq!(snapshot.expires_at_ms, None);
                            fs::write(&power_off_checked, []).unwrap();
                        }
                        if !terminal_started && output.join("direct-app-terminal-start").is_file() {
                            set_swift_fixture_trust(peer, true).await;
                            let binding = if let Some(commit) = &worktree_commit {
                                let linked = swift_fixture_call_retry_capacity::<
                                    repository::CreateWorktree,
                                >(
                                    peer,
                                    &repository::CreateWorktreeRequest {
                                        name: "fixture-mobile-worktree".into(),
                                        commit: commit.clone(),
                                    },
                                )
                                .await
                                .expect(
                                    "publish a managed worktree from the private Git repository",
                                );
                                let repository::LinkedCheckout::Ready {
                                    path: FilePath::Utf8(path),
                                } = linked.checkout
                                else {
                                    panic!("the managed worktree has a portable checkout path");
                                };
                                worktree_registration = Some(linked.registration);
                                let snapshot = peer.snapshot().await;
                                let mut shared = snapshot
                                    .document
                                    .worktrees
                                    .iter()
                                    .filter(|(_, row)| row.path == path);
                                let (id, row) = shared
                                    .next()
                                    .expect("the runtime published the shared worktree");
                                assert_eq!(row.status, cate_model::WorktreeStatus::Ready);
                                assert!(shared.next().is_none());
                                Some(id.clone())
                            } else {
                                None
                            };
                            let mut operations = vec![
                                Operation::CreatePanel {
                                    id: terminal_panel.clone(),
                                    panel: Panel {
                                        kind: PanelKind::Terminal,
                                        title: "Fixture mobile terminal".into(),
                                        canvas: None,
                                        worktree: binding,
                                        fields: Default::default(),
                                    },
                                    target: PlacementTarget::Window {
                                        window: WindowId::main(),
                                        stack: DockId::new("fixture-mobile-terminal-stack")
                                            .unwrap(),
                                    },
                                },
                                Operation::CreatePanel {
                                    id: primary_panel.clone(),
                                    panel: Panel {
                                        kind: PanelKind::Surface,
                                        title: "Fixture primary panel".into(),
                                        canvas: None,
                                        worktree: None,
                                        fields: Default::default(),
                                    },
                                    target: PlacementTarget::Tab {
                                        stack: DockId::new("fixture-mobile-terminal-stack")
                                            .unwrap(),
                                        index: 1,
                                    },
                                },
                            ];
                            if std::env::var("CATE_MOBILE_TEST_BROWSER_ENTRYPOINT").as_deref()
                                == Ok("1")
                            {
                                operations.push(Operation::CreatePanel {
                                    id: PanelId::new("fixture-mobile-browser").unwrap(),
                                    panel: Panel {
                                        kind: PanelKind::Browser,
                                        title: "Fixture mobile Browser".into(),
                                        canvas: None,
                                        worktree: None,
                                        fields: Default::default(),
                                    },
                                    target: PlacementTarget::Tab {
                                        stack: DockId::new("fixture-mobile-terminal-stack")
                                            .unwrap(),
                                        index: 2,
                                    },
                                });
                            }
                            mutate_swift_fixture_panels(peer, 3, operations, None).await;
                            launch_swift_fixture_terminal(
                                peer,
                                &terminal_panel,
                                &terminal_next,
                                &terminal_history,
                                &terminal_exit,
                                &output.join("direct-app-terminal-pty.log"),
                            )
                            .await;
                            terminal_started = true;
                        }
                        if terminal_started
                            && relation.is_none()
                            && output.join("direct-app-relation-create-check").is_file()
                        {
                            let snapshot = peer.snapshot().await;
                            assert!(
                                snapshot.document.canvases.is_empty(),
                                "the mobile relation row must appear without a shared Canvas"
                            );
                            let mut relations = snapshot.document.relations.iter();
                            let (id, created) =
                                relations.next().expect("the app created a relation");
                            assert_eq!(
                                created,
                                &cate_model::Relation {
                                    from: primary_panel.clone(),
                                    to: terminal_panel.clone(),
                                    kind: cate_model::RelationKind::Context,
                                    label: Some("Fixture context λ".into()),
                                    from_side: None,
                                    to_side: None,
                                    waypoint: None,
                                }
                            );
                            assert!(relations.next().is_none());
                            relation = Some(id.clone());
                            fs::write(output.join("direct-app-relation-create-checked"), [])
                                .unwrap();
                        }
                        if let Some(relation) = &relation
                            && !relation_relabeled
                            && output.join("direct-app-relation-relabel").is_file()
                        {
                            let before = peer.snapshot().await.document.relations[relation].clone();
                            assert_eq!(before.kind, cate_model::RelationKind::Context);
                            assert_eq!(before.label.as_deref(), Some("Fixture context λ"));
                            let mut replacement = before.clone();
                            replacement.label = Some("Updated context λ".into());
                            mutate_swift_fixture_document(
                                peer,
                                "swift-fixture-relations",
                                1,
                                vec![Operation::CompareRelation {
                                    id: relation.clone(),
                                    expected: Some(Box::new(before)),
                                    replacement: Some(Box::new(replacement)),
                                }],
                                None,
                            )
                            .await;
                            relation_relabeled = true;
                        }
                        if let Some(relation) = &relation
                            && relation_relabeled
                            && output.join("direct-app-relation-edit-check").is_file()
                            && !output.join("direct-app-relation-edit-checked").is_file()
                        {
                            let snapshot = peer.snapshot().await;
                            assert_eq!(
                                snapshot.document.relations.get(relation),
                                Some(&cate_model::Relation {
                                    from: primary_panel.clone(),
                                    to: terminal_panel.clone(),
                                    kind: cate_model::RelationKind::Verify,
                                    label: Some("Updated on iOS 🐈".into()),
                                    from_side: None,
                                    to_side: None,
                                    waypoint: None,
                                }),
                            );
                            assert!(snapshot.document.panels.contains_key(&terminal_panel));
                            assert!(snapshot.document.panels.contains_key(&primary_panel));
                            fs::write(output.join("direct-app-relation-edit-checked"), []).unwrap();
                        }
                        if relation_relabeled
                            && output.join("direct-app-relation-removal-check").is_file()
                            && !output.join("direct-app-relation-removal-checked").is_file()
                        {
                            let snapshot = peer.snapshot().await;
                            assert!(snapshot.document.relations.is_empty());
                            assert!(snapshot.document.panels.contains_key(&terminal_panel));
                            assert!(snapshot.document.panels.contains_key(&primary_panel));
                            fs::write(output.join("direct-app-relation-removal-checked"), [])
                                .unwrap();
                        }
                        if terminal_started
                            && !terminal_next.exists()
                            && output.join("direct-app-terminal-next").is_file()
                        {
                            fs::write(&terminal_next, []).unwrap();
                        }
                        if terminal_next.is_file()
                            && !terminal_history.exists()
                            && output.join("direct-app-terminal-fill-history").is_file()
                        {
                            fs::write(&terminal_history, []).unwrap();
                        }
                        if terminal_started
                            && !terminal_exit.exists()
                            && output.join("direct-app-terminal-exit-command").is_file()
                        {
                            fs::write(&terminal_exit, []).unwrap();
                        }
                        if terminal_next.is_file()
                            && !terminal_removed
                            && output.join("direct-app-terminal-remove").is_file()
                        {
                            let operations = vec![
                                Operation::RemovePanel {
                                    id: terminal_panel.clone(),
                                },
                                Operation::RemovePanel {
                                    id: primary_panel.clone(),
                                },
                            ];
                            mutate_swift_fixture_panels(
                                peer,
                                4,
                                operations,
                                Some(terminal_panel.clone()),
                            )
                            .await;
                            if let Some(registration) = worktree_registration.take() {
                                let inventory = swift_fixture_call_retry_capacity::<
                                    repository::Worktrees,
                                >(peer, &())
                                .await
                                .expect("observe the unbound managed worktree before archiving");
                                let observation = inventory
                                    .linked
                                    .into_iter()
                                    .find(|row| row.registration == registration)
                                    .and_then(|row| row.observation)
                                    .expect("the managed registration is still exact");
                                let archive = swift_fixture_call_retry_capacity::<
                                    repository::RemoveWorktree,
                                >(
                                    peer,
                                    &repository::RemoveWorktreeRequest {
                                        registration,
                                        observation,
                                    },
                                )
                                .await
                                .expect("archive the unbound managed worktree");
                                assert_eq!(
                                    archive.state,
                                    repository::WorktreeArchiveState::Recoverable
                                );
                            }
                            terminal_removed = true;
                        }
                        if terminal_removed
                            && !agent_created
                            && output.join("direct-app-conversation-start").is_file()
                        {
                            mutate_swift_fixture_panel(
                                peer,
                                5,
                                Operation::CreatePanel {
                                    id: agent_panel.clone(),
                                    panel: Panel {
                                        kind: PanelKind::Terminal,
                                        title: "Fixture mobile conversation".into(),
                                        canvas: None,
                                        worktree: None,
                                        fields: Default::default(),
                                    },
                                    target: PlacementTarget::Window {
                                        window: WindowId::main(),
                                        stack: DockId::new("fixture-mobile-conversation-stack")
                                            .unwrap(),
                                    },
                                },
                                None,
                            )
                            .await;
                            agent_created = true;
                        }
                        if agent_created
                            && agent_terminal.is_none()
                            && output.join("direct-app-conversation-launch").is_file()
                        {
                            let terminal = launch_swift_fixture_agent(
                                peer,
                                &agent_panel,
                                cate_model::AgentProvider::Kiro,
                            )
                            .await;
                            let ready = timeout(Duration::from_secs(16), async {
                                while !kiro_hook_ready.is_file() {
                                    if let Ok(error) = fs::read_to_string(&kiro_hook_error)
                                        && !error.is_empty()
                                    {
                                        panic!(
                                            "fixture Kiro hook failed before readiness: {error}"
                                        );
                                    }
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                }
                            })
                            .await;
                            assert!(
                                ready.is_ok(),
                                "fixture Kiro PTY did not acknowledge its hooks (stage: {})",
                                fs::read_to_string(&kiro_hook_stage)
                                    .unwrap_or_else(|_| "child did not start".into()),
                            );
                            verify_swift_fixture_conversation(peer, terminal.clone()).await;
                            fs::write(output.join("direct-app-conversation-ready"), []).unwrap();
                            agent_terminal = Some(terminal);
                        }
                        if agent_terminal.is_some()
                            && !agent_removed
                            && next_scroll_chunk <= 4
                            && output
                                .join(format!("direct-app-conversation-append-{next_scroll_chunk}"))
                                .is_file()
                        {
                            let (execution, separator) = if next_scroll_chunk == 4 {
                                ("reply-19", "")
                            } else {
                                ("reply-18", "\n")
                            };
                            let entry = serde_json::json!({"payload": {
                                "type": "assistant", "operationType": "Say", "executionId": execution,
                                "content": format!("{separator}Stream chunk {next_scroll_chunk}."),
                            }});
                            let mut transcript = fs::OpenOptions::new()
                                .append(true)
                                .open(&scroll_transcript)
                                .unwrap();
                            transcript.write_all(format!("{entry}\n").as_bytes()).unwrap();
                            next_scroll_chunk += 1;
                        }
                        if !agent_removed
                            && let Some(terminal) = agent_terminal.as_ref()
                            && original_prompt_queue.is_none()
                            && output.join("direct-app-conversation-queue-check").is_file()
                        {
                            original_prompt_queue =
                                Some(verify_swift_fixture_prompts(peer, terminal).await);
                            fs::write(output.join("direct-app-conversation-queue-checked"), [])
                                .unwrap();
                        }
                        if !agent_removed
                            && let Some(before) = original_prompt_queue.as_ref()
                            && edited_prompt_queue.is_none()
                            && output.join("direct-app-conversation-edit-check").is_file()
                        {
                            edited_prompt_queue =
                                Some(verify_swift_fixture_prompt_edit(peer, before).await);
                            fs::write(output.join("direct-app-conversation-edit-checked"), [])
                                .unwrap();
                        }
                        if !agent_withdrawn
                            && output
                                .join("direct-app-conversation-withdraw-check")
                                .is_file()
                        {
                            let before = edited_prompt_queue
                                .as_ref()
                                .expect("verify the edited fixture queue before withdrawal");
                            verify_swift_fixture_withdrawal(peer, before).await;
                            fs::write(output.join("direct-app-conversation-withdraw-checked"), [])
                                .unwrap();
                            agent_withdrawn = true;
                        }
                        if !agent_removed && output.join("direct-app-conversation-remove").is_file()
                        {
                            assert!(
                                agent_interrupted,
                                "verify the exact PTY interrupt before removing its terminal"
                            );
                            assert_eq!(
                                fs::read(&kiro_interrupt_input).unwrap(),
                                kiro_input_after_interrupt
                            );
                            mutate_swift_fixture_panel(
                                peer,
                                6,
                                Operation::RemovePanel {
                                    id: agent_panel.clone(),
                                },
                                Some(agent_panel.clone()),
                            )
                            .await;
                            agent_removed = true;
                        }
                        if !agent_interrupted
                            && output
                                .join("direct-app-conversation-interrupt-check")
                                .is_file()
                        {
                            assert!(agent_withdrawn, "verify the withdrawal before the interrupt");
                            // Ctrl-C ends the Kiro turn, so the runtime then
                            // types the queued sibling and its Enter.
                            let input = timeout(Duration::from_secs(8), async {
                                loop {
                                    match fs::read(&kiro_interrupt_input) {
                                        Ok(bytes)
                                            if !kiro_input_after_interrupt
                                                .starts_with(&bytes) =>
                                        {
                                            break bytes;
                                        }
                                        Ok(bytes) if bytes == kiro_input_after_interrupt => {
                                            break bytes;
                                        }
                                        Ok(_) => {}
                                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                                        Err(error) => panic!(
                                            "cannot read the Kiro PTY input witness: {error}"
                                        ),
                                    }
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                }
                            })
                            .await
                            .expect("the Kiro PTY did not receive the interrupt and next prompt");
                            assert_eq!(
                                input, kiro_input_after_interrupt,
                                "one Ctrl-C, then only the queued sibling and Enter, may reach the PTY"
                            );
                            let terminal = agent_terminal.as_ref().unwrap();
                            timeout(Duration::from_secs(5), async {
                                loop {
                                    let queue = swift_fixture_call_retry_capacity::<
                                        cate_protocol::agent_rpc::TerminalPrompts,
                                    >(peer, terminal)
                                    .await
                                    .expect("read the Kiro queue after the interrupt");
                                    if queue.prompts.is_empty() {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                }
                            })
                            .await
                            .expect("the next Kiro turn did not take the typed sibling prompt");
                            println!(
                                "the authenticated Kiro PTY received exactly one Ctrl-C, then the queued sibling"
                            );
                            fs::write(output.join("direct-app-conversation-interrupt-checked"), [])
                                .unwrap();
                            agent_interrupted = true;
                        }
                        if agent_removed
                            && resume_source.is_none()
                            && output.join("direct-app-resume-start").is_file()
                        {
                            mutate_swift_fixture_panel(
                                peer,
                                7,
                                Operation::CreatePanel {
                                    id: resume_panel.clone(),
                                    panel: Panel {
                                        kind: PanelKind::Terminal,
                                        title: "Fixture mobile resume".into(),
                                        canvas: None,
                                        worktree: None,
                                        fields: Default::default(),
                                    },
                                    target: PlacementTarget::Window {
                                        window: WindowId::main(),
                                        stack: DockId::new("fixture-mobile-resume-stack").unwrap(),
                                    },
                                },
                                None,
                            )
                            .await;
                            resume_source = Some(
                                launch_swift_fixture_agent(
                                    peer,
                                    &resume_panel,
                                    cate_model::AgentProvider::Codex,
                                )
                                .await,
                            );
                            let ready = timeout(Duration::from_secs(5), async {
                                while !codex_fixture.join("ready").is_file() {
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                }
                            })
                            .await;
                            assert!(
                                ready.is_ok(),
                                "private Codex hook did not finish: {}",
                                fs::read_to_string(codex_fixture.join("hook.log"))
                                    .unwrap_or_else(|error| error.to_string())
                            );
                        }
                        if resume_source.is_some()
                            && !resume_exit_requested
                            && output.join("direct-app-resume-exit").is_file()
                        {
                            fs::write(codex_fixture.join("exit"), []).unwrap();
                            resume_exit_requested = true;
                        }
                        if resume_exit_requested
                            && !resume_removed
                            && output.join("direct-app-resume-check").is_file()
                        {
                            verify_swift_fixture_resume(
                                peer,
                                &codex_fixture,
                                &workspace,
                                resume_source.as_ref().unwrap(),
                            )
                            .await;
                            mutate_swift_fixture_panel(
                                peer,
                                8,
                                Operation::RemovePanel {
                                    id: resume_panel.clone(),
                                },
                                Some(resume_panel.clone()),
                            )
                            .await;
                            resume_removed = true;
                            fs::write(output.join("direct-app-resume-checked"), []).unwrap();
                        }
                        if resume_removed
                            && !terminal_trust_reset
                            && output.join("direct-app-terminal-reset").is_file()
                        {
                            set_swift_fixture_trust(peer, false).await;
                            terminal_trust_reset = true;
                        }
                        if terminal_trust_reset
                            && !foreground_interrupted
                            && output.join("direct-app-foreground-backgrounded").is_file()
                        {
                            assert!(access.revoke(&device_pin).await.unwrap());
                            mutate_swift_fixture_panel(
                                peer,
                                9,
                                Operation::CreatePanel {
                                    id: foreground_panel.clone(),
                                    panel: Panel {
                                        kind: PanelKind::Terminal,
                                        title: "Fixture foreground catch-up".into(),
                                        canvas: None,
                                        worktree: None,
                                        fields: Default::default(),
                                    },
                                    target: PlacementTarget::Window {
                                        window: WindowId::main(),
                                        stack: DockId::new("fixture-mobile-foreground-stack")
                                            .unwrap(),
                                    },
                                },
                                None,
                            )
                            .await;
                            assert!(access.approve(&device_pin).await.unwrap());
                            fs::write(output.join("direct-app-foreground-return"), []).unwrap();
                            foreground_interrupted = true;
                        }
                        if foreground_interrupted
                            && !foreground_retired
                            && output
                                .join("direct-app-foreground-retired-backgrounded")
                                .is_file()
                        {
                            mutate_swift_fixture_panel(
                                peer,
                                10,
                                Operation::RemovePanel {
                                    id: foreground_panel.clone(),
                                },
                                Some(foreground_panel.clone()),
                            )
                            .await;
                            fs::write(output.join("direct-app-foreground-retired-return"), [])
                                .unwrap();
                            foreground_retired = true;
                        }
                        if terminal_trust_reset
                            && !viewers_created
                            && output.join("direct-app-panel-viewers").is_file()
                        {
                            fs::write(
                                workspace.join("mobile-notes.md"),
                                "# Mobile notes\nRead only on the phone.\n",
                            )
                            .unwrap();
                            // Agent edit history is readable only in a trusted workspace.
                            set_swift_fixture_trust(peer, true).await;
                            let stack = DockId::new("fixture-mobile-viewer-stack").unwrap();
                            mutate_swift_fixture_document(
                                peer,
                                "swift-fixture-viewers",
                                1,
                                vec![
                                    Operation::CreatePanel {
                                        id: PanelId::new("fixture-mobile-editor").unwrap(),
                                        panel: Panel {
                                            kind: PanelKind::Editor,
                                            title: "mobile-notes.md".into(),
                                            canvas: None,
                                            worktree: None,
                                            fields: [(
                                                "filePath".to_owned(),
                                                serde_json::json!({
                                                    "encoding": "utf8",
                                                    "path": "mobile-notes.md",
                                                }),
                                            )]
                                            .into(),
                                        },
                                        target: PlacementTarget::Window {
                                            window: WindowId::main(),
                                            stack: stack.clone(),
                                        },
                                    },
                                    Operation::CreatePanel {
                                        id: PanelId::new("fixture-mobile-review").unwrap(),
                                        panel: Panel {
                                            kind: PanelKind::Review,
                                            title: "Fixture Review".into(),
                                            canvas: None,
                                            worktree: None,
                                            fields: Default::default(),
                                        },
                                        target: PlacementTarget::Tab { stack, index: 1 },
                                    },
                                ],
                                None,
                            )
                            .await;
                            fs::write(output.join("direct-app-panel-viewers-ready"), []).unwrap();
                            viewers_created = true;
                        }
                        if viewers_created
                            && !viewers_removed
                            && output.join("direct-app-panel-viewers-done").is_file()
                        {
                            mutate_swift_fixture_document(
                                peer,
                                "swift-fixture-viewers",
                                2,
                                vec![
                                    Operation::RemovePanel {
                                        id: PanelId::new("fixture-mobile-editor").unwrap(),
                                    },
                                    Operation::RemovePanel {
                                        id: PanelId::new("fixture-mobile-review").unwrap(),
                                    },
                                ],
                                None,
                            )
                            .await;
                            set_swift_fixture_trust(peer, false).await;
                            fs::write(output.join("direct-app-panel-viewers-removed"), []).unwrap();
                            viewers_removed = true;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("Swift Direct fixture did not stop the private engine");
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn mobile_portable_invitation_admits_only_the_invited_device_once() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let workspace_trust = runtime.trust();
    let host = identity();
    let device = identity();
    let wrong_device = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    let invitation = access.invite_portable(device.public_key(), None).unwrap();
    let code = invitation.to_code().unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let deadline = || Instant::now() + WAIT;

    let inspected = MobileDirectInvitation::parse(&code).unwrap();
    assert_eq!(inspected.workspace_scope(), invitation.workspace);
    assert_eq!(inspected.runtime_pin(), *host.public_key());
    assert_eq!(inspected.device_pin(), *device.public_key());
    assert_eq!(inspected.workspace_endpoint(), access.local_addr());
    assert!(
        connect_mobile(invitation.direct, &host, &device)
            .await
            .is_err()
    );
    assert_eq!(
        MobileDirectPairing::redeem(loopback(), &wrong_device, &code, deadline())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    let mut foreign = invitation.clone();
    foreign.workspace[0] ^= 1;
    let foreign_code = foreign.to_code().unwrap();
    assert!(
        MobileDirectPairing::redeem(loopback(), &device, &foreign_code, deadline())
            .await
            .is_err()
    );

    let paired = inspected
        .redeem(loopback(), &device, deadline())
        .await
        .unwrap();
    assert_eq!(paired.workspace_scope, invitation.workspace);
    assert_eq!(paired.runtime_pin, *host.public_key());
    assert_eq!(paired.device_pin, *device.public_key());
    assert_eq!(paired.endpoint, access.local_addr());
    assert!(
        MobileDirectPairing::redeem(loopback(), &device, &code, deadline())
            .await
            .is_err()
    );
    let location = connect_mobile(paired.endpoint, &host, &device)
        .await
        .unwrap()
        .workspace_folder(deadline())
        .await
        .unwrap();
    assert_eq!(location, config.runtime.workspace().to_str().unwrap());
    assert!(!workspace_trust.current().decided);
    assert!(access.revoke(&paired.device_pin).await.unwrap());
    assert!(
        connect_mobile(paired.endpoint, &host, &device)
            .await
            .is_err()
    );
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn mobile_direct_submission_preserves_the_terminal_rectangle_centered_at_the_pick() {
    use cate_model::{
        CanvasId, NodeId, Point, Rect, TERMINAL_DEFINITION,
        canvas::{PlacementContext, PlacementPlan, plan_placement},
    };

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let host = identity();
    let device = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    access.approve(device.public_key()).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let mut writer = local(&config, &host).await;
    set_swift_fixture_trust(&mut writer, true).await;
    let canvas = CanvasId::new("mobile-canvas").unwrap();
    mutate_swift_fixture_panel(
        &mut writer,
        1,
        Operation::CreatePanel {
            id: PanelId::new("mobile-canvas-panel").unwrap(),
            panel: Panel {
                kind: PanelKind::Canvas,
                title: "Canvas".into(),
                canvas: Some(canvas.clone()),
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("mobile-root-dock").unwrap(),
            },
        },
        None,
    )
    .await;

    let mut peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let scene = NonZeroU64::new(1).unwrap();
    let workspace = MobileWorkspace::remote(scene, project.to_str().unwrap().into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let mut pending = navigation
        .begin_workspace_open(scene, workspace)
        .unwrap()
        .synchronize(ClientId::new("mobile-placement").unwrap())
        .unwrap();
    let requests = pending
        .with_control(|core| core.take_requests())
        .unwrap()
        .unwrap();
    let replies = exchange(&mut peer, requests).await;
    let fetch = pending
        .with_control(|core| {
            let attachment = core.attachment().unwrap();
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            core.take_bulk_fetch().unwrap()
        })
        .unwrap();
    let bytes = peer.fetch(&fetch, Instant::now() + WAIT).await.unwrap();
    pending
        .with_control(|core| core.complete_bulk_fetch(&fetch, &bytes).unwrap())
        .unwrap();
    let (mut owner, attachment) = pending.finish(&mut navigation).unwrap().unwrap();
    let release = owner
        .with_control(&navigation, |core| {
            core.take_requests()
                .unwrap()
                .into_iter()
                .find(|message| {
                    matches!(message, Message::Request { method, .. }
                    if method == document::ReleaseBulk::SPEC.name)
                })
                .expect("release the initial snapshot before making another edit")
        })
        .unwrap();
    let released = exchange(&mut peer, vec![release]).await.pop().unwrap();
    owner
        .with_control(&navigation, |core| {
            core.receive(attachment, released).unwrap()
        })
        .unwrap();

    let point = Point {
        x: 1000.0,
        y: 500.0,
    };
    let size = TERMINAL_DEFINITION.default_size;
    let plan = plan_placement(
        &[],
        size,
        PlacementContext {
            view: Some(Rect {
                x: 400.0,
                y: 100.0,
                width: 1200.0,
                height: 800.0,
            }),
            ..Default::default()
        },
        false,
    );
    let PlacementPlan::Place(rect) = plan else {
        panic!("an empty native Canvas should place the panel directly");
    };
    assert_eq!(rect.x + rect.width / 2.0, point.x);
    assert_eq!(rect.y + rect.height / 2.0, point.y);
    assert_eq!((rect.width, rect.height), (size.width, size.height));
    let node = NodeId::new("mobile-point-node").unwrap();
    let terminal = PanelId::new("mobile-point-terminal").unwrap();
    let (edit, request) = owner
        .with_control(&navigation, |core| {
            let edit = core
                .submit(Batch {
                    operations: vec![Operation::CreatePanel {
                        id: terminal.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: DockId::new("mobile-point-stack").unwrap(),
                            rect,
                        },
                    }],
                    discard: Default::default(),
                })
                .unwrap();
            let request = core
                .take_requests()
                .unwrap()
                .into_iter()
                .find(|message| {
                    matches!(message, Message::Request { method, .. }
                    if method == document::Apply::SPEC.name)
                })
                .expect("mobile panel creation must send a real document edit");
            (edit, request)
        })
        .unwrap();
    let reply = exchange(&mut peer, vec![request]).await.pop().unwrap();
    let saved = writer.snapshot().await;
    assert_eq!(saved.sequence, 2);
    assert_eq!(saved.document.canvases[&canvas].nodes[&node].rect, rect);
    assert_eq!(saved.document.panels[&terminal].kind, PanelKind::Terminal);
    owner
        .with_control(&navigation, |core| {
            core.receive(attachment, reply).unwrap();
            let projection = core.document().projection().unwrap();
            assert!(projection.exact_edit_accepted(edit));
            assert_eq!(
                projection.visible().canvases[&canvas].nodes[&node].rect,
                rect
            );
        })
        .unwrap();
    drop((owner, peer, writer));
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn mobile_workspace_open_waits_for_authenticated_document_sync() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let host = identity();
    let device = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    access.approve(device.public_key()).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

    let mut writer = local(&config, &host).await;
    let existing_terminal = PanelId::new("mobile-terminal-before-reconnect").unwrap();
    let stack = DockId::new("mobile-reconnect-stack").unwrap();
    mutate_swift_fixture_panel(
        &mut writer,
        1,
        Operation::CreatePanel {
            id: existing_terminal.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "Existing terminal".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: stack.clone(),
            },
        },
        None,
    )
    .await;
    assert!(matches!(
        writer.call::<document::Flush>(&()).await,
        document::DocumentRpcResult::Value(1)
    ));

    let scene = NonZeroU64::new(1).unwrap();
    let workspace = MobileWorkspace::remote(scene, project.to_str().unwrap().into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let begin = |navigation: &mut MobileNavigation| {
        navigation
            .begin_workspace_open(scene, workspace.clone())
            .unwrap()
            .synchronize(ClientId::new("mobile-fixture").unwrap())
            .unwrap()
    };
    assert!(
        begin(&mut navigation)
            .finish(&mut navigation)
            .unwrap()
            .is_none()
    );
    assert!(navigation.history().recent().is_empty());

    assert!(
        connect_mobile(access.local_addr(), &identity(), &device)
            .await
            .is_err()
    );
    let incompatible = MobileDirectTransport::connect(
        loopback(),
        &device,
        *host.public_key(),
        access.local_addr(),
        VersionInfo {
            compatibility: cate_protocol::COMPATIBILITY_VERSION - 1,
            ..VersionInfo::default()
        },
        declare(&device),
        Instant::now() + WAIT,
    )
    .await;
    assert_eq!(
        incompatible.err().unwrap().kind(),
        io::ErrorKind::Unsupported
    );
    let mut retired_peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let mut retired = begin(&mut navigation);
    let retired_requests = retired
        .with_control(|core| core.take_requests().unwrap())
        .unwrap();
    let late_replies = exchange(&mut retired_peer, retired_requests).await;
    assert!(navigation.close_scene(scene));
    assert!(navigation.open_scene(scene, None));

    let mut peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let mut current = begin(&mut navigation);
    for late_reply in late_replies {
        assert!(
            retired
                .with_control(|core| core.receive(core.attachment().unwrap(), late_reply))
                .is_none()
        );
    }
    assert!(retired.finish(&mut navigation).unwrap().is_none());
    assert!(navigation.history().sidebar().is_empty());

    let (attachment, requests) = current.with_control(|core| {
        assert_eq!(core.document().state(), DocumentConnectionState::Synchronizing);
        let requests = core.take_requests().unwrap();
        assert!(matches!(&requests[..], [
            Message::Request { id: 1, method: subscribe, .. },
            Message::Request { id: 2, method: snapshot, .. },
        ] if subscribe == document::Subscribe::SPEC.name && snapshot == trust::Snapshot::SPEC.name));
        (core.attachment().unwrap(), requests)
    }).unwrap();
    let replies = exchange(&mut peer, requests).await;
    let reply = replies
        .iter()
        .find(|reply| matches!(reply, Message::Response { id: 1, .. }))
        .unwrap()
        .clone();
    let fetch = current
        .with_control(|core| {
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            assert_eq!(
                core.document().state(),
                DocumentConnectionState::Synchronizing
            );
            assert_eq!(core.trust().state(), TrustState::AwaitingDecision);
            core.take_bulk_fetch().expect("Direct snapshot bulk offer")
        })
        .unwrap();
    let bytes = peer.fetch(&fetch, Instant::now() + WAIT).await.unwrap();
    let requests = current
        .with_control(|core| {
            core.complete_bulk_fetch(&fetch, &bytes).unwrap();
            assert_eq!(core.document().state(), DocumentConnectionState::Live);
            assert!(!core.ready());
            core.decide_trust(false).unwrap();
            assert!(!core.ready());
            core.take_requests().unwrap()
        })
        .unwrap();
    assert!(navigation.history().recent().is_empty());
    let replies = exchange(&mut peer, requests).await;
    current
        .with_control(|core| {
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            assert_eq!(core.trust().state(), TrustState::Untrusted);
            assert!(core.ready());
        })
        .unwrap();
    let (mut session, initial) = current.finish(&mut navigation).unwrap().unwrap();
    let expected = writer.snapshot().await;
    assert_eq!(
        session.with_control(&navigation, |core| core
            .document()
            .projection()
            .unwrap()
            .confirmed()
            .clone()),
        Some(expected.clone())
    );
    assert_eq!(
        navigation.history().recent(),
        std::slice::from_ref(&workspace)
    );
    assert_eq!(
        navigation.history().sidebar(),
        std::slice::from_ref(&workspace)
    );
    assert_eq!(navigation.selected_workspace(scene), Some(&workspace));
    assert!(writer.call::<trust::Snapshot>(&()).await.decided);
    assert!(!writer.call::<trust::Snapshot>(&()).await.trusted);
    let view = session
        .with_control(&navigation, |core| {
            core.select_terminal(existing_terminal.clone()).unwrap()
        })
        .unwrap();

    session
        .with_control(&navigation, |core| core.decide_trust(true))
        .unwrap()
        .unwrap();
    drop(peer);
    assert_eq!(
        session.with_control(&navigation, |core| {
            core.connection_lost(initial);
            let result = core.take_trust_result().unwrap();
            assert!(result.requested);
            assert_eq!(
                result.result,
                Err(cate_client::TrustDecisionFailure::Disconnected)
            );
            assert!(!core.ready());
            assert!(core.terminal_snapshot(view).is_none());
            assert!(core.select_terminal(existing_terminal.clone()).is_none());
            core.document().state()
        }),
        Some(DocumentConnectionState::Disconnected)
    );
    assert_eq!(navigation.selected_workspace(scene), Some(&workspace));
    let panel = PanelId::new("mobile-reconnect-panel").unwrap();
    let change = DocumentMutation {
        epoch: expected.epoch.clone(),
        base_sequence: expected.sequence,
        key: OperationKey {
            client: ClientId::new("desktop-writer").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Created while mobile was offline".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Tab { stack, index: 1 },
            }],
            discard: Default::default(),
        },
    };
    assert!(matches!(
        writer.call::<document::Apply>(&change).await,
        document::DocumentRpcResult::Value(_)
    ));
    assert!(matches!(
        writer.call::<document::Flush>(&()).await,
        document::DocumentRpcResult::Value(2)
    ));

    let mut resumed_peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let (attachment, requests) = session
        .with_control(&navigation, |core| {
            let attached = core.attach().unwrap();
            assert_ne!(attached, initial);
            let requests = core.take_requests().unwrap();
            core.receive(initial, reply).unwrap();
            assert!(core.take_bulk_fetch().is_none());
            assert!(!core.ready());
            assert!(
                core.document()
                    .projection()
                    .unwrap()
                    .confirmed()
                    .document
                    .panels
                    .contains_key(&existing_terminal)
            );
            assert!(core.select_terminal(existing_terminal.clone()).is_none());
            (attached, requests)
        })
        .unwrap();
    let [
        Message::Request { method, params, .. },
        Message::Request {
            method: trust_method,
            ..
        },
    ] = &requests[..]
    else {
        panic!("expected document resume and fresh trust snapshot");
    };
    assert_eq!(method, document::Resume::SPEC.name);
    assert_eq!(trust_method, trust::Snapshot::SPEC.name);
    let resume: cate_protocol::DocumentResumeRequest =
        serde_json::from_value(params.clone()).unwrap();
    assert_eq!(
        (resume.epoch, resume.after),
        (expected.epoch, expected.sequence)
    );

    let replies = exchange(&mut resumed_peer, requests).await;
    let fetch = session
        .with_control(&navigation, |core| {
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            assert_eq!(core.trust().state(), TrustState::Untrusted);
            assert!(core.select_terminal(existing_terminal.clone()).is_none());
            core.take_bulk_fetch().unwrap()
        })
        .unwrap();
    assert_eq!(fetch.kind, DocumentBulkKind::Resume);
    let bytes = resumed_peer
        .fetch(&fetch, Instant::now() + WAIT)
        .await
        .unwrap();
    let resumed: cate_protocol::DocumentResumed = serde_json::from_slice(&bytes).unwrap();
    let cate_protocol::DocumentResumeState::Changes(changes) = resumed.state else {
        panic!("the same runtime epoch must resume with retained changes");
    };
    assert_eq!(changes.changes.len(), 1);
    let authoritative = writer.snapshot().await;
    session
        .with_control(&navigation, |core| {
            core.complete_bulk_fetch(&fetch, &bytes).unwrap();
            assert_eq!(core.document().state(), DocumentConnectionState::Live);
            assert!(core.ready());
            assert!(core.terminal_snapshot(view).is_none());
            assert!(core.select_terminal(existing_terminal.clone()).is_some());
            assert_eq!(
                core.document().projection().unwrap().confirmed(),
                &authoritative
            );
            assert!(authoritative.document.panels.contains_key(&panel));
        })
        .unwrap();
    assert_eq!(
        navigation.history().recent(),
        std::slice::from_ref(&workspace)
    );
    assert!(navigation.close_scene(scene));
    assert!(navigation.open_scene(scene, Some(&workspace)));
    assert!(
        session
            .with_control(&navigation, MobileWorkspaceControl::attach)
            .is_none()
    );

    let mut upload_peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let title = "Uploaded from mobile";
    let bytes: Arc<[u8]> = serde_json::to_vec(&DocumentMutation {
        epoch: authoritative.epoch,
        base_sequence: authoritative.sequence,
        key: OperationKey {
            client: ClientId::new("mobile-upload").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::SetTitle {
                id: panel.clone(),
                title: title.into(),
            }],
            discard: Default::default(),
        },
    })
    .unwrap()
    .into();
    let prepare = document::DocumentUploadRequest {
        upload: 1,
        length: bytes.len() as u64,
        sha256: Sha256::digest(&bytes).into(),
    };
    let document::DocumentRpcResult::Value(handle) =
        mobile_rpc::<document::PrepareUpload>(&mut upload_peer, 1, &prepare).await
    else {
        panic!("expected a mobile upload grant");
    };
    let effect = cate_client::DocumentBulkUpload {
        connection: attachment,
        upload: 1,
        handle,
        bytes,
    };
    assert!(
        resumed_peer
            .upload(&effect, Instant::now() + WAIT)
            .await
            .is_err()
    );
    upload_peer
        .upload(&effect, Instant::now() + WAIT)
        .await
        .unwrap();
    assert!(matches!(
        mobile_rpc::<document::ApplyUpload>(&mut upload_peer, 2, &effect.handle).await,
        document::DocumentRpcResult::Value(ack) if ack.sequence == authoritative.sequence + 1
    ));
    assert_eq!(writer.snapshot().await.document.panels[&panel].title, title);

    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn mobile_direct_observes_desktop_and_mobile_browser_navigation_in_order() {
    use cate_model::{BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTabOperation};

    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(device.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut desktop = local(&config, &host).await;
        set_swift_fixture_trust(&mut desktop, true).await;

        let panel = PanelId::new("mobile-browser").unwrap();
        let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
            id: panel.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: 1,
                expected_navigation,
                url: url.into(),
            },
        };
        let initial_url = "http://localhost:3000/";
        let remote_url = "http://localhost:3000/a";
        let mobile_url = "http://localhost:3000/b";
        mutate_swift_fixture_panels(
            &mut desktop,
            1,
            vec![
                Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("mobile-browser-stack").unwrap(),
                    },
                },
                navigate(0, initial_url),
            ],
            None,
        )
        .await;
        let mut mobile = connect_mobile(access.local_addr(), &host, &device)
            .await
            .unwrap();
        let expect_navigation = |snapshot: &DocumentSnapshot, navigation, url| {
            let browser = BrowserPanelState::from_panel(&snapshot.document.panels[&panel]).unwrap();
            assert_eq!(browser.active_tab, 1);
            assert_eq!(browser.tabs.len(), 1);
            assert_eq!(browser.tabs[0].id, 1);
            assert_eq!(browser.tabs[0].navigation, navigation);
            assert_eq!(browser.tabs[0].url, url);
        };
        let document::DocumentRpcResult::Value(initial) =
            mobile_rpc::<document::Snapshot>(&mut mobile, 1, &()).await
        else {
            panic!("the mobile Browser snapshot must be available");
        };
        expect_navigation(&initial, 1, initial_url);
        mutate_swift_fixture_panel(&mut desktop, 2, navigate(1, remote_url), None).await;
        let document::DocumentRpcResult::Value(remote) =
            mobile_rpc::<document::Snapshot>(&mut mobile, 2, &()).await
        else {
            panic!("the mobile client must observe the remote navigation");
        };
        expect_navigation(&remote, 2, remote_url);
        assert_eq!(remote.sequence, initial.sequence + 1);

        let change = DocumentMutation {
            epoch: remote.epoch.clone(),
            base_sequence: remote.sequence,
            key: OperationKey {
                client: ClientId::new("mobile-browser-caller").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![navigate(2, mobile_url)],
                discard: Default::default(),
            },
        };
        assert!(matches!(
            mobile_rpc::<document::Apply>(&mut mobile, 3, &change).await,
            document::DocumentRpcResult::Value(ack) if ack.sequence == remote.sequence + 1
        ));
        let written_by_mobile = desktop.snapshot().await;
        expect_navigation(&written_by_mobile, 3, mobile_url);

        mutate_swift_fixture_panel(&mut desktop, 3, navigate(3, BROWSER_NEW_TAB_URL), None).await;
        let document::DocumentRpcResult::Value(new_tab) =
            mobile_rpc::<document::Snapshot>(&mut mobile, 4, &()).await
        else {
            panic!("the mobile client must observe the later native internal page");
        };
        expect_navigation(&new_tab, 4, BROWSER_NEW_TAB_URL);
        assert_eq!(new_tab.sequence, written_by_mobile.sequence + 1);
        assert_eq!(new_tab.epoch, initial.epoch);
        assert_eq!(new_tab.document, desktop.snapshot().await.document);
        drop((mobile, desktop));
        stop.send(()).unwrap();
        timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
    })
    .await
    .expect("native mobile Browser document did not converge");
}

#[tokio::test]
async fn mobile_direct_reveal_stays_out_of_the_vault_after_a_browser_tab_and_panel_retire() {
    use cate_engine::browser_passwords::{MemoryVault, PasswordVault};
    use cate_model::{BrowserPanelState, BrowserTabOperation};
    use cate_protocol::{RpcErrorCode, browser_password_rpc as passwords};

    struct ObservedVault {
        contents: MemoryVault,
        reads: Arc<AtomicUsize>,
    }

    impl PasswordVault for ObservedVault {
        fn accounts(&self) -> io::Result<Vec<String>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.contents.accounts()
        }

        fn load(&self, account: &str) -> io::Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.contents.load(account)
        }

        fn store(&self, account: &str, item: &[u8]) -> io::Result<()> {
            self.contents.store(account, item)
        }

        fn delete(&self, account: &str) -> io::Result<bool> {
            self.contents.delete(account)
        }
    }

    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let reads = Arc::new(AtomicUsize::new(0));
        let config = EngineConfig::new(&root, &fixture.root().join("d"))
            .unwrap()
            .with_browser_passwords(Box::new(ObservedVault {
                contents: MemoryVault::default(),
                reads: reads.clone(),
            })).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let phone = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(phone.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut declaration = declare(&host);
        declaration.features.push("pageDriver".into());
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            declaration,
            Instant::now() + WAIT,
        ).await.unwrap();
        let mut owner = Peer::new(connection);
        let panel = PanelId::new("mobile-login-browser").unwrap();
        let url = "https://mobile.example.test/login";
        mutate_swift_fixture_panels(&mut owner, 1, vec![
            Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Private Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("mobile-login-stack").unwrap(),
                },
            },
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Open { url: Some(url.into()) },
            },
        ], None).await;
        let value = "private-native-login-fixture";
        let saved = owner.call::<passwords::Save>(&passwords::LoginDraft {
            origin: url.into(),
            username: "fixture-user".into(),
            password: value.into(),
            username_element: String::new(),
            password_element: String::new(),
        }).await.login;
        let mut mobile = connect_mobile(access.local_addr(), &host, &phone).await.unwrap();
        assert_eq!(
            mobile_rpc::<passwords::Lookup>(&mut mobile, 1, &passwords::LoginPage { url: url.into() }).await,
            [saved.clone()]
        );
        let before = reads.load(Ordering::Relaxed);
        assert!(before > 0);

        for (request, change) in [
            (2, Operation::EditBrowser { id: panel.clone(), operation: BrowserTabOperation::Close { tab: 2 } }),
            (3, Operation::RemovePanel { id: panel.clone() }),
        ] {
            mutate_swift_fixture_panel(&mut owner, request, change, None).await;
            let snapshot = owner.snapshot().await;
            if request == 2 {
                let browser = BrowserPanelState::from_panel(&snapshot.document.panels[&panel]).unwrap();
                assert!(browser.tabs.iter().all(|tab| tab.id != 2));
            } else {
                assert!(!snapshot.document.panels.contains_key(&panel));
            }
            let replies = exchange(&mut mobile, vec![passwords::Reveal::request(request, &saved).unwrap()]).await;
            assert!(matches!(replies.as_slice(),
                [Message::Response { id, reply: Reply::Error(error) }]
                    if *id == request && matches!(error.code, RpcErrorCode::Unauthorized | RpcErrorCode::MethodNotFound)
                        && !error.message.contains(value)
            ));
            assert_eq!(reads.load(Ordering::Relaxed), before);
        }
        let control = owner.call::<passwords::Reveal>(&saved).await.unwrap();
        assert!(control.password == value);
        assert!(reads.load(Ordering::Relaxed) > before);
        drop((mobile, owner));
        stop.send(()).unwrap();
        timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
    }).await.expect("private mobile password admission fixture timed out");
}
