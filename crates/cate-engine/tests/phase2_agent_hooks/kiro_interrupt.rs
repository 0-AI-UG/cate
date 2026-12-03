use super::*;
use cate_model::AgentStatus;
use std::io::Read;

const KIRO_SESSION: &str = "sess_12345678-1234-4123-8123-123456789abc";

fn read_interrupt(marker: &str) {
    let mut key = [0];
    std::io::stdin().read_exact(&mut key).unwrap();
    assert_eq!(key, [3]);
    fs::write(marker, b"").unwrap();
}

fn hook(event: &str, turn: Option<&str>) -> api::AgentHookReport {
    let mut payload = serde_json::json!({
        "hook_event_name": event,
        "session_id": KIRO_SESSION,
    })
    .as_object()
    .unwrap()
    .clone();
    if let Some(turn) = turn {
        payload.insert("turn_id".into(), turn.into());
    }
    api::AgentHookReport { payload }
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Kiro fixture PTY"]
async fn kiro_hook_fixture() {
    timeout(Duration::from_secs(12), async {
        let (mut read, mut write) = hook_peer().await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 1, &hook("SessionStart", None)).await;
        fs::write("kiro-session-started", b"").unwrap();
        read_interrupt("kiro-idle-interrupt-read");

        wait_for_file(Path::new("start-kiro-turn")).await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 2, &hook("UserPromptSubmit", None))
            .await;
        fs::write("kiro-turn-started", b"").unwrap();
        read_interrupt("kiro-turn-interrupt-read");
        read_interrupt("kiro-repeat-interrupt-read");

        wait_for_file(Path::new("start-replacement-turn")).await;
        for (request, turn) in [(3, "old"), (4, "replacement")] {
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                request,
                &hook("UserPromptSubmit", Some(turn)),
            )
            .await;
        }
        fs::write("kiro-replacement-started", b"").unwrap();
        wait_for_file(Path::new("send-stale-stop")).await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 5, &hook("Stop", Some("old"))).await;
        fs::write("kiro-stale-stop-replied", b"").unwrap();
        wait_for_file(Path::new("retire-kiro")).await;
    })
    .await
    .expect("disposable Kiro fixture did not finish");
}

struct KiroPeer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next_request: u64,
}

impl KiroPeer {
    async fn request<M: RpcMethod>(&mut self, request: &M::Params) -> M::Output {
        loop {
            let id = self.next_request;
            self.next_request += 1;
            match rpc_reply::<M>(&mut self.read, &mut self.write, id, request).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(100)).await;
                }
                reply => panic!("{} rejected: {reply:?}", M::SPEC.name),
            }
        }
    }

    async fn ctrl_c(
        &mut self,
        sequence: u64,
        target: &api::TerminalResource,
    ) -> terminal::TerminalOutcome {
        self.request::<terminal::Control>(&terminal::TerminalCommand {
            epoch: target.session.epoch.clone(),
            sequence,
            terminal: target.terminal,
            action: terminal::TerminalAction::Input { bytes: vec![3] },
        })
        .await
        .outcome
    }
}

fn status(snapshot: &agent::ActivitySnapshot, target: &api::TerminalResource) -> AgentStatus {
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.session == target.session && entry.terminal == target.terminal)
        .unwrap();
    assert_eq!(entry.provider, AgentProvider::Kiro);
    entry.status
}

#[tokio::test]
async fn real_kiro_interrupts_complete_only_the_currently_running_turn() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture
            .root()
            .join(AgentProvider::Kiro.definition().executable);
        script(
            &executable,
            r#"
stty -icanon -isig -echo min 1 time 0 || exit 1
exec "$CATE_AGENT_FIXTURE" --ignored --exact kiro_interrupt::kiro_hook_fixture --nocapture
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Kiro,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([(
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe().unwrap().to_str().unwrap().into(),
                    )]),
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
        let panel_id = PanelId::new("kiro-interrupt").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target =
            launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Kiro).await;
        let mut peer = KiroPeer {
            read,
            write,
            next_request: 3,
        };
        wait_for_file(&workspace.join("kiro-session-started")).await;
        assert_eq!(
            peer.ctrl_c(1, &target).await,
            terminal::TerminalOutcome::Input { accepted: 1 }
        );
        wait_for_file(&workspace.join("kiro-idle-interrupt-read")).await;
        let idle = peer.request::<agent::Activity>(&()).await;
        assert_eq!(status(&idle, &target), AgentStatus::Idle);
        assert!(idle.turn_completions.is_empty());

        fs::write(workspace.join("start-kiro-turn"), b"").unwrap();
        wait_for_file(&workspace.join("kiro-turn-started")).await;
        let running = peer.request::<agent::Activity>(&()).await;
        assert_eq!(status(&running, &target), AgentStatus::Running);
        assert_eq!(
            peer.ctrl_c(2, &target).await,
            terminal::TerminalOutcome::Input { accepted: 1 }
        );
        wait_for_file(&workspace.join("kiro-turn-interrupt-read")).await;
        let completed = timeout(
            Duration::from_secs(3),
            peer.request::<agent::PollActivity>(&running.cursor),
        )
        .await
        .expect("runtime did not publish the Kiro synthetic turn end");
        assert_eq!(status(&completed, &target), AgentStatus::Idle);
        assert_ne!(completed.cursor, running.cursor);
        assert!(completed.turn_completions.is_empty());
        assert_eq!(
            peer.ctrl_c(3, &target).await,
            terminal::TerminalOutcome::Input { accepted: 1 }
        );
        wait_for_file(&workspace.join("kiro-repeat-interrupt-read")).await;
        let repeated = peer.request::<agent::Activity>(&()).await;
        assert_eq!(repeated, completed);

        fs::write(workspace.join("start-replacement-turn"), b"").unwrap();
        wait_for_file(&workspace.join("kiro-replacement-started")).await;
        let replacement = peer.request::<agent::Activity>(&()).await;
        assert_eq!(status(&replacement, &target), AgentStatus::Running);
        fs::write(workspace.join("send-stale-stop"), b"").unwrap();
        wait_for_file(&workspace.join("kiro-stale-stop-replied")).await;
        let after_stale_stop = peer.request::<agent::Activity>(&()).await;
        assert_eq!(after_stale_stop, replacement);

        fs::write(workspace.join("retire-kiro"), b"").unwrap();
        let exited = loop {
            let snapshot = peer.request::<agent::Activity>(&()).await;
            if status(&snapshot, &target) == AgentStatus::Exited {
                break snapshot;
            }
            sleep(Duration::from_millis(100)).await;
        };
        assert!(exited.turn_completions.is_empty());
        assert_eq!(
            peer.ctrl_c(4, &target).await,
            terminal::TerminalOutcome::Rejected {
                reason: terminal::TerminalRejection::Gone
            }
        );
        let after_exit = peer.request::<agent::Activity>(&()).await;
        assert_eq!(after_exit, exited);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable Kiro runtime did not observe every interrupt edge");
}
