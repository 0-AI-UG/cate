use super::*;

const LOGIN: &str = "/login";
const LOGIN_HINT: &str = "Press Enter to sign in";

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_setup_accepts_login_text_without_submitting_or_contacting_a_model() {
    observe_setup_editor(Duration::ZERO).await;
}

#[tokio::test]
#[ignore = "gap: native-pi-setup-does-not-prefill-login-editor"]
async fn installed_pi_setup_prepares_the_login_editor_before_any_input() {
    let (prefilled, hint) = observe_setup_editor(Duration::from_secs(15)).await;
    assert_eq!(
        (prefilled, hint),
        (true, true),
        "native SignIn should prefill /login and show Press Enter to sign in"
    );
}

async fn observe_setup_editor(prefill_window: Duration) -> (bool, bool) {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        // Keep the only permitted model endpoint private and verify it is never contacted.
        let model = model::ModelFixture::bind().await;
        let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
        let provider = AgentProvider::Pi;
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(provider, profile)]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        drop(trust);
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        let contract = contracts()
            .into_iter()
            .find(|row| row.provider == provider)
            .unwrap();
        create_panels(&mut peer, epoch.clone(), &[contract]).await;
        let mut request = launch(
            provider,
            peer.call::<terminal_rpc::Sessions>(&())
                .await
                .sessions
                .remove(0)
                .id,
        );
        request.prompt = None;
        request.setup = Some(terminal_rpc::AgentSetupAction::SignIn);
        request.terminal.size.cols = 120;
        let launch = peer.call::<terminal_rpc::LaunchAgent>(&request).await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = launch.outcome else {
            panic!("the pinned Pi setup terminal did not spawn: {launch:?}");
        };
        let mut screen = SetupScreen {
            terminal,
            search: 0,
        };
        let release = std::env::var("CATE_TEST_PI_RELEASE").unwrap();
        screen.wait_for(&mut peer, &release).await;
        let deadline = tokio::time::Instant::now() + prefill_window;
        let (prefilled, hint) = loop {
            let prefilled = screen.contains(&mut peer, LOGIN).await;
            let hint = screen.contains(&mut peer, LOGIN_HINT).await;
            if (prefilled && hint) || tokio::time::Instant::now() >= deadline {
                break (prefilled, hint);
            }
            sleep(Duration::from_millis(100)).await;
        };
        if !prefilled {
            let input = terminal_rpc::TerminalCommand {
                epoch,
                sequence: 1,
                terminal,
                action: terminal_rpc::TerminalAction::Input {
                    bytes: LOGIN.as_bytes().to_vec(),
                },
            };
            let receipt = peer.call::<terminal_rpc::Control>(&input).await;
            assert!(receipt.matches(&input));
            assert_eq!(
                receipt.outcome,
                terminal_rpc::TerminalOutcome::Input {
                    accepted: LOGIN.len() as u32,
                }
            );
            screen.wait_for(&mut peer, LOGIN).await;
        }
        model.expect_no_request().await;
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        model.expect_no_request().await;
        (prefilled, hint)
    })
    .await
    .expect("pinned Pi setup editor deadline")
}

struct SetupScreen {
    terminal: u64,
    search: u64,
}

impl SetupScreen {
    async fn wait_for(&mut self, peer: &mut Peer, query: &str) {
        timeout(Duration::from_secs(8), async {
            while !self.contains(peer, query).await {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("pinned Pi setup did not display {query:?}"));
    }

    async fn contains(&mut self, peer: &mut Peer, query: &str) -> bool {
        loop {
            let Some(info) = peer
                .call::<terminal_rpc::List>(&())
                .await
                .terminals
                .into_iter()
                .find(|info| info.cursor.terminal == self.terminal)
            else {
                return false;
            };
            assert!(
                info.exit.is_none(),
                "pinned Pi setup exited: {:?}",
                info.exit
            );
            self.search += 1;
            let request = terminal_rpc::TerminalSearchRequest {
                search: self.search,
                cursor: info.cursor,
                query: query.into(),
                case_sensitive: true,
                direction: terminal_rpc::TerminalSearchDirection::Next,
                origin: None,
            };
            match reply::<terminal_rpc::Search>(peer, &request).await {
                Reply::Ok(value) => {
                    let found = terminal_rpc::Search::decode_output(value).unwrap();
                    assert!(found.matches(&request));
                    return found.found.is_some();
                }
                Reply::Error(error)
                    if matches!(
                        error.code,
                        RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted
                    ) =>
                {
                    sleep(Duration::from_millis(25)).await;
                }
                other => panic!("searching the pinned Pi setup screen failed: {other:?}"),
            }
        }
    }
}
