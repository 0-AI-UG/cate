use super::*;
use cate_engine::{ShellCandidate, TerminalShellProfile};

#[tokio::test]
async fn provider_tui_completion_observes_cursor_addressed_fragments() {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join(PROVIDER.definition().executable);
        fs::write(
            &executable,
            b"#!/bin/sh\nprintf '418\\033[2;1Htimestamp\\033[1;4H73'\nexec /bin/cat\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            })
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                PROVIDER,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
                    hook_bridge: None,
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
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        let contract = contracts()
            .into_iter()
            .find(|contract| contract.provider == PROVIDER)
            .unwrap();
        create_panels(&mut peer, epoch.clone(), &[contract]).await;
        let catalog = terminal_call::<terminal_rpc::Sessions>(&mut peer, &()).await;
        let session = catalog.sessions[0].id.clone();
        let started =
            terminal_call::<terminal_rpc::LaunchAgent>(&mut peer, &launch(PROVIDER, session)).await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = started.outcome else {
            panic!(
                "the disposable provider terminal did not launch: {:?}",
                started.outcome
            );
        };
        let mut search = 0;
        wait_for_screen(&mut peer, terminal, &mut search, "41873").await;
        wait_for_screen(&mut peer, terminal, &mut search, "timestamp").await;

        let input = terminal_call::<terminal_rpc::Control>(
            &mut peer,
            &terminal_rpc::TerminalCommand {
                epoch,
                sequence: 1,
                terminal,
                action: terminal_rpc::TerminalAction::Input { bytes: vec![4] },
            },
        )
        .await;
        assert_eq!(
            input.outcome,
            terminal_rpc::TerminalOutcome::Input { accepted: 1 }
        );
        let missing_answer = tokio::spawn(async move {
            wait_for_screen(&mut peer, terminal, &mut search, "never emitted completion").await;
        });
        let exit = timeout(Duration::from_secs(2), missing_answer)
            .await
            .expect("the completion observer waited for its full deadline after provider exit")
            .expect_err("the provider exited without displaying its expected completion");
        let panic = exit.into_panic();
        assert!(
            panic
                .downcast_ref::<String>()
                .is_some_and(|text| text.contains("exited before displaying")),
            "the completion observer did not report premature exit"
        );
        drop(trust);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable provider screen did not show its cursor-addressed answer");
}
