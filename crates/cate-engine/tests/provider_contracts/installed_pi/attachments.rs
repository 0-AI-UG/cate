use super::*;
use agent_rpc::{PromptAction, PromptState, TerminalPromptChange};

const ORIGINAL_MARKER: &str = "original Pi attachment marker";
const ORIGINAL: &str = "original Pi attachment marker Ω\nsecond line 437\n";
const EDITED: &str = "edited after Pi queue acceptance";
const FILE: &str = "fixture-attachment.txt";
const WITHDRAWN_FILE: &str = "withdrawn-attachment.txt";
const WITHDRAWN_BYTES: &str = "withdrawn Pi attachment marker";
const WITHDRAWN_PROMPT: &str = "This withdrawn Pi prompt must stay out of the conversation.";

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_delivers_a_queued_attachment_for_its_exact_turn() {
    timeout(Duration::from_secs(50), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let checkout_file = workspace.join(FILE);
        fs::write(&checkout_file, ORIGINAL).unwrap();
        fs::write(workspace.join(WITHDRAWN_FILE), WITHDRAWN_BYTES).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let model = model::ModelFixture::bind().await;
        let provider = AgentProvider::Pi;
        let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, profile)])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let contracts: Vec<_> = contracts().into_iter().filter(|item| item.provider == provider).collect();
        create_panels(&mut peer, epoch.clone(), &contracts).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
        let [owned] = catalog.sessions.as_slice() else {
            panic!("expected one Pi launch terminal");
        };
        let mut request = launch(provider, owned.id.clone());
        request.prompt = None;
        let outcome = peer.call::<terminal_rpc::LaunchAgent>(&request).await.outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("Pi attachment launch failed: {outcome:?}");
        };
        let target = TerminalResource { session: owned.id.clone(), terminal };
        let idle = agent_rpc::ActivityEntry {
            session: target.session.clone(), terminal, provider, status: AgentStatus::Idle,
        };
        let running = agent_rpc::ActivityEntry { status: AgentStatus::Running, ..idle.clone() };
        activity(&mut peer, &idle).await;

        let first = &model::FIRST;
        terminal_input(&mut peer, epoch.clone(), terminal, 1, first.prompt).await;
        let response = model.request_with_file_context(first, None, &[ORIGINAL_MARKER, EDITED]).await;
        activity(&mut peer, &running).await;
        let queue = peer.call::<agent_rpc::TerminalPrompts>(&target).await;
        assert_eq!(queue.terminal, target);
        assert!(queue.text_files && queue.prompts.is_empty());
        assert_eq!(queue.attachment_checkout.as_deref(), workspace.to_str());
        let data = config.runtime.directory();
        assert!(stages(data).is_empty());
        let first_queued = peer.call::<agent_rpc::ChangeTerminalPrompt>(&TerminalPromptChange {
            terminal: target.clone(),
            expected_revision: queue.revision,
            action: PromptAction::EnqueueWithFiles { text: WITHDRAWN_PROMPT.into(), files: vec![WITHDRAWN_FILE.into()] },
        }).await;
        let [first_pending] = first_queued.prompts.as_slice() else {
            panic!("expected the first Pi attachment to wait behind the held response");
        };
        assert_eq!(first_pending.state, PromptState::Queued);
        let [first_stage]: [PathBuf; 1] = stages(data).try_into().expect("one stage for the first Pi attachment");
        assert_eq!(fs::read_to_string(first_stage.join("attachment-1.txt")).unwrap(), WITHDRAWN_BYTES);
        let queued = peer.call::<agent_rpc::ChangeTerminalPrompt>(&TerminalPromptChange {
            terminal: target.clone(),
            expected_revision: first_queued.revision,
            action: PromptAction::EnqueueWithFiles { text: model::QUEUED.prompt.into(), files: vec![FILE.into()] },
        }).await;
        assert_eq!(queued.terminal, target);
        assert!(queued.revision > first_queued.revision);
        let [head, pending] = queued.prompts.as_slice() else {
            panic!("expected two Pi prompts waiting behind the held model response");
        };
        assert!(head == first_pending, "the first attachment lost its queue position");
        assert_eq!(pending.state, PromptState::Queued);
        assert_eq!(pending.files, 1);
        assert_eq!(pending.text, model::QUEUED.prompt);
        assert_eq!(stages(data).len(), 2);
        let withdrawn = peer.call::<agent_rpc::ChangeTerminalPrompt>(&TerminalPromptChange {
            terminal: target.clone(),
            expected_revision: queued.revision,
            action: PromptAction::Withdraw { id: head.id },
        }).await;
        assert_eq!(withdrawn.terminal, target);
        assert!(withdrawn.revision > queued.revision);
        assert!(withdrawn.prompts.as_slice() == std::slice::from_ref(pending),
            "withdrawing the first attachment changed its successor");
        assert!(!first_stage.exists());
        let [stage]: [PathBuf; 1] = stages(data).try_into().expect("one private Pi attachment stage");
        let snapshot = stage.join("attachment-1.txt");
        fs::write(checkout_file, EDITED).unwrap();
        assert_eq!(fs::read_to_string(&snapshot).unwrap(), ORIGINAL);
        model::reply(response, first).await;

        let follow_up = &model::QUEUED;
        let response = model.request_with_file_context(follow_up, Some(ORIGINAL), &[EDITED, WITHDRAWN_BYTES, WITHDRAWN_PROMPT]).await;
        activity(&mut peer, &running).await;
        let consumed = peer.call::<agent_rpc::TerminalPrompts>(&target).await;
        assert!(consumed.terminal == target && consumed.revision > withdrawn.revision);
        assert!(consumed.prompts.is_empty());
        assert_eq!(fs::read_to_string(&snapshot).unwrap(), ORIGINAL);
        model::reply(response, follow_up).await;
        activity(&mut peer, &idle).await;
        assert!(!stage.exists() && stages(data).is_empty());
        let session = verify_transcript(&mut peer, &idle, follow_up).await;

        let manual = &model::AFTER_QUEUE;
        terminal_input(&mut peer, epoch.clone(), terminal, 2, manual.prompt).await;
        let response = model.request_with_file_context(manual, None, &[ORIGINAL_MARKER, EDITED, WITHDRAWN_BYTES, WITHDRAWN_PROMPT]).await;
        activity(&mut peer, &running).await;
        model::reply(response, manual).await;
        activity(&mut peer, &idle).await;
        assert_eq!(verify_transcript(&mut peer, &idle, manual).await, session);
        model.expect_no_request().await;
        terminal_input(&mut peer, epoch, terminal, 3, "/quit").await;
        wait_for_exit(&mut peer, terminal).await;
        let transcript = fs::read_to_string(pi_transcript(&root.join("home/pi"), &session)).unwrap();
        assert!(transcript.contains(manual.prompt));
        assert!(!transcript.contains(ORIGINAL_MARKER) && !transcript.contains(EDITED));
        assert!(!transcript.contains(WITHDRAWN_BYTES) && !transcript.contains(WITHDRAWN_PROMPT));
        assert!(stages(data).is_empty());
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        println!("pinned Pi withdrew one queued snapshot without affecting its successor, then received the surviving snapshot as user text on the exact authenticated turn and omitted attachments from the manual follow-up and saved transcript");
    }).await.expect("installed Pi attachment deadline");
}

fn stages(data: &Path) -> Vec<PathBuf> {
    fs::read_dir(data)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("prompt-attachments-")
        })
        .map(|entry| entry.path())
        .collect()
}
