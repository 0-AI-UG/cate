use super::*;

#[tokio::test]
async fn failed_terminal_spawn_leaves_no_live_binding_and_allows_retry() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let invalid = fixture.root().join("failed-shell");
        fs::write(
            &invalid,
            format!("#!{}\n", fixture.root().join("no-interpreter").display()),
        )
        .unwrap();
        fs::set_permissions(&invalid, fs::Permissions::from_mode(0o700)).unwrap();

        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let panel_id = PanelId::new("terminal-lifecycle").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (read, write) = owner_peer(&config).await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        let session = peer
            .request::<terminal::Sessions>(&())
            .await
            .sessions
            .remove(0)
            .id;
        let options = shell_request(session.clone());
        let request = terminal::LaunchRequest {
            session: session.clone(),
            operation: 1,
            program: FilePath::Utf8(invalid.to_str().unwrap().into()),
            args: Vec::new(),
            environment: BTreeMap::new(),
            size: options.size,
            history_lines: options.history_lines,
            palette: options.palette,
        };
        let failed = peer.request::<terminal::Launch>(&request).await;
        assert_eq!(
            failed.outcome,
            LaunchOutcome::Rejected {
                reason: terminal::LaunchRejection::Internal
            }
        );
        let row = peer
            .request::<terminal::Sessions>(&())
            .await
            .sessions
            .remove(0);
        assert_eq!(row.id, session);
        assert_eq!(row.state, terminal::SessionState::Idle);
        assert_eq!(row.terminal, None);
        assert!(
            peer.request::<terminal::List>(&())
                .await
                .terminals
                .is_empty()
        );
        let id = peer.next_request;
        peer.next_request += 1;
        let prompt = agent::PromptChange {
            session: session.clone(),
            expected_revision: 0,
            action: agent::PromptAction::Enqueue {
                text: "hello".into(),
            },
        };
        assert!(matches!(
            rpc_reply::<agent::ChangePrompt>(&mut peer.read, &mut peer.write, id, &prompt).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));

        let executable = fixture.root().join("recovered-command");
        script(
            &executable,
            "printf 'ready' > recovered-launch.pending && /bin/mv recovered-launch.pending recovered-launch && exec /bin/cat",
        );
        let prepared = terminal::LaunchRequest {
            operation: 2,
            program: FilePath::Utf8(executable.to_str().unwrap().into()),
            ..request
        };
        assert!(prepared.valid());
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        let revoked = peer.request::<terminal::Launch>(&prepared).await;
        assert_eq!(
            revoked.outcome,
            LaunchOutcome::Rejected {
                reason: terminal::LaunchRejection::Untrusted
            }
        );
        assert!(
            peer.request::<terminal::List>(&())
                .await
                .terminals
                .is_empty()
        );
        assert!(!workspace.join("recovered-launch").exists());

        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let source = peer
            .request::<terminal::Launch>(&terminal::LaunchRequest {
                operation: 3,
                ..prepared
            })
            .await;
        let LaunchOutcome::Started { terminal } = source.outcome else {
            panic!("recovery terminal did not launch: {:?}", source.outcome);
        };
        assert_eq!(
            peer.request::<terminal::Sessions>(&()).await.sessions[0].terminal,
            Some(terminal)
        );
        wait_for_file(&workspace.join("recovered-launch")).await;
        assert_eq!(
            fs::read(workspace.join("recovered-launch")).unwrap(),
            b"ready"
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("isolated terminal lifecycle fixture did not finish");
}

#[tokio::test]
async fn shell_input_and_registered_agent_argv_follow_distinct_native_launch_routes() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join("claude");
        script(
            &executable,
            r#"
set -eu
if [ "${1-}" = --resume ]; then
    receipt=shell-input
else
    receipt=agent-argv
fi
printf '%s\0' "$@" > "$receipt.part"
/bin/mv "$receipt.part" "$receipt"
exec /bin/cat
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut profile = shell(home);
        profile.preferred.as_mut().unwrap().args = vec!["-i".into()];
        profile.environment.insert(
            "PATH".into(),
            format!("{}:/bin:/usr/bin", fixture.root().display()),
        );
        let mut runtime = config.start_local_terminals_with_shell(profile).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let shell_panel = PanelId::new("shell-input-launch").unwrap();
        let agent_panel = PanelId::new("agent-argv-launch").unwrap();
        add_terminal(runtime.document_handle(), &shell_panel, 1, None).await;
        add_terminal(runtime.document_handle(), &agent_panel, 2, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (read, write) = owner_peer(&config).await;
        let mut peer = ActivityPeer { read, write, next_request: 1 };
        let sessions = peer.request::<terminal::Sessions>(&()).await.sessions;
        let session = |panel: &PanelId| {
            sessions.iter().find(|row| row.id.panel == *panel).unwrap().id.clone()
        };

        let shell = peer.request::<terminal::Shell>(&shell_request(session(&shell_panel))).await;
        assert_eq!(shell.resolution.program, FilePath::Utf8("/bin/sh".into()));
        let LaunchOutcome::Started { terminal } = shell.launch.outcome else {
            panic!("native shell launch failed: {:?}", shell.launch.outcome);
        };
        let input = b"claude --resume abc\r".to_vec();
        let accepted = peer.request::<terminal::Control>(&terminal::TerminalCommand {
            epoch: shell.launch.session.epoch,
            sequence: 1,
            terminal,
            action: terminal::TerminalAction::Input { bytes: input.clone() },
        }).await;
        assert_eq!(accepted.outcome, terminal::TerminalOutcome::Input { accepted: input.len() as u32 });
        wait_for_file(&workspace.join("shell-input")).await;
        assert_eq!(fs::read(workspace.join("shell-input")).unwrap(), b"--resume\0abc\0");
        assert!(peer.request::<agent::Activity>(&()).await.entries.is_empty());

        let agent = AgentLaunchRequest {
            provider: AgentProvider::ClaudeCode,
            prompt: None,
            terminal: shell_request(session(&agent_panel)),
            setup: None,
        };
        let mut invalid = serde_json::to_value(&agent).unwrap();
        invalid["provider"] = serde_json::json!("unregistered-launch-intent");
        let id = peer.next_request;
        peer.next_request += 1;
        peer.write.enqueue(&Frame::Control(Message::Request {
            id,
            method: terminal::LaunchAgent::SPEC.name.into(),
            params: invalid,
        })).unwrap();
        peer.write.flush().await.unwrap();
        assert!(matches!(
            peer.read.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response { id: actual, reply: Reply::Error(error) }))
                if actual == id && error.code == RpcErrorCode::InvalidRequest
        ));
        assert!(!workspace.join("agent-argv").exists());
        assert!(
            peer.request::<terminal::Sessions>(&()).await.sessions.iter().any(|row| {
                row.id == agent.terminal.session && row.state == terminal::SessionState::Idle && row.terminal.is_none()
            })
        );

        let launched = peer.request::<terminal::LaunchAgent>(&agent).await;
        assert!(matches!(launched.outcome, LaunchOutcome::Started { terminal: agent_terminal } if agent_terminal != terminal));
        assert_eq!(launched.session, agent.terminal.session);
        wait_for_file(&workspace.join("agent-argv")).await;
        assert_eq!(
            fs::read(workspace.join("agent-argv")).unwrap(),
            b"\0"
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable native terminal launch intents did not settle");
}
