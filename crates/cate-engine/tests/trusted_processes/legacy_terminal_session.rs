//! Terminal session transitions observed through actual owned PTYs.
use super::*;
use cate_protocol::{Reply, RpcMethod, file_rpc::FilePath, terminal_rpc as rpc};

#[test]
#[ignore = "gap: terminal-command-automatic-shell-continuation"]
fn zero_and_one_command_exit_automatically_start_one_shell_per_panel() {
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("isolated-home");
        fs::create_dir(&home).unwrap();
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "printf 'FALLBACK READY\\n'; exec /bin/cat".into(),
                ],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        };
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(93), false).await;
        create_caller_panels(&mut peer, &epoch, &["exit-zero", "exit-one"]).await;
        let pending = session_catalog(&mut peer).await.sessions;
        assert_eq!(pending.len(), 2);
        assert!(
            pending
                .iter()
                .all(|session| session.state == rpc::SessionState::Idle
                    && session.terminal.is_none())
        );
        let mut expected = Vec::new();
        for (panel, code) in [("exit-zero", 0), ("exit-one", 1)] {
            let id = pending
                .iter()
                .find(|session| session.id.panel.as_str() == panel)
                .unwrap()
                .id
                .clone();
            let launch = rpc::LaunchRequest {
                session: id.clone(),
                operation: 1,
                program: FilePath::Utf8("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    format!("printf 'COMMAND FINISHED\\n'; exit {code}"),
                ],
                environment: BTreeMap::new(),
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 32,
                palette: terminal_options().palette,
            };
            let Reply::Ok(value) = launch_rpc(&mut peer, &launch).await else {
                panic!("the private command did not obtain a launch receipt");
            };
            let rpc::LaunchOutcome::Started { terminal } =
                rpc::Launch::decode_output(value).unwrap().outcome
            else {
                panic!("command must start in a real PTY");
            };
            expected.push((id, terminal, code));
        }
        for (id, terminal, code) in &expected {
            let exited = timeout(Duration::from_secs(3), continuation_exited(&mut peer, id))
                .await
                .expect("private command did not report its exit");
            assert_eq!(exited.terminal, Some(*terminal));
            assert!(exited.can_continue);
            let catalog = terminal_catalog(&mut peer).await;
            let exit = catalog
                .terminals
                .iter()
                .find(|info| info.cursor.terminal == *terminal)
                .unwrap()
                .exit
                .unwrap();
            assert_eq!(exit.code, Some(*code));
            assert_eq!(exit.signal, None);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let settled = loop {
            let current = session_catalog(&mut peer).await.sessions;
            if current
                .iter()
                .all(|info| info.state == rpc::SessionState::Running)
                || tokio::time::Instant::now() >= deadline
            {
                break current;
            }
            sleep(Duration::from_millis(25)).await;
        };
        drop((trust, peer));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(settled.len(), 2);
        for (id, old_terminal, code) in expected {
            let observed = settled.iter().find(|info| info.id == id).unwrap();
            assert!(
                observed.state == rpc::SessionState::Running
                    && observed.terminal.is_some()
                    && observed.terminal != Some(old_terminal),
                "real exit {code} retained {observed:?} instead of automatically starting a new shell in the same panel"
            );
        }
    });
}
