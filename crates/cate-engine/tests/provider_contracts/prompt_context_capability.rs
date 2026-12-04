use super::*;
use serde_json::json;

#[tokio::test]
async fn owned_providers_advertise_and_enforce_their_native_file_context_capability() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("context.txt"), b"Isolated file context\n").unwrap();
        let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("pinned CLI fixture"));
        let contracts = contracts();
        let profiles = contracts
            .iter()
            .map(|contract| (contract.provider, profile(&root, &bridge, contract)))
            .collect();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        create_panels(&mut peer, epoch, &contracts).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;

        for contract in contracts {
            let provider = contract.provider;
            let provider_root = root.join(provider.as_str());
            let session = catalog
                .sessions
                .iter()
                .find(|row| row.id.panel == panel(provider))
                .unwrap()
                .id
                .clone();
            let mut request = launch(provider, session.clone());
            request.prompt = None;
            let launched = peer.call::<terminal_rpc::LaunchAgent>(&request).await;
            let terminal_rpc::LaunchOutcome::Started { terminal } = launched.outcome else {
                panic!(
                    "the private {provider:?} terminal did not launch: {:?}",
                    launched.outcome
                );
            };
            let target = TerminalResource { session, terminal };
            wait_file(&provider_root.join("ready")).await;

            let start = &contract.events[0];
            if let Some(pointer) = &start.command {
                let settings = fs::read(workspace.join(&contract.hook_path)).unwrap();
                let settings: Value = serde_json::from_slice(&settings).unwrap();
                let command = settings.pointer(pointer).unwrap().as_str().unwrap();
                fs::write(provider_root.join("command-0"), command).unwrap();
            }
            let mut payload = start.payload.clone();
            payload.insert("cwd".into(), json!(workspace));
            if provider == AgentProvider::Codex {
                payload.insert(
                    "transcript_path".into(),
                    json!(codex_transcript(&provider_root)),
                );
            }
            post(&provider_root, 0, &Value::Object(payload)).await;
            expect_activity(
                &mut peer,
                &target.session,
                terminal,
                provider,
                AgentStatus::Idle,
            )
            .await;

            let supports_files = matches!(
                provider,
                AgentProvider::ClaudeCode | AgentProvider::Codex | AgentProvider::Pi
            );
            let initial =
                check_file_capability(&mut peer, &target, &workspace, supports_files).await;
            if provider == AgentProvider::OpenCode {
                post_opencode_submit(&provider_root, 1, "other-session").await;
                let other = peer.call::<agent_rpc::TerminalPrompts>(&target).await;
                assert_eq!(other.revision, initial);
                assert!(!other.text_files);
                assert!(other.attachment_checkout.is_none());

                post_opencode_submit(&provider_root, 2, "fixture-session").await;
                let enabled = check_file_capability(&mut peer, &target, &workspace, true).await;
                assert!(enabled > initial);
            }
        }
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("isolated native provider file-context matrix deadline");
}

async fn post_opencode_submit(root: &Path, event: usize, session: &str) {
    post(
        root,
        event,
        &json!({
            "type": "cate.prompt.submit",
            "sessionID": session,
            "prompt": "Check the file",
        }),
    )
    .await;
}

async fn post(root: &Path, event: usize, payload: &Value) {
    fs::write(
        root.join(format!("payload-{event}")),
        serde_json::to_vec(payload).unwrap(),
    )
    .unwrap();
    fs::write(root.join(format!("send-{event}")), b"").unwrap();
    wait_file(&root.join(format!("accepted-{event}"))).await;
}

async fn check_file_capability(
    peer: &mut Peer,
    terminal: &TerminalResource,
    workspace: &Path,
    supported: bool,
) -> u64 {
    let queue = peer.call::<agent_rpc::TerminalPrompts>(terminal).await;
    assert_eq!(&queue.terminal, terminal);
    assert_eq!(queue.text_files, supported, "{:?}", terminal.session.panel);
    assert_eq!(
        queue.attachment_checkout.as_deref(),
        supported.then(|| workspace.to_str().unwrap())
    );
    assert!(queue.prompts.is_empty());
    let change = agent_rpc::TerminalPromptChange {
        terminal: terminal.clone(),
        expected_revision: queue.revision,
        action: agent_rpc::PromptAction::EnqueueWithFiles {
            text: "Check the file".into(),
            files: vec!["context.txt".into()],
        },
    };
    if supported {
        let receipt = peer.call::<agent_rpc::ChangeTerminalPrompt>(&change).await;
        assert_eq!(receipt.prompts.len(), 1);
        assert_eq!(receipt.prompts[0].files, 1);
    } else {
        timeout(WAIT, async {
            loop {
                let call = peer.send::<agent_rpc::ChangeTerminalPrompt>(&change).await;
                match peer.reply(call).await {
                    Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest => break,
                    Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                        sleep(Duration::from_millis(10)).await;
                    }
                    reply => panic!("unsupported provider admitted an attachment: {reply:?}"),
                }
            }
        })
        .await
        .expect("native file context rejection deadline");
        let after = peer.call::<agent_rpc::TerminalPrompts>(terminal).await;
        assert_eq!(after.revision, queue.revision);
        assert!(after.prompts.is_empty());
    }
    queue.revision
}
