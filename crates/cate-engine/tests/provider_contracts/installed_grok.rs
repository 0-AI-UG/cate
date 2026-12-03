use super::{Peer, contracts, create_panels, expect_activity, launch, resume::reply, wait_file};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    agent_rpc::{self, ConversationRole, PromptAction, PromptState, TerminalPromptChange},
    external_api::TerminalResource,
    terminal_rpc,
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "installed_grok/edits.rs"]
mod edits;
#[path = "installed_grok/phase2_tui_output.rs"]
mod phase2_tui_output;

const PROMPT: &str = "Return the Grok fixture marker.";
const ANSWER: &str = "Cate Grok fixture ready.";
const FOLLOW_UP: &str = "Continue the same Grok fixture conversation.";
const FOLLOW_UP_ANSWER: &str = "Cate Grok fixture continued.";
const MODEL: &str = "cate-fixture";
const PROVIDER: AgentProvider = AgentProvider::Grok;

// Keep the actual Grok command and Cate's generated hook bridge on the
// runtime-owned PTY. Retain the terminal until the admitted client sees usage.
const WRAPPER: &str = r#"#!/bin/sh
set -eu
terminal=$(/usr/bin/tty)
case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
if [ "$CATE_GROK_INTERACTIVE" = 0 ]; then
  test "$#" -eq 1
  set -- --single "$1" --verbatim --max-turns 1
else
  case "$#" in
    0) ;;
    2) test "$1" = --resume ;;
    *) exit 64 ;;
  esac
fi
/usr/bin/sandbox-exec \
  -D "root=$CATE_GROK_RUN" -D "binary=$CATE_GROK_BINARY" \
  -D "bridge=$CATE_GROK_BRIDGE" -D "endpoint=$CATE_GROK_ENDPOINT" \
  -D "socket=$CATE_SOCKET" -D "tty=$terminal" -f "$CATE_GROK_RUN/grok.sb" \
  "$CATE_GROK_BINARY" --model cate-fixture \
  --disable-web-search --no-subagents --trust ${CATE_GROK_APPROVE:+--always-approve} "$@"
if [ "$CATE_GROK_INTERACTIVE" = 0 ]; then
  : > "$CATE_GROK_RUN/awaiting-confirmation"
  IFS= read -r confirmation
  test "$confirmation" = "fixture complete"
fi
"#;

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing Grok fixture input {name}"))
}

fn launch_profile(root: &Path, interactive: bool) -> AgentLaunchProfile {
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let bridge = bin.join("cate");
    fs::copy(variable("CATE_TEST_CLI"), &bridge).unwrap();
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o500)).unwrap();
    let executable = bin.join("grok");
    fs::write(&executable, WRAPPER).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o500)).unwrap();
    let mut environment = BTreeMap::from([
        ("CATE_GROK_RUN".into(), root.to_str().unwrap().into()),
        ("CATE_GROK_BRIDGE".into(), bridge.to_str().unwrap().into()),
        ("CATE_GROK_BINARY".into(), variable("CATE_TEST_GROK_BINARY")),
        (
            "CATE_GROK_INTERACTIVE".into(),
            u8::from(interactive).to_string(),
        ),
        (
            "CATE_GROK_ENDPOINT".into(),
            variable("CATE_TEST_GROK_ENDPOINT"),
        ),
        ("TERM".into(), "xterm-256color".into()),
    ]);
    for key in [
        "HOME",
        "GROK_HOME",
        "TMPDIR",
        "PATH",
        "CATE_FIXTURE_KEY",
        "XAI_API_KEY",
    ] {
        environment.insert(key.into(), variable(key));
    }
    AgentLaunchProfile {
        executable,
        hook_bridge: Some(bridge),
        environment,
    }
}

#[tokio::test]
#[ignore = "requires pinned Grok and the isolated loopback model on arm64 macOS"]
async fn installed_grok_reports_cate_owned_usage() {
    drive(Scenario::Single).await;
}

#[tokio::test]
#[ignore = "requires pinned Grok and the isolated loopback model on arm64 macOS"]
async fn installed_grok_reports_usage_from_interactive_input() {
    drive(Scenario::Interactive).await;
}

#[tokio::test]
#[ignore = "requires pinned Grok and the isolated loopback model on arm64 macOS"]
async fn installed_grok_resumes_across_a_runtime_restart() {
    drive(Scenario::Resume).await;
}

#[tokio::test]
#[ignore = "requires pinned Grok and the isolated loopback model on arm64 macOS"]
async fn installed_grok_interrupts_an_interactive_turn() {
    drive(Scenario::Interrupt).await;
}

#[derive(Clone, Copy)]
enum Scenario {
    Single,
    Interactive,
    Resume,
    Interrupt,
}

async fn drive(scenario: Scenario) {
    let interactive = !matches!(scenario, Scenario::Single);
    let restart = matches!(scenario, Scenario::Resume);
    timeout(Duration::from_secs(if restart { 70 } else { 40 }), async {
        let root = PathBuf::from(variable("CATE_TEST_GROK_RUN")).canonicalize().unwrap();
        let runtime_root = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = root.join("project");
        let config = EngineConfig::new(&workspace, &runtime_root.root().join("d")).unwrap();
        let provider = PROVIDER;
        let profile = launch_profile(&root, interactive);
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(provider, profile.clone())]))
            .unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let contract: Vec<_> = contracts().into_iter().filter(|item| item.provider == provider).collect();
        create_panels(&mut peer, epoch, &contract).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
        let [owned] = catalog.sessions.as_slice() else {
            panic!("expected one Grok launch terminal");
        };
        let mut request = launch(provider, owned.id.clone());
        request.prompt = (!interactive).then(|| PROMPT.into());
        if interactive {
            request.terminal.history_lines = 200;
        }
        let outcome = peer.call::<terminal_rpc::LaunchAgent>(&request).await.outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("Grok launch failed: {outcome:?}");
        };
        let resource = TerminalResource { session: owned.id.clone(), terminal };
        let mut search = 0;
        if interactive {
            wait_for_screen(&mut peer, terminal, &mut search, "Cate fixture").await;
            terminal_input(&mut peer, &resource, 1, PROMPT.as_bytes()).await;
            wait_for_screen(&mut peer, terminal, &mut search, PROMPT).await;
            terminal_input(&mut peer, &resource, 2, b"\r").await;
        }
        wait_file(&root.join("model-request")).await;
        expect_activity(&mut peer, &resource.session, terminal, provider, AgentStatus::Running).await;
        if matches!(scenario, Scenario::Interrupt) {
            interrupt_turn(&mut peer, &resource, &root, &mut search).await;
            quit(&mut peer, &resource, &mut search, 6).await;
            wait_exit(&mut peer, terminal).await;
            drop(peer);
            stop.send(()).unwrap();
            serving.await.unwrap().unwrap();
            return;
        }
        fs::write(root.join("release-model"), []).unwrap();
        expect_activity(&mut peer, &resource.session, terminal, provider, AgentStatus::Idle).await;
        if interactive {
            wait_for_screen(&mut peer, terminal, &mut search, ANSWER).await;
        } else {
            wait_file(&root.join("awaiting-confirmation")).await;
        }

        let model = agent_rpc::LiveUsageModel {
            model: MODEL.into(),
            uncached_input: 19,
            cache_read: 0,
            cache_write: 0,
            output: 7,
            reasoning: 0,
        };
        let usage = wait_completed_usage(&mut peer, &resource, 1).await;
        assert_eq!(usage, std::slice::from_ref(&model));

        let provider_session = if restart {
            Some(verify_transcript(&mut peer, &resource, &[
                (ConversationRole::User, PROMPT),
                (ConversationRole::Assistant, ANSWER),
            ]).await)
        } else {
            None
        };
        if interactive {
            quit(&mut peer, &resource, &mut search, 3).await;
        } else {
            terminal_input(&mut peer, &resource, 1, b"fixture complete\r").await;
        }
        wait_exit(&mut peer, terminal).await;

        let historical = peer
            .call::<agent_rpc::HistoricalUsage>(&agent_rpc::HistoricalUsageRequest {
                provider,
                end_day: jiff::Timestamp::now().as_second().div_euclid(86_400) + 1,
                days: 2,
                boundaries_ms: None,
                scan: None,
            })
            .await;
        let agent_rpc::HistoricalUsageReply::Complete { buckets, .. } = historical else {
            panic!("one Grok conversation did not fit in its historical usage request");
        };
        let [bucket] = buckets.as_slice() else {
            panic!("expected one completed Grok usage bucket");
        };
        assert_eq!(bucket.tokens, model);
        let expected_cost = std::env::var_os("CATE_TEST_GROK_REPORTED_COST").map(|_| {
            agent_rpc::HistoricalUsageCost {
                usd_micros: 12_346,
                unpriced_records: 0,
            }
        });
        assert_eq!(bucket.cost, expected_cost);

        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        if let Some(provider_session) = provider_session {
            resume_turn(&config, &root, profile, &resource, &provider_session).await;
        }
        if interactive {
            println!("Pinned interactive Grok submitted typed PTY input, rendered the loopback reply, reported matching live and historical usage, and shut down normally.");
        } else {
            println!("Pinned Grok reported authenticated Running and Idle in its Cate-owned PTY, returned matching live and historical tokens, and exited cleanly.");
        }
    }).await.expect("installed Grok fixture deadline");
}

async fn interrupt_turn(
    peer: &mut Peer,
    resource: &TerminalResource,
    root: &Path,
    search: &mut u64,
) {
    let empty = terminal_call::<agent_rpc::TerminalPrompts>(peer, resource).await;
    assert!(empty.prompts.is_empty());
    let queued = terminal_call::<agent_rpc::ChangeTerminalPrompt>(
        peer,
        &TerminalPromptChange {
            terminal: resource.clone(),
            expected_revision: empty.revision,
            action: PromptAction::Enqueue {
                text: FOLLOW_UP.to_owned(),
            },
        },
    )
    .await;
    let [next] = queued.prompts.as_slice() else {
        panic!("expected one queued Grok follow-up");
    };
    assert_eq!(next.text, FOLLOW_UP);
    assert_eq!(next.state, PromptState::Queued);
    terminal_call::<agent_rpc::Interrupt>(peer, resource).await;
    wait_file(&root.join("model-cancelled")).await;
    // The pinned provider restores its input draft without a completion
    // hook. Cancellation alone therefore cannot drive the queued prompt.
    sleep(Duration::from_secs(1)).await;
    assert!(!root.join("model-request-2").exists());
    assert!(terminal_call::<agent_rpc::TerminalPrompts>(peer, resource).await == queued);
    let before = terminal_call::<agent_rpc::Activity>(peer, &()).await;
    assert!(before.turn_completions.is_empty());

    let withdrawn = terminal_call::<agent_rpc::ChangeTerminalPrompt>(
        peer,
        &TerminalPromptChange {
            terminal: resource.clone(),
            expected_revision: queued.revision,
            action: PromptAction::Withdraw { id: next.id },
        },
    )
    .await;
    assert!(withdrawn.prompts.is_empty() && withdrawn.revision > queued.revision);
    terminal_input(peer, resource, 3, b"\x15").await;
    terminal_input(peer, resource, 4, FOLLOW_UP.as_bytes()).await;
    wait_for_screen(peer, resource.terminal, search, FOLLOW_UP).await;
    terminal_input(peer, resource, 5, b"\r").await;
    wait_file(&root.join("model-request-2")).await;
    expect_activity(
        peer,
        &resource.session,
        resource.terminal,
        PROVIDER,
        AgentStatus::Running,
    )
    .await;
    fs::write(root.join("release-model-2"), []).unwrap();
    expect_activity(
        peer,
        &resource.session,
        resource.terminal,
        PROVIDER,
        AgentStatus::Idle,
    )
    .await;
    wait_for_screen(peer, resource.terminal, search, FOLLOW_UP_ANSWER).await;
    verify_transcript(
        peer,
        resource,
        &[
            (ConversationRole::User, PROMPT),
            (ConversationRole::User, FOLLOW_UP),
            (ConversationRole::Assistant, FOLLOW_UP_ANSWER),
        ],
    )
    .await;
}

async fn resume_turn(
    config: &EngineConfig,
    root: &Path,
    profile: AgentLaunchProfile,
    first: &TerminalResource,
    provider_session: &str,
) {
    use ConversationRole::{Assistant, User};
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(PROVIDER, profile)]))
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(config).await;
    let catalog = terminal_call::<terminal_rpc::Sessions>(&mut peer, &()).await;
    let [restored] = catalog.sessions.as_slice() else {
        panic!("expected one restored Grok terminal");
    };
    assert_eq!(restored.id.panel, first.session.panel);
    assert_ne!(restored.id.epoch, first.session.epoch);
    assert_eq!(restored.state, terminal_rpc::SessionState::Exited);
    assert!(restored.can_resume_agent);
    let source = terminal_call::<terminal_rpc::List>(&mut peer, &())
        .await
        .terminals
        .into_iter()
        .find(|info| Some(info.cursor.terminal) == restored.terminal)
        .expect("missing restored terminal cursor")
        .cursor;
    let request = terminal_rpc::ResumeAgentRequest {
        session: restored.id.clone(),
        operation: 1,
        source,
    };
    let resumed = terminal_call::<terminal_rpc::ResumeAgent>(&mut peer, &request).await;
    assert!(resumed.matches(&request));
    let terminal_rpc::LaunchOutcome::Started { terminal } = resumed.outcome else {
        panic!("Grok resume failed: {resumed:?}");
    };
    assert_ne!(Some(terminal), restored.terminal);
    assert_eq!(
        terminal_call::<terminal_rpc::ResumeAgent>(&mut peer, &request).await,
        resumed,
    );
    let live_terminals: Vec<_> = terminal_call::<terminal_rpc::List>(&mut peer, &())
        .await
        .terminals
        .into_iter()
        .filter(|info| info.exit.is_none())
        .map(|info| info.cursor.terminal)
        .collect();
    assert_eq!(live_terminals, [terminal]);
    let resource = TerminalResource {
        session: restored.id.clone(),
        terminal,
    };
    let mut search = 0;
    wait_for_screen(&mut peer, terminal, &mut search, "Cate fixture").await;
    terminal_input(&mut peer, &resource, 1, FOLLOW_UP.as_bytes()).await;
    wait_for_screen(&mut peer, terminal, &mut search, FOLLOW_UP).await;
    terminal_input(&mut peer, &resource, 2, b"\r").await;
    wait_file(&root.join("model-request-2")).await;
    expect_activity(
        &mut peer,
        &resource.session,
        terminal,
        PROVIDER,
        AgentStatus::Running,
    )
    .await;
    fs::write(root.join("release-model-2"), []).unwrap();
    expect_activity(
        &mut peer,
        &resource.session,
        terminal,
        PROVIDER,
        AgentStatus::Idle,
    )
    .await;
    wait_for_screen(&mut peer, terminal, &mut search, FOLLOW_UP_ANSWER).await;
    let continued = verify_transcript(
        &mut peer,
        &resource,
        &[
            (User, PROMPT),
            (Assistant, ANSWER),
            (User, FOLLOW_UP),
            (Assistant, FOLLOW_UP_ANSWER),
        ],
    )
    .await;
    assert_eq!(continued, provider_session);
    wait_completed_usage(&mut peer, &resource, 14).await;
    quit(&mut peer, &resource, &mut search, 3).await;
    wait_exit(&mut peer, terminal).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    println!(
        "Pinned Grok resumed its exact provider session across runtime restart and completed a second authenticated model turn."
    );
}

async fn verify_transcript(
    peer: &mut Peer,
    resource: &TerminalResource,
    expected: &[(ConversationRole, &str)],
) -> String {
    let request = agent_rpc::ConversationRequest {
        terminal: resource.clone(),
        older_than: None,
    };
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::Conversation>(peer, &request).await {
                Reply::Ok(value) => {
                    let page = agent_rpc::Conversation::decode_output(value).unwrap();
                    assert_eq!(&page.terminal, resource);
                    assert_eq!(page.provider, PROVIDER);
                    let messages: Vec<_> = page
                        .messages
                        .iter()
                        .map(|message| (message.role, message.text.as_str()))
                        .collect();
                    if messages == expected {
                        return page.provider_session;
                    }
                    assert!(
                        expected.starts_with(&messages),
                        "unexpected Grok transcript: {messages:?}"
                    );
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("Grok transcript unavailable: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Grok did not publish the exact conversation")
}

/// Grok writes `turn_completed` to its own transcript after the Stop hook, so
/// Idle alone does not prove the turn was persisted. Live usage is read from
/// those records: wait until they hold at least `output` tokens. A busy or
/// mid-append answer is retried.
async fn wait_completed_usage(
    peer: &mut Peer,
    resource: &TerminalResource,
    output: u64,
) -> Vec<agent_rpc::LiveUsageModel> {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::LiveUsage>(peer, resource).await {
                Reply::Ok(value) => {
                    let usage = agent_rpc::LiveUsage::decode_output(value).unwrap();
                    if usage.models.iter().map(|model| model.output).sum::<u64>() >= output {
                        return usage.models;
                    }
                }
                // Grok can append native updates while the admitted scan reads.
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict,
                    message,
                }) if message == "transcript changed during usage scan" => {}
                Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("Grok live usage failed: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Grok did not persist its completed turn usage")
}

async fn quit(peer: &mut Peer, resource: &TerminalResource, search: &mut u64, sequence: u64) {
    terminal_input(peer, resource, sequence, b"/quit").await;
    wait_for_screen(peer, resource.terminal, search, "/quit").await;
    terminal_input(peer, resource, sequence + 1, b"\r").await;
}

async fn wait_exit(peer: &mut Peer, terminal: u64) {
    timeout(Duration::from_secs(5), async {
        loop {
            let catalog = terminal_call::<terminal_rpc::List>(peer, &()).await;
            if let Some(exit) = catalog
                .terminals
                .iter()
                .find(|info| info.cursor.terminal == terminal)
                .and_then(|info| info.exit.as_ref())
            {
                assert_eq!(exit.code, Some(0));
                assert!(exit.signal.is_none());
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Grok fixture did not exit its owned PTY");
}

async fn terminal_input(peer: &mut Peer, resource: &TerminalResource, sequence: u64, bytes: &[u8]) {
    let command = terminal_rpc::TerminalCommand {
        epoch: resource.session.epoch.clone(),
        terminal: resource.terminal,
        sequence,
        action: terminal_rpc::TerminalAction::Input {
            bytes: bytes.to_vec(),
        },
    };
    let ack = terminal_call::<terminal_rpc::Control>(peer, &command).await;
    assert!(ack.matches(&command));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input {
            accepted: bytes.len() as u32
        }
    );
}

async fn terminal_call<M: RpcMethod>(peer: &mut Peer, request: &M::Params) -> M::Output {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<M>(peer, request).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(RpcError {
                    code: RpcErrorCode::ResourceExhausted,
                    ..
                }) => sleep(Duration::from_millis(20)).await,
                other => panic!("Grok {} failed: {other:?}", M::SPEC.name),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Grok {} stayed busy", M::SPEC.name))
}

async fn wait_for_screen(peer: &mut Peer, terminal: u64, search: &mut u64, text: &str) {
    timeout(Duration::from_secs(8), async {
        loop {
            let list = terminal_call::<terminal_rpc::List>(peer, &()).await;
            let current = list
                .terminals
                .into_iter()
                .find(|info| info.cursor.terminal == terminal)
                .unwrap();
            assert!(
                current.exit.is_none(),
                "Grok exited before displaying {text:?}"
            );
            *search += 1;
            let request = terminal_rpc::TerminalSearchRequest {
                search: *search,
                cursor: current.cursor,
                query: text.into(),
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
                other => panic!("could not observe Grok's terminal: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Grok did not display {text:?}"));
}
