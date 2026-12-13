//! Agents the person starts by typing their command in a shell.
use super::*;

/// The agent the fixture shell runs: it reports through the hooks the shell
/// installed, as the real CLI would.
#[tokio::test]
#[ignore = "spawned only by a disposable fixture shell"]
async fn hand_started_agent_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(20), async {
        assert!(std::env::var_os("CATE_AGENT_PROVIDER").is_none());
        let own = std::env::var("HAND_STARTED").unwrap();
        let settings = |provider: &str| -> Value {
            let path = match provider {
                "codex" => ".codex/hooks.json",
                _ => ".claude/settings.local.json",
            };
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        };
        let other = if own == "codex" {
            "claude-code"
        } else {
            "codex"
        };
        let payload = |event: &str, session: &str| {
            json!({
                "hook_event_name": event,
                "session_id": session,
                "turn_id": "typed-turn",
                "prompt": "typed by hand",
                "cwd": std::env::current_dir().unwrap(),
            })
        };
        generated_hook(
            &settings(&own),
            "SessionStart",
            &payload("SessionStart", &own),
        );
        fs::write(format!("{own}-open"), b"").unwrap();
        wait_for_file(Path::new(&format!("{own}-submit"))).await;
        generated_hook(
            &settings(&own),
            "UserPromptSubmit",
            &payload("UserPromptSubmit", &own),
        );
        // An agent this one runs never speaks for the terminal.
        let nested = settings(other)["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut nested = Command::new("/bin/sh")
            .args(["-c", &nested])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        serde_json::to_writer(nested.stdin.take().unwrap(), &payload("Stop", "nested")).unwrap();
        assert!(!nested.wait().unwrap().success());
        fs::write(format!("{own}-working"), b"").unwrap();
        wait_for_file(Path::new(&format!("{own}-quit"))).await;
    })
    .await
    .expect("the hand-started fixture agent did not finish");
}

async fn activity_until(
    peer: &mut Peer,
    expected: &[(AgentProvider, AgentStatus)],
) -> agent::ActivitySnapshot {
    let mut last = None;
    for _ in 0..100 {
        let snapshot = peer.call::<agent::Activity>(&()).await;
        let seen: Vec<_> = snapshot
            .entries
            .iter()
            .map(|entry| (entry.provider, entry.status))
            .collect();
        if seen == expected {
            return snapshot;
        }
        last = Some(seen);
        sleep(Duration::from_millis(50)).await;
    }
    panic!("activity is {last:?}, not {expected:?}");
}

/// A trusted workspace with one open shell, whose PATH finds the fixture agents.
struct Shell {
    workspace: PathBuf,
    peer: Peer,
    document: cate_engine::DocumentHandle,
    session: terminal::SessionId,
    terminal: u64,
    sequence: u64,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Shell {
    async fn open(
        root: &Path,
        agents: &[(AgentProvider, String)],
        environment: &[(&str, String)],
    ) -> Self {
        let workspace = root.join("p");
        let home = root.join("home");
        let bin = root.join("bin");
        for path in [&workspace, &home, &bin] {
            fs::create_dir(path).unwrap();
        }
        let bridge = root.join("Cate's hook bridge");
        symlink(
            std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI"),
            &bridge,
        )
        .unwrap();
        for (provider, script) in agents {
            // Auto: only agents this project already uses get hooks.
            let folder = match provider {
                AgentProvider::ClaudeCode => ".claude",
                AgentProvider::Codex => ".codex",
                AgentProvider::OpenCode => ".opencode",
                AgentProvider::Pi => ".pi",
            };
            fs::create_dir(workspace.join(folder)).unwrap();
            let executable = bin.join(provider.definition().executable);
            fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: environment
                    .iter()
                    .map(|(name, value)| ((*name).into(), value.clone()))
                    .chain([("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))])
                    .collect(),
            })
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                agents[0].0,
                AgentLaunchProfile {
                    executable: bin.join(agents[0].0.definition().executable),
                    environment: BTreeMap::new(),
                    hook_bridge: Some(bridge),
                },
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
        let panel = PanelId::new("hand-started").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &panel, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = connect_owner(&config).await;
        let session = peer
            .call::<terminal::Sessions>(&())
            .await
            .sessions
            .into_iter()
            .find(|info| info.id.panel == panel)
            .unwrap()
            .id;
        let opened = peer
            .call::<terminal::Shell>(&terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 100,
                palette: terminal::LaunchPalette {
                    ansi: [[10, 20, 30]; 16],
                    foreground: [232, 232, 232],
                    background: [23, 23, 23],
                    cursor: [222, 222, 222],
                },
            })
            .await;
        let terminal::LaunchOutcome::Started { terminal } = opened.launch.outcome else {
            panic!("the shell did not open: {opened:?}");
        };
        Self {
            workspace,
            peer,
            document,
            session,
            terminal,
            sequence: 0,
            shutdown,
            serving,
        }
    }

    async fn type_agent(&mut self, provider: AgentProvider) {
        self.sequence += 1;
        self.peer
            .call::<terminal::Control>(&terminal::TerminalCommand {
                epoch: self.session.epoch.clone(),
                sequence: self.sequence,
                terminal: self.terminal,
                action: terminal::TerminalAction::Input {
                    bytes: format!("{}\r", provider.definition().executable).into_bytes(),
                },
            })
            .await;
    }

    async fn close(self) {
        drop((self.peer, self.document));
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn an_agent_typed_into_a_shell_is_found_through_its_hook_until_it_quits() {
    timeout(Duration::from_secs(50), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let providers = [AgentProvider::ClaudeCode, AgentProvider::Codex];
        let agents = providers.map(|provider| {
            let script = format!(
                "HAND_STARTED={} CATE_TEST_PTY_CHILD=1 \"$CATE_AGENT_FIXTURE\" --ignored --exact shell_agents::hand_started_agent_child --nocapture",
                provider.as_str()
            );
            (provider, script)
        });
        let this = std::env::current_exe().unwrap();
        let environment = [("CATE_AGENT_FIXTURE", this.to_str().unwrap().to_owned())];
        let mut shell = Shell::open(&root, &agents, &environment).await;
        let workspace = shell.workspace.clone();
        assert!(workspace.join(".claude/settings.local.json").is_file());
        assert!(workspace.join(".codex/hooks.json").is_file());
        assert!(!workspace.join(".opencode").exists() && !workspace.join(".pi").exists());

        for provider in providers {
            let own = provider.as_str();
            activity_until(&mut shell.peer, &[]).await;
            shell.type_agent(provider).await;
            wait_for_file(&workspace.join(format!("{own}-open"))).await;
            let open = activity_until(&mut shell.peer, &[(provider, AgentStatus::Idle)]).await;
            assert_eq!(open.entries[0].session, shell.session);
            assert_eq!(open.entries[0].terminal, shell.terminal);

            fs::write(workspace.join(format!("{own}-submit")), b"").unwrap();
            wait_for_file(&workspace.join(format!("{own}-working"))).await;
            activity_until(&mut shell.peer, &[(provider, AgentStatus::Running)]).await;

            fs::write(workspace.join(format!("{own}-quit")), b"").unwrap();
            activity_until(&mut shell.peer, &[]).await;
        }
        shell.close().await;
    })
    .await
    .expect("the hand-started agent scenario did not finish");
}

/// The generated OpenCode and Pi extensions, loaded by Node as the CLIs load
/// them, put the context of the connected panels into the first prompt only.
#[tokio::test]
#[ignore = "needs CATE_TEST_NODE"]
async fn opencode_and_pi_extensions_add_the_connected_panels_to_the_prompt() {
    timeout(Duration::from_secs(40), async {
        let node =
            PathBuf::from(std::env::var_os("CATE_TEST_NODE").expect("inject the Node executable"));
        assert!(node.is_absolute() && node.is_file());
        for (provider, script) in [
            (
                AgentProvider::OpenCode,
                include_str!("opencode_context.mjs"),
            ),
            (AgentProvider::Pi, include_str!("pi_context.mjs")),
        ] {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let events = root.join("events.mjs");
            fs::write(&events, script).unwrap();
            let agent = (
                provider,
                "\"$CATE_TEST_NODE\" \"$CATE_TEST_SCRIPT\" 2> bridge-failure".to_owned(),
            );
            let environment = [
                ("CATE_TEST_NODE", node.to_str().unwrap().to_owned()),
                ("CATE_TEST_SCRIPT", events.to_str().unwrap().to_owned()),
            ];
            let mut shell = Shell::open(&root, &[agent], &environment).await;
            relation_prompt::attach_browser_to_agent(
                &shell.document,
                &shell.session.panel,
                "Checkout Browser",
            )
            .await;
            shell.type_agent(provider).await;
            wait_for_file(&shell.workspace.join("prompts-finished")).await;
            let contexts: Vec<Option<String>> =
                serde_json::from_slice(&fs::read(shell.workspace.join("prompt-contexts")).unwrap())
                    .unwrap();
            assert_eq!(contexts.len(), 2);
            assert!(
                contexts[0]
                    .as_deref()
                    .is_some_and(|text| text.contains("\"Checkout Browser\" (browser")),
                "{provider:?}: {contexts:?}"
            );
            assert_eq!(contexts[1], None, "{provider:?}");
            activity_until(&mut shell.peer, &[]).await;
            shell.close().await;
        }
    })
    .await
    .expect("the extension context scenario did not finish");
}
