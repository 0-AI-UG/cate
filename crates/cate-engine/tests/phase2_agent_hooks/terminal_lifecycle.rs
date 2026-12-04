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

        let source = peer
            .request::<terminal::Launch>(&terminal::LaunchRequest {
                operation: 2,
                program: FilePath::Utf8("/bin/cat".into()),
                ..request
            })
            .await;
        let LaunchOutcome::Started { terminal } = source.outcome else {
            panic!("recovery terminal did not launch: {:?}", source.outcome);
        };
        assert_eq!(
            peer.request::<terminal::Sessions>(&()).await.sessions[0].terminal,
            Some(terminal)
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("isolated terminal lifecycle fixture did not finish");
}
