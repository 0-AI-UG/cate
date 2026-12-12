use super::*;
use crate::responses::{AFTER_INTERRUPT, write_events};
use agent_rpc::{
    ConversationPoll, ConversationUpdate, PollConversation, PromptAction, PromptQueue, PromptState,
    TerminalPromptChange,
};
use std::io::ErrorKind;
use tokio::io::AsyncReadExt;

pub(super) async fn verify_interrupt() {
    verify_interrupt_with(InterruptInput::AgentAction).await;
}

enum InterruptInput {
    AgentAction,
    TerminalControlC,
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and local PTY access"]
async fn installed_codex_accepts_typed_control_c_and_keeps_its_interactive_session() {
    verify_interrupt_with(InterruptInput::TerminalControlC).await;
}

async fn verify_interrupt_with(interrupt: InterruptInput) {
    timeout(DEADLINE, async {
        let (run, fixture, command) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let workspace = command.get_current_dir().unwrap();
        let attachment = workspace.join("fixture-attachment.txt");
        fs::write(&attachment, "the original attached text").unwrap();
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                profile(&root, &command, fixture.address(), true),
            )]))
            .unwrap();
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
        let mut request = launch(AgentProvider::Codex, session.clone());
        request.prompt = None;
        let outcome = peer
            .call::<terminal_rpc::LaunchAgent>(&request)
            .await
            .outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("interactive Codex launch failed: {outcome:?}");
        };
        let owner = TerminalResource { terminal, session };
        let mut held = match fixture.hold_once(&FIRST_TURN).await {
            Ok(request) => request,
            Err(error) => panic!(
                "interactive Codex did not make a valid fixture Responses request: {error}\n{}\n{:?}",
                diagnostics(&root),
                reply::<terminal_rpc::List>(&mut peer, &()).await
            ),
        };
        activity(&mut peer, &owner, AgentStatus::Running, &root, "submit").await;
        let initial = authenticated_conversation(&mut peer, owner.clone(), &root).await;
        let empty = prompts(&mut peer, &owner).await;
        assert!(empty.prompts.is_empty());
        assert!(empty.text_files);
        let change = |file| TerminalPromptChange {
            terminal: owner.clone(),
            expected_revision: empty.revision,
            action: PromptAction::EnqueueWithFiles {
                text: AFTER_INTERRUPT.prompt.to_owned(),
                files: vec![file],
            },
        };
        assert!(matches!(
            reply::<agent_rpc::ChangeTerminalPrompt>(&mut peer, &change("../outside.txt".into())).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest
        ));
        let queued = peer
            .call::<agent_rpc::ChangeTerminalPrompt>(&change("fixture-attachment.txt".into()))
            .await;
        let [next] = queued.prompts.as_slice() else {
            panic!("expected one queued Codex prompt while the request is held");
        };
        assert_eq!(next.state, PromptState::Queued);
        assert_eq!(next.text, AFTER_INTERRUPT.prompt);
        assert_eq!(next.files, 1);
        fs::write(&attachment, "edited after enqueue").unwrap();

        let rename_sequence = match interrupt {
            InterruptInput::AgentAction => {
                peer.call::<agent_rpc::Interrupt>(&owner).await;
                1
            }
            InterruptInput::TerminalControlC => {
                input(&mut peer, &owner, 1, &[3]).await;
                2
            }
        };
        let disconnected = timeout(Duration::from_secs(5), held.read(&mut [0; 1]))
            .await
            .expect("interactive Codex did not cancel its pending Responses connection");
        assert!(
            matches!(disconnected, Ok(0))
                || disconnected.as_ref().is_err_and(|error| {
                    matches!(
                        error.kind(),
                        ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
                    )
                }),
            "unexpected Codex request data after interrupt: {disconnected:?}"
        );
        activity(&mut peer, &owner, AgentStatus::Idle, &root, "interrupt").await;

        let (mut next, request) = fixture
            .hold_request(&AFTER_INTERRUPT)
            .await
            .expect("interactive Codex did not make the queued Responses request after interrupt");
        activity(&mut peer, &owner, AgentStatus::Running, &root, "queued submit").await;
        let consumed = prompts(&mut peer, &owner).await;
        assert!(consumed.prompts.is_empty());
        assert!(consumed.revision > queued.revision);
        let paths: Vec<PathBuf> = request["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "developer")
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .flat_map(str::lines)
            .find_map(|line| serde_json::from_str(line).ok())
            .expect("pinned Codex delivered the attachment paths as hook context");
        let [staged] = paths.as_slice() else {
            panic!("expected exactly one staged attachment");
        };
        assert!(staged.starts_with(config.runtime.directory()));
        assert_eq!(fs::read_to_string(staged).unwrap(), "the original attached text");
        write_events(&mut next, &AFTER_INTERRUPT).await.unwrap();
        next.shutdown().await.unwrap();
        activity(&mut peer, &owner, AgentStatus::Idle, &root, "queued stop").await;
        assert!(!staged.exists());
        let completed = authenticated_conversation(&mut peer, owner.clone(), &root).await;
        assert_eq!(completed.terminal, owner);
        assert_eq!(completed.provider_session, initial.provider_session);
        assert_eq!(completed.generation, initial.generation);
        let [user, assistant] = completed.messages.last_chunk::<2>().unwrap();
        assert_eq!(user.role, agent_rpc::ConversationRole::User);
        assert_eq!(user.text, AFTER_INTERRUPT.prompt);
        assert_eq!(assistant.role, agent_rpc::ConversationRole::Assistant);
        assert_eq!(assistant.text, AFTER_INTERRUPT.reply);
        // Only the completed follow-up reached a model response.
        let usage = loop {
            match reply::<agent_rpc::LiveUsage>(&mut peer, &owner).await {
                Reply::Ok(value) => break agent_rpc::LiveUsage::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("interactive Codex live usage failed: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        };
        let tokens = agent_rpc::LiveUsageModel {
            model: crate::responses::MODEL.into(),
            uncached_input: 7,
            cache_read: 0,
            cache_write: 0,
            output: 4,
            reasoning: 0,
        };
        assert!(usage.valid());
        assert_eq!(usage.models, std::slice::from_ref(&tokens));
        let request = agent_rpc::HistoricalUsageRequest {
            provider: AgentProvider::Codex,
            end_day: jiff::Timestamp::now().as_second().div_euclid(86_400) + 1,
            days: 2,
            boundaries_ms: None,
            scan: None,
        };
        let historical = loop {
            match reply::<agent_rpc::HistoricalUsage>(&mut peer, &request).await {
                Reply::Ok(value) => {
                    break agent_rpc::HistoricalUsage::decode_output(value).unwrap();
                }
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("interactive Codex historical usage failed: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        };
        let agent_rpc::HistoricalUsageReply::Complete { buckets, .. } = historical else {
            panic!("one Codex conversation did not fit in one usage request");
        };
        let [bucket] = buckets.as_slice() else {
            panic!("expected one Codex historical usage bucket: {buckets:?}");
        };
        assert_eq!(bucket.tokens, tokens);
        verify_native_rename(&mut peer, &completed, &root, rename_sequence).await;
        input(&mut peer, &owner, rename_sequence + 1, &[4]).await;
        let exit = timeout(Duration::from_secs(5), async {
            loop {
                match reply::<terminal_rpc::List>(&mut peer, &()).await {
                    Reply::Ok(value) => {
                        if let Some(exit) = terminal_rpc::List::decode_output(value)
                            .unwrap()
                            .terminals
                            .into_iter()
                            .find(|info| info.cursor.terminal == owner.terminal)
                            .and_then(|info| info.exit)
                        {
                            return exit;
                        }
                    }
                    Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                    other => panic!("could not observe the interactive Codex exit: {other:?}"),
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Codex did not accept Ctrl+D after the follow-up turn");
        assert_eq!(exit.code, Some(0));
        assert_eq!(exit.signal, None);
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        println!("pinned interactive Codex canceled its held request, received a private snapshot of the queued attachment through the authenticated submit hook, and exposed matching live and historical usage for the completed follow-up");
    })
    .await
    .expect("interactive Codex interrupt deadline");
}

async fn verify_native_rename(
    peer: &mut Peer,
    completed: &agent_rpc::ConversationPage,
    root: &Path,
    sequence: u64,
) {
    const TITLE: &str = "Cate Codex fixture café λ";
    let owner = &completed.terminal;
    let mut poll = ConversationPoll {
        terminal: owner.clone(),
        after: None,
    };
    let ConversationUpdate::Snapshot { revision, snapshot } =
        peer.call::<PollConversation>(&poll).await
    else {
        panic!("expected the installed Codex conversation snapshot before /rename");
    };
    assert!(snapshot.page.as_ref() == Some(completed));
    assert_ne!(snapshot.provider_title.as_deref(), Some(TITLE));
    poll.after = Some(revision);

    let rename = format!("\x1b[200~/rename {TITLE}\x1b[201~\r");
    input(peer, owner, sequence, rename.as_bytes()).await;
    timeout(Duration::from_secs(5), async {
        loop {
            match peer.call::<PollConversation>(&poll).await {
                ConversationUpdate::Snapshot { revision, snapshot } => {
                    assert_eq!(snapshot.terminal, *owner);
                    assert_eq!(snapshot.generation, completed.generation);
                    assert!(snapshot.page.as_ref() == Some(completed));
                    if snapshot.provider_title.as_deref() == Some(TITLE) {
                        break;
                    }
                    poll.after = Some(revision);
                }
                ConversationUpdate::Patch { .. } => {
                    panic!("Codex /rename changed the conversation messages");
                }
                ConversationUpdate::Unchanged { .. } => {}
            }
        }
    })
    .await
    .expect("the installed Codex /rename did not publish its title");

    let index = fs::read_to_string(root.join("home/codex/session_index.jsonl")).unwrap();
    assert!(index.split_terminator('\n').any(|line| {
        serde_json::from_str::<Value>(line).is_ok_and(|entry| {
            entry["id"] == completed.provider_session.as_str() && entry["thread_name"] == TITLE
        })
    }));
    println!(
        "pinned interactive Codex persisted its exact native /rename title without changing the conversation page or generation"
    );
}

async fn prompts(peer: &mut Peer, owner: &TerminalResource) -> PromptQueue {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::Prompts>(peer, &owner.session).await {
                Reply::Ok(value) => return agent_rpc::Prompts::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("could not observe the interactive Codex prompt queue: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("interactive Codex prompt queue observation deadline")
}

async fn activity(
    peer: &mut Peer,
    owner: &TerminalResource,
    status: AgentStatus,
    root: &Path,
    phase: &str,
) {
    let expected = agent_rpc::ActivityEntry {
        session: owner.session.clone(),
        terminal: owner.terminal,
        provider: AgentProvider::Codex,
        status,
    };
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::Activity>(peer, &()).await {
                Reply::Ok(value) => {
                    if agent_rpc::Activity::decode_output(value)
                        .unwrap()
                        .entries
                        .contains(&expected)
                    {
                        break;
                    }
                }
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("could not observe interactive Codex activity: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "interactive Codex did not report authenticated {status:?} after {phase}\n{}",
            diagnostics(root)
        )
    });
}

async fn input(peer: &mut Peer, owner: &TerminalResource, sequence: u64, bytes: &[u8]) {
    let accepted = u32::try_from(bytes.len()).unwrap();
    let command = terminal_rpc::TerminalCommand {
        epoch: owner.session.epoch.clone(),
        sequence,
        terminal: owner.terminal,
        action: terminal_rpc::TerminalAction::Input {
            bytes: bytes.to_vec(),
        },
    };
    let ack = peer.call::<terminal_rpc::Control>(&command).await;
    assert!(ack.matches(&command));
    assert_eq!(
        ack.outcome,
        terminal_rpc::TerminalOutcome::Input { accepted }
    );
}
