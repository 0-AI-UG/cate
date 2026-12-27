use super::*;
use cate_model::AgentStatus;

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude panel PTY"]
async fn panel_activity_hook_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(10), async {
        let (mut read, mut write) = hook_peer().await;
        fs::write("claude-panel-pid", std::process::id().to_string()).unwrap();
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "11111111-2222-4333-8444-555555555555",
            "turn_id": "same-turn",
            "cwd": std::env::current_dir().unwrap(),
        });
        let report = api::AgentHookReport {
            provider: None,
            payload: payload.as_object().unwrap().clone(),
        };
        for index in 1..=2 {
            wait_for_file(Path::new(&format!("publish-turn-{index}"))).await;
            call::<api::ReportAgentHook>(&mut read, &mut write, index, &report).await;
            fs::write(format!("turn-{index}-acknowledged"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-claude-panel")).await;
    })
    .await
    .expect("disposable Claude panel fixture did not finish");
}

async fn update_document(document: &DocumentHandle, counter: u64, batch: Batch) {
    let current = document.snapshot().await.unwrap();
    document
        .apply(DocumentMutation {
            epoch: current.epoch.clone(),
            base_sequence: current.sequence,
            key: OperationKey {
                client: ClientId::new("agent-panels-fixture").unwrap(),
                counter,
            },
            batch,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn live_agent_panels_publish_only_changed_provider_state_and_remove_closed_panels() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let codex = root.join(AgentProvider::Codex.definition().executable);
        let claude = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(&codex, "exec /bin/cat");
        script(
            &claude,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact agent_panels::panel_activity_hook_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([
                (
                    AgentProvider::Codex,
                    AgentLaunchProfile { executable: codex, environment: BTreeMap::new(), hook_bridge: None },
                ),
                (
                    AgentProvider::ClaudeCode,
                    AgentLaunchProfile {
                        executable: claude,
                        environment: BTreeMap::from([(
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        )]),
                        hook_bridge: None,
                    },
                ),
            ]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        drop(trust);
        let codex_panel = PanelId::new("codex-panel").unwrap();
        let claude_panel = PanelId::new("claude-panel").unwrap();
        let editor = PanelId::new("editor").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &codex_panel, 1, None).await;
        add_terminal(&document, &claude_panel, 2, None).await;
        update_document(
            &document,
            1,
            Batch {
                operations: vec![Operation::CreatePanel {
                    id: editor.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Editor".into(),
                        fields: Default::default(),
                        canvas: None,
                        worktree: None,
                    },
                    target: PlacementTarget::window(cate_model::WindowId::main()),
                }],
                discard: Default::default(),
            },
        )
        .await;
        assert!(document.snapshot().await.unwrap().document.panels.contains_key(&editor));

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let codex = launch_terminal(&mut read, &mut write, 1, &codex_panel, AgentProvider::Codex).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let initial = peer.request::<agent::Activity>(&()).await;
        assert!(initial.valid());
        let [original] = initial.entries.as_slice() else { panic!("the first snapshot must contain exactly one agent"); };
        assert_eq!(original.session, codex.session);
        assert_eq!(original.terminal, codex.terminal);
        assert_eq!(original.provider, AgentProvider::Codex);
        let (claude, idle) = {
            let (read, write) = owner_peer(&config).await;
            let mut observer = ActivityPeer { read, write, next_request: 1 };
            let addition = observer.request::<agent::PollActivity>(&initial.cursor);
            tokio::pin!(addition);
            assert!(timeout(Duration::from_millis(100), &mut addition).await.is_err());
            let claude = launch_terminal(
                &mut peer.read, &mut peer.write, peer.next_request, &claude_panel, AgentProvider::ClaudeCode,
            ).await;
            peer.next_request += 2;
            let idle = timeout(Duration::from_secs(3), &mut addition).await.unwrap();
            assert!(idle.cursor.revision > initial.cursor.revision);
            assert!(idle.entries.contains(original));
            assert!(idle.entries.iter().any(|entry| entry.session == claude.session && entry.status == AgentStatus::Unknown));
            (claude, idle)
        };
        assert!(idle.valid());
        assert_eq!(idle.entries.len(), 2);
        for (resource, provider) in [(&codex, AgentProvider::Codex), (&claude, AgentProvider::ClaudeCode)] {
            assert!(idle.entries.iter().any(|entry| {
                entry.session == resource.session && entry.terminal == resource.terminal && entry.provider == provider
            }));
        }
        assert!(!idle.entries.iter().any(|entry| entry.session.panel == editor));
        let unaffected = idle.entries.iter().find(|entry| entry.session == codex.session).unwrap();

        fs::write(workspace.join("publish-turn-1"), b"").unwrap();
        wait_for_file(&workspace.join("turn-1-acknowledged")).await;
        let running = peer.request::<agent::PollActivity>(&idle.cursor).await;
        assert_eq!(running.cursor.revision, idle.cursor.revision + 1);
        assert!(running.entries.iter().any(|entry| {
            entry.session == claude.session && entry.status == AgentStatus::Running
        }));
        assert_eq!(running.entries.iter().find(|entry| entry.session == codex.session), Some(unaffected));

        fs::write(workspace.join("publish-turn-2"), b"").unwrap();
        wait_for_file(&workspace.join("turn-2-acknowledged")).await;
        assert_eq!(peer.request::<agent::Activity>(&()).await, running);
        let (read, write) = owner_peer(&config).await;
        let mut observer = ActivityPeer { read, write, next_request: 1 };
        let observation = observer.request::<agent::PollActivity>(&running.cursor);
        tokio::pin!(observation);
        assert!(timeout(Duration::from_millis(100), &mut observation).await.is_err());

        update_document(
            &document,
            2,
            Batch {
                operations: vec![Operation::RemovePanel { id: claude_panel.clone() }],
                discard: [(claude_panel.clone(), cate_model::Discard::Anything)].into_iter().collect(),
            },
        )
        .await;
        let closed = timeout(Duration::from_secs(3), &mut observation).await.unwrap();
        assert_eq!(closed.cursor.revision, running.cursor.revision + 1);
        assert_eq!(closed.entries.as_slice(), std::slice::from_ref(unaffected));
        assert!(!peer.request::<terminal::Sessions>(&()).await.sessions.iter().any(|entry| entry.id == claude.session));
        add_terminal(&document, &claude_panel, 3, None).await;
        let replacement = launch_terminal(
            &mut peer.read,
            &mut peer.write,
            peer.next_request,
            &claude_panel,
            AgentProvider::Codex,
        ).await;
        peer.next_request += 2;
        assert_eq!(replacement.session.panel, claude.session.panel);
        assert_ne!(replacement.session, claude.session);
        assert_ne!(replacement.terminal, claude.terminal);
        let replaced = peer.request::<agent::Activity>(&()).await;
        assert_eq!(replaced.entries.len(), 2);
        assert!(replaced.entries.contains(unaffected));
        assert!(replaced.entries.iter().any(|entry| entry.session == replacement.session
            && entry.terminal == replacement.terminal && entry.provider == AgentProvider::Codex));
        assert!(replaced.entries.iter().all(|entry| entry.session != claude.session));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable agent panels fixture did not finish");
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "spawned only inside a disposable provider process"]
async fn detached_presence_hook_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(8), async {
        let session = rustix::process::setsid().expect("start a separate hook session");
        assert_eq!(session, rustix::process::getpid());
        fs::write("hook-session.pending", session.as_raw_pid().to_string()).unwrap();
        fs::rename("hook-session.pending", "hook-session").unwrap();
        wait_for_file(Path::new("submit-detached-hook")).await;
        let (mut read, mut write) = hook_peer().await;
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "d4a3953d-1d40-4f4d-b092-e61879823f4c",
            "turn_id": "detached-hook-turn",
            "cwd": std::env::current_dir().unwrap(),
        });
        let result = call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            1,
            &api::AgentHookReport {
                provider: None,
                payload: payload.as_object().unwrap().clone(),
            },
        )
        .await;
        assert_eq!(result.prompt_context, None);
    })
    .await
    .expect("detached test hook did not complete");
}

#[cfg(target_os = "macos")]
struct PresenceObservation {
    before_hook: Option<agent::ActivityEntry>,
    after_hook: agent::ActivityEntry,
    after_exec: Option<agent::ActivityEntry>,
}

#[cfg(target_os = "macos")]
async fn observe_presence_across_detached_hook_and_exec() -> PresenceObservation {
    async fn activity_for(
        peer: &mut ActivityPeer,
        target: &api::TerminalResource,
    ) -> Option<agent::ActivityEntry> {
        let activity = peer.request::<agent::Activity>(&()).await;
        assert!(activity.valid());
        assert!(activity.entries.len() <= 1);
        activity.entries.into_iter().next().inspect(|entry| {
            assert_eq!(entry.session, target.session);
            assert_eq!(entry.terminal, target.terminal);
            assert_eq!(entry.provider, AgentProvider::ClaudeCode);
        })
    }

    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let claude = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(
            &claude,
            r#"
set -eu
printf '%s' "$$" > provider-pid
/bin/sh -c 'CATE_TEST_PTY_CHILD=1 "$CATE_AGENT_FIXTURE" --ignored --exact agent_panels::detached_presence_hook_child >/dev/null 2>&1 & wait $!'
touch detached-hook-exited
while [ ! -f replace-provider-image ]; do sleep 0.02; done
exec /bin/cat
"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable: claude,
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
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let panel = PanelId::new("presence-detached-hook").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel, AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        wait_for_file(&workspace.join("hook-session")).await;
        let provider_pid = fs::read_to_string(workspace.join("provider-pid")).unwrap();
        let provider_pid: i32 = provider_pid.parse().unwrap();
        let hook_sid: i32 = fs::read_to_string(workspace.join("hook-session")).unwrap().parse().unwrap();
        assert_ne!(provider_pid, hook_sid);
        let hook_pid = rustix::process::Pid::from_raw(hook_sid).unwrap();
        assert_eq!(rustix::process::getsid(Some(hook_pid)).unwrap(), hook_pid);
        let before_hook = activity_for(&mut peer, &target).await;

        fs::write(workspace.join("submit-detached-hook"), b"").unwrap();
        wait_for_file(&workspace.join("detached-hook-exited")).await;
        let after_hook = activity_for(&mut peer, &target).await.expect("detached hook must report presence");
        assert_eq!(after_hook.status, AgentStatus::Running);

        fs::write(workspace.join("replace-provider-image"), b"").unwrap();
        loop {
            let process = std::process::Command::new("/bin/ps")
                .args(["-p", &provider_pid.to_string(), "-o", "comm="])
                .output()
                .unwrap();
            assert!(process.status.success(), "fixture PTY owner exited instead of executing a different image");
            if std::str::from_utf8(&process.stdout).unwrap().trim() == "/bin/cat" {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        let after_exec = activity_for(&mut peer, &target).await;
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        PresenceObservation { before_hook, after_hook, after_exec }
    })
    .await
    .expect("disposable detached provider and image replacement did not finish")
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_detached_descendant_reports_for_its_owned_provider_after_the_hook_process_exits() {
    let observation = observe_presence_across_detached_hook_and_exec().await;
    assert_eq!(observation.after_hook.status, AgentStatus::Running);
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "gap: agent-presence-publishes-before-first-hook"]
async fn an_owned_provider_without_any_hook_report_is_absent() {
    let observation = observe_presence_across_detached_hook_and_exec().await;
    assert!(
        observation.before_hook.is_none(),
        "provider appeared before the first hook: {:?}",
        observation.before_hook.map(|entry| entry.status),
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "gap: agent-presence-retains-an-executed-replacement-image"]
async fn a_different_executable_at_the_verified_pid_retires_provider_presence() {
    let observation = observe_presence_across_detached_hook_and_exec().await;
    assert!(
        observation.after_exec.is_none(),
        "an unrelated image at the same live PID retained provider presence: {:?}",
        observation.after_exec.map(|entry| entry.status),
    );
}

#[tokio::test]
#[ignore = "spawned only inside a disposable explicitly launched command"]
async fn unregistered_presence_hook_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(8), async {
        let (mut read, mut write) = hook_peer().await;
        for (index, (provider, pid)) in [
            ("claude-code", serde_json::json!(std::process::id())),
            ("invented-provider", serde_json::json!(std::process::id())),
            ("claude-code", serde_json::Value::Null),
            ("claude-code", serde_json::json!(0)),
            ("claude-code", serde_json::json!(-40)),
            ("claude-code", serde_json::json!(40.5)),
        ]
        .into_iter()
        .enumerate()
        {
            let payload = serde_json::json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "c0ef7122-5d5c-481e-9387-568fe3731bcc",
                "cwd": std::env::current_dir().unwrap(),
                "agentId": provider,
                "ppid": pid,
            });
            assert!(matches!(
                rpc_reply::<api::ReportAgentHook>(
                    &mut read,
                    &mut write,
                    index as u64 + 1,
                    &api::AgentHookReport { provider: None,
                        payload: payload.as_object().unwrap().clone(),
                    },
                )
                .await,
                Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
            ));
        }
        fs::write("unregistered-hook-refused", b"").unwrap();
        wait_for_file(Path::new("unregistered-command-can-exit")).await;
    })
    .await
    .expect("unregistered command's private hook requests did not settle");
}

#[tokio::test]
async fn a_command_with_provider_filename_cannot_register_agent_presence() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let claude = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(
            &claude,
            r#"
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact agent_panels::unregistered_presence_hook_child
"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable: claude.clone(),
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
        let panel = PanelId::new("unregistered-provider-command").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1, None).await;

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
        let empty = peer.request::<agent::Activity>(&()).await;
        assert!(empty.entries.is_empty());
        let session = peer
            .request::<terminal::Sessions>(&())
            .await
            .sessions
            .remove(0)
            .id;
        assert_eq!(session.panel, panel);
        let options = shell_request(session.clone());
        let request = terminal::LaunchRequest {
            session: session.clone(),
            operation: 1,
            program: FilePath::Utf8(claude.to_str().unwrap().into()),
            args: Vec::new(),
            environment: BTreeMap::from([(
                "CATE_AGENT_FIXTURE".into(),
                std::env::current_exe().unwrap().to_str().unwrap().into(),
            )]),
            size: options.size,
            history_lines: options.history_lines,
            palette: options.palette,
        };
        let reply = peer.request::<terminal::Launch>(&request).await;
        let LaunchOutcome::Started { terminal } = reply.outcome else {
            panic!("private command did not start: {:?}", reply.outcome);
        };
        assert_eq!(reply.session, session);
        wait_for_file(&workspace.join("unregistered-hook-refused")).await;
        let live = peer
            .request::<terminal::Sessions>(&())
            .await
            .sessions
            .remove(0);
        assert_eq!(live.id, session);
        assert_eq!(live.terminal, Some(terminal));
        assert_eq!(live.state, terminal::SessionState::Running);
        assert_eq!(peer.request::<agent::Activity>(&()).await, empty);
        fs::write(workspace.join("unregistered-command-can-exit"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("private native command did not prove that provider presence remained absent");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn repeated_native_hooks_stay_idempotent_when_the_same_provider_is_relaunched() {
    use cate_foundation::NativeProcessIdentity;

    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact agent_panels::panel_activity_hook_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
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
        drop(trust);

        let panel = PanelId::new("relaunched-claude").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &panel, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (read, write) = owner_peer(&config).await;
        let mut peer = ActivityPeer { read, write, next_request: 1 };

        let mut first: Option<(api::TerminalResource, u32)> = None;
        for generation in 1..=2 {
            let resource = launch_terminal(
                &mut peer.read,
                &mut peer.write,
                peer.next_request,
                &panel,
                AgentProvider::ClaudeCode,
            )
            .await;
            peer.next_request += 2;
            let pid_file = workspace.join("claude-panel-pid");
            let pid = timeout(Duration::from_secs(3), async {
                loop {
                    if let Ok(value) = fs::read_to_string(&pid_file)
                        && let Ok(pid) = value.parse::<u32>()
                    {
                        break pid;
                    }
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the admitted Claude process did not publish its PID");
            let native = NativeProcessIdentity::observe(pid).unwrap();
            let baseline = peer.request::<agent::Activity>(&()).await;
            let [entry] = baseline.entries.as_slice() else {
                panic!("exactly one Claude terminal must be registered");
            };
            assert_eq!(entry.session, resource.session);
            assert_eq!(entry.status, AgentStatus::Unknown);
            fs::write(workspace.join("publish-turn-1"), b"").unwrap();
            wait_for_file(&workspace.join("turn-1-acknowledged")).await;
            let live = peer.request::<agent::Activity>(&()).await;
            let [entry] = live.entries.as_slice() else {
                panic!("the authenticated hook must update the original activity entry");
            };
            assert_eq!(entry.session, resource.session);
            assert_eq!(entry.terminal, resource.terminal);
            assert_eq!(entry.provider, AgentProvider::ClaudeCode);
            assert_eq!(entry.status, AgentStatus::Running);
            assert_eq!(live.cursor.revision, baseline.cursor.revision + 1);
            fs::write(workspace.join("publish-turn-2"), b"").unwrap();
            wait_for_file(&workspace.join("turn-2-acknowledged")).await;
            assert_eq!(peer.request::<agent::Activity>(&()).await, live);
            assert_eq!(NativeProcessIdentity::observe(pid), Some(native));

            if generation == 2 {
                let (previous, previous_pid) = first.take().unwrap();
                assert_ne!(resource.session, previous.session);
                assert_ne!(resource.terminal, previous.terminal);
                assert_ne!(pid, previous_pid);
                assert_eq!(resource.session.panel, panel);
                break;
            }
            first = Some((resource, pid));
            fs::write(workspace.join("retire-claude-panel"), b"").unwrap();
            timeout(Duration::from_secs(3), async {
                while NativeProcessIdentity::observe(pid) == Some(native) {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the first owned Claude process did not retire");
            update_document(
                &document,
                1,
                Batch {
                    operations: vec![Operation::RemovePanel { id: panel.clone() }],
                    discard: [(panel.clone(), cate_model::Discard::Anything)].into_iter().collect(),
                },
            )
            .await;
            timeout(Duration::from_secs(3), async {
                while !peer.request::<agent::Activity>(&()).await.entries.is_empty() {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the native activity owner did not retire the removed panel");

            for marker in [
                "publish-turn-1",
                "publish-turn-2",
                "turn-1-acknowledged",
                "turn-2-acknowledged",
                "claude-panel-pid",
                "retire-claude-panel",
            ] {
                fs::remove_file(workspace.join(marker)).unwrap();
            }
            add_terminal(&document, &panel, 2, None).await;
        }

        fs::write(workspace.join("retire-claude-panel"), b"").unwrap();
        drop((document, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable same-provider relaunch fixture timed out");
}
