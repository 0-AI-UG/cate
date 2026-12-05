use super::*;
use cate_model::{AgentStatus, Relation, RelationId, RelationKind};
use std::io::{Read, Write};

const ATTACHMENTS_ONLY_PROMPT: &str = "See the attached files.";

fn report(event: &str, prompt: Option<&str>) -> api::AgentHookReport {
    let payload = serde_json::json!({
        "hook_event_name": event,
        "session_id": "11111111-2222-4333-8444-555555555555",
        "cwd": std::env::current_dir().unwrap(),
        "prompt": prompt,
    });
    api::AgentHookReport {
        payload: payload.as_object().unwrap().clone(),
    }
}

// stty min 0 time 2 makes each empty read return in 200 ms, including when
// verifying that Cate has held Enter or the next prompt back.
async fn read_bytes(expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    let mut offset = 0;
    while offset < actual.len() {
        offset += std::io::stdin().read(&mut actual[offset..]).unwrap();
        tokio::task::yield_now().await;
    }
    assert_eq!(actual, expected);
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude prompt PTY"]
async fn claude_prompt_delivery_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(30), async {
        let (mut read, mut write) = hook_peer().await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 1, &report("SessionStart", None)).await;
        println!("\x1b[?2004hReady");
        std::io::stdout().flush().unwrap();
        fs::write("delivery-ready", b"").unwrap();

        let first = std::env::var("CATE_FIXTURE_FIRST_PROMPT").unwrap();
        let pasted = format!("\x1b[200~{first}\x1b[201~");
        read_bytes(pasted.as_bytes()).await;
        fs::write("first-paste", b"").unwrap();
        wait_for_file(Path::new("unrelated-output-sent")).await;
        let mut key = [0];
        assert_eq!(
            std::io::stdin().read(&mut key).unwrap(),
            0,
            "Enter preceded this PTY's paste acknowledgement"
        );
        print!("{first}");
        std::io::stdout().flush().unwrap();
        read_bytes(b"\r").await;
        fs::write("first-enter", b"").unwrap();
        if first == ATTACHMENTS_ONLY_PROMPT {
            let first = call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                2,
                &report("UserPromptSubmit", Some(&first)),
            )
            .await;
            fs::write(
                "attachment-only-reply.json",
                serde_json::to_vec(&first).unwrap(),
            )
            .unwrap();
            fs::write("attachment-only-replied", b"").unwrap();
            wait_for_file(Path::new("check-attachment-retirement")).await;
            call::<api::ReportAgentHook>(&mut read, &mut write, 3, &report("Stop", None)).await;
            let next = call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                4,
                &report("UserPromptSubmit", Some("next prompt")),
            )
            .await;
            fs::write("next-prompt-reply.json", serde_json::to_vec(&next).unwrap()).unwrap();
            fs::write("next-prompt-replied", b"").unwrap();
            wait_for_file(Path::new("retire-delivery-child")).await;
            return;
        }
        if first == "/compact" {
            if Path::new("prompt-attachment.txt").is_file() {
                wait_for_file(Path::new("verify-late-hook")).await;
                let reply = call::<api::ReportAgentHook>(
                    &mut read,
                    &mut write,
                    2,
                    &report("UserPromptSubmit", None),
                )
                .await;
                fs::write("late-hook-reply.json", serde_json::to_vec(&reply).unwrap()).unwrap();
                fs::write("late-hook-replied", b"").unwrap();
            }
            wait_for_file(Path::new("retire-delivery-child")).await;
            return;
        }
        wait_for_file(Path::new("verify-failed-head")).await;
        if !Path::new("manual-enter-before-deadline").is_file() {
            assert_eq!(
                std::io::stdin().read(&mut key).unwrap(),
                0,
                "queued prompt overwrote the failed head"
            );
            fs::write("failed-head-untouched", b"").unwrap();
        }
        read_bytes(b"\r").await;
        call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            2,
            &report("UserPromptSubmit", Some("[CLI rendered input]")),
        )
        .await;
        fs::write("late-turn-started", b"").unwrap();
        wait_for_file(Path::new("end-late-turn")).await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 3, &report("Stop", None)).await;

        read_bytes(b"\x1b[200~next\x1b[201~").await;
        print!("next");
        std::io::stdout().flush().unwrap();
        read_bytes(b"\r").await;
        call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            4,
            &report("UserPromptSubmit", Some("next")),
        )
        .await;
        fs::write("second-turn-started", b"").unwrap();
        wait_for_file(Path::new("retire-delivery-child")).await;
    })
    .await
    .expect("isolated Claude prompt program did not finish");
}

async fn input(
    peer: &mut ActivityPeer,
    target: &api::TerminalResource,
    sequence: u64,
    bytes: &[u8],
) -> terminal::TerminalOutcome {
    peer.request::<terminal::Control>(&terminal::TerminalCommand {
        epoch: target.session.epoch.clone(),
        sequence,
        terminal: target.terminal,
        action: terminal::TerminalAction::Input {
            bytes: bytes.to_vec(),
        },
    })
    .await
    .outcome
}

async fn marker(workspace: &Path, name: &str) {
    timeout(Duration::from_secs(5), wait_for_file(&workspace.join(name)))
        .await
        .unwrap_or_else(|_| panic!("Claude fixture did not report {name}"));
}

#[tokio::test]
async fn claude_prompt_delivery_waits_for_its_pty_and_recovers_after_a_late_turn() {
    check_delivery(DeliveryCase::Sequence).await;
}

#[tokio::test]
#[ignore = "gap: agent-terminal-external-enter-before-deadline"]
async fn claude_pending_prompt_accepts_enter_from_another_client() {
    check_delivery(DeliveryCase::SecondClient).await;
}

#[tokio::test]
#[ignore = "gap: native-agent-slash-command-awaits-a-turn"]
async fn claude_slash_command_delivery_settles_without_a_provider_turn() {
    check_delivery(DeliveryCase::SlashCommand).await;
}

#[tokio::test]
async fn claude_slash_command_attachments_are_not_given_to_a_subsequent_unmatched_hook() {
    check_delivery(DeliveryCase::SlashCommandWithAttachment).await;
}

#[tokio::test]
#[ignore = "gap: claude-attachment-only-prompt-loses-placeholder-and-browser-context"]
async fn claude_attachment_only_prompt_supplies_the_file_and_browser_to_the_exact_turn() {
    check_delivery(DeliveryCase::AttachmentsOnly).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeliveryCase {
    Sequence,
    SecondClient,
    SlashCommand,
    SlashCommandWithAttachment,
    AttachmentsOnly,
}

async fn check_delivery(case: DeliveryCase) {
    let slash = matches!(
        case,
        DeliveryCase::SlashCommand | DeliveryCase::SlashCommandWithAttachment
    );
    let attachments_only = case == DeliveryCase::AttachmentsOnly;
    let attached = case == DeliveryCase::SlashCommandWithAttachment || attachments_only;
    let prompts = if slash {
        &["/compact"][..]
    } else if attachments_only {
        &[ATTACHMENTS_ONLY_PROMPT][..]
    } else {
        &["hello", "next"][..]
    };
    timeout(Duration::from_secs(35), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let hook_bridge = attached.then(|| {
            fs::write(workspace.join("prompt-attachment.txt"), b"Only for the submitted command").unwrap();
            std::path::PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject Cargo-built cate CLI"))
        });
        let executable = fixture.root().join("claude");
        script(&executable, r#"
stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact prompt_delivery::claude_prompt_delivery_child --nocapture
"#);
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(AgentProvider::ClaudeCode, AgentLaunchProfile {
            executable, hook_bridge,
            environment: BTreeMap::from([
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
                ("CATE_FIXTURE_FIRST_PROMPT".into(), prompts[0].into()),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panels = ["queued-claude", "unrelated-shell"].map(|name| PanelId::new(name).unwrap());
        for (index, panel) in panels.iter().enumerate() {
            add_terminal(runtime.document_handle(), panel, index as u64 + 1, None).await;
        }
        if attachments_only {
            let browser = PanelId::new("attachment-prompt-browser").unwrap();
            let id = RelationId::new("attachment-prompt-browser-relation").unwrap();
            let document = runtime.document_handle();
            let latest = document.snapshot().await.unwrap();
            let relation = Relation {
                from: panels[0].clone(), to: browser.clone(), kind: RelationKind::Use,
                label: None, from_side: None, to_side: None, waypoint: None,
            };
            document.apply(DocumentMutation {
                epoch: latest.epoch.clone(), base_sequence: latest.sequence,
                key: OperationKey { client: ClientId::new("attachment-prompt-fixture").unwrap(), counter: 1 },
                batch: Batch { operations: vec![
                    Operation::CreatePanel {
                        id: browser,
                        panel: Panel { kind: PanelKind::Browser, title: "Attachment browser".into(),
                            fields: BTreeMap::new(), canvas: None, worktree: None },
                        target: PlacementTarget::Tab { stack: DockId::new("main").unwrap(), index: 2 },
                    },
                    Operation::AddRelation { id: id.clone(), relation: relation.clone() },
                ], discard: Default::default() },
            }).await.unwrap();
            assert_eq!(document.snapshot().await.unwrap().document.relations[&id], relation);
        }
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panels[0], AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let other_session = peer.request::<terminal::Sessions>(&()).await.sessions.into_iter().find(|row| row.id.panel == panels[1]).unwrap().id;
        let other = peer.request::<terminal::Shell>(&shell_request(other_session.clone())).await;
        let LaunchOutcome::Started { terminal } = other.launch.outcome else { panic!("companion terminal did not start"); };
        let companion = api::TerminalResource { session: other_session, terminal };
        marker(&workspace, "delivery-ready").await;
        assert_eq!(peer.request::<agent::Activity>(&()).await.entries[0].status, AgentStatus::Idle);
        let blank_accepted = if attachments_only {
            let queue = peer.request::<agent::TerminalPrompts>(&target).await;
            let id = peer.next_request;
            peer.next_request += 1;
            let reply = rpc_reply::<agent::ChangeTerminalPrompt>(&mut peer.read, &mut peer.write,
                id, &agent::TerminalPromptChange {
                    terminal: target.clone(), expected_revision: queue.revision,
                    action: agent::PromptAction::EnqueueWithFiles {
                        text: String::new(), files: vec!["prompt-attachment.txt".into()],
                    },
                }).await;
            if let Reply::Error(error) = &reply {
                assert_eq!(error.code, RpcErrorCode::InvalidRequest);
            }
            matches!(reply, Reply::Ok(_))
        } else {
            false
        };
        let unsent = if blank_accepted { &[] } else { prompts };
        for &text in unsent {
            let queue = peer.request::<agent::TerminalPrompts>(&target).await;
            let action = if attached {
                assert!(queue.text_files);
                agent::PromptAction::EnqueueWithFiles {
                    text: text.into(),
                    files: vec!["prompt-attachment.txt".into()],
                }
            } else {
                agent::PromptAction::Enqueue { text: text.into() }
            };
            let queued = peer.request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
                terminal: target.clone(), expected_revision: queue.revision, action,
            }).await;
            assert_eq!(queued.prompts.last().unwrap().files, u8::from(attached));
        }
        marker(&workspace, "first-paste").await;
        let unrelated = b"printf 'other terminal\\n'\r";
        assert_eq!(input(&mut peer, &companion, 1, unrelated).await,
            terminal::TerminalOutcome::Input { accepted: u32::try_from(unrelated.len()).unwrap() });
        fs::write(workspace.join("unrelated-output-sent"), b"").unwrap();
        marker(&workspace, "first-enter").await;
        if attachments_only {
            marker(&workspace, "attachment-only-replied").await;
            let first: api::AgentHookReply = serde_json::from_slice(
                &fs::read(workspace.join("attachment-only-reply.json")).unwrap()
            ).unwrap();
            let context = first.prompt_context.expect("native Claude returned no file attachment context");
            assert!(context.contains("attachment-1.txt"));
            assert!(peer.request::<agent::TerminalPrompts>(&target).await.prompts.is_empty());
            fs::write(workspace.join("check-attachment-retirement"), b"").unwrap();
            marker(&workspace, "next-prompt-replied").await;
            let next: api::AgentHookReply = serde_json::from_slice(
                &fs::read(workspace.join("next-prompt-reply.json")).unwrap()
            ).unwrap();
            assert!(!next.prompt_context.is_some_and(|text| text.contains("attachment-1.txt")));
            let browser_in_context = context.contains("Attachment browser");
            fs::write(workspace.join("retire-delivery-child"), b"").unwrap();
            drop(peer);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
            assert_eq!((blank_accepted, browser_in_context), (true, true),
                "attachment-only delivery should synthesize a prompt and include the linked Browser in the same authenticated reply");
            return;
        }
        if slash {
            let outcome = timeout(Duration::from_secs(19), async {
                loop {
                    let queue = peer.request::<agent::TerminalPrompts>(&target).await;
                    let state = queue.prompts.first().map(|item| item.state);
                    if matches!(state, None | Some(agent::PromptState::Failed)) { break state; }
                    sleep(Duration::from_millis(100)).await;
                }
            }).await.expect("native slash command did not leave its submission state");
            assert_eq!(peer.request::<agent::Activity>(&()).await.entries[0].status, AgentStatus::Idle);
            if attached {
                assert_eq!(outcome, Some(agent::PromptState::Failed));
                fs::write(workspace.join("verify-late-hook"), b"").unwrap();
                marker(&workspace, "late-hook-replied").await;
                let reply: api::AgentHookReply = serde_json::from_slice(
                    &fs::read(workspace.join("late-hook-reply.json")).unwrap()
                ).unwrap();
                assert_eq!(reply.prompt_context, None, "a later unmatched hook must not receive the failed prompt's attachment");
                assert_eq!(peer.request::<agent::Activity>(&()).await.entries[0].status, AgentStatus::Running);
            }
            fs::write(workspace.join("retire-delivery-child"), b"").unwrap();
            drop(peer);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
            if !attached {
                assert_eq!(outcome, None, "Claude consumed the slash command in its PTY but the queue required a provider turn");
            }
            return;
        }
        if case == DeliveryCase::SecondClient {
            let queue = peer.request::<agent::TerminalPrompts>(&target).await;
            assert_eq!(queue.prompts[0].state, agent::PromptState::AwaitingConsumption);
            let (read, write) = owner_peer(&config).await;
            let mut other_client = ActivityPeer { read, write, next_request: 1 };
            let outcome = input(&mut other_client, &target, 1, b"\r").await;
            if outcome == (terminal::TerminalOutcome::Input { accepted: 1 }) {
                fs::write(workspace.join("manual-enter-before-deadline"), b"").unwrap();
                fs::write(workspace.join("verify-failed-head"), b"").unwrap();
                marker(&workspace, "late-turn-started").await;
                let remaining = peer.request::<agent::TerminalPrompts>(&target).await;
                assert_eq!(remaining.prompts.len(), 1);
                assert_eq!(remaining.prompts[0].text, "next");
            }
            drop((other_client, peer));
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
            assert_eq!(outcome, terminal::TerminalOutcome::Input { accepted: 1 },
                "a second client could not submit the Claude prompt before the delivery deadline");
            return;
        }
        let sent = Instant::now();
        loop {
            let queue = peer.request::<agent::TerminalPrompts>(&target).await;
            assert!(sent.elapsed() < Duration::from_secs(19), "Claude never marked the unconsumed prompt failed");
            if queue.prompts[0].state == agent::PromptState::Failed {
                assert_eq!(queue.prompts.len(), 2);
                assert_eq!(queue.prompts[0].text, "hello");
                assert_eq!(queue.prompts[1].text, "next");
                assert_eq!(queue.prompts[1].state, agent::PromptState::Queued);
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        fs::write(workspace.join("verify-failed-head"), b"").unwrap();
        marker(&workspace, "failed-head-untouched").await;
        assert_eq!(input(&mut peer, &target, 2, b"\r").await, terminal::TerminalOutcome::Input { accepted: 1 });
        marker(&workspace, "late-turn-started").await;
        let queue = peer.request::<agent::TerminalPrompts>(&target).await;
        assert_eq!(queue.prompts.len(), 1);
        assert_eq!(queue.prompts[0].text, "next");
        assert_eq!(queue.prompts[0].state, agent::PromptState::Queued);
        fs::write(workspace.join("end-late-turn"), b"").unwrap();
        marker(&workspace, "second-turn-started").await;
        assert!(peer.request::<agent::TerminalPrompts>(&target).await.prompts.is_empty());
        fs::write(workspace.join("retire-delivery-child"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("scoped Claude prompt delivery did not finish");
}

#[tokio::test]
#[ignore = "spawned only inside a disposable busy Claude terminal"]
async fn busy_claude_multiline_prompt_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(10), async {
        let (mut read, mut write) = hook_peer().await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 1, &report("SessionStart", None)).await;
        print!("\x1b[?2004h");
        std::io::stdout().flush().unwrap();
        call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            2,
            &report("UserPromptSubmit", Some("prior turn")),
        )
        .await;
        fs::write("busy-turn-started", b"").unwrap();
        wait_for_file(Path::new("probe-busy-input")).await;
        let mut key = [0];
        assert_eq!(
            std::io::stdin().read(&mut key).unwrap(),
            0,
            "queued prompt wrote during the old turn"
        );
        call::<api::ReportAgentHook>(&mut read, &mut write, 3, &report("Stop", None)).await;
        read_bytes(b"\x1b[200~line one\rline two\x1b[201~").await;
        assert_eq!(
            std::io::stdin().read(&mut key).unwrap(),
            0,
            "Enter preceded the multiline paste's visible echo"
        );
        print!("line one\r\nline two");
        std::io::stdout().flush().unwrap();
        read_bytes(b"\r").await;
        call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            4,
            &report("UserPromptSubmit", Some("line one\nline two")),
        )
        .await;
        fs::write("multiline-turn-acknowledged", b"").unwrap();
        wait_for_file(Path::new("retire-busy-multiline-child")).await;
    })
    .await
    .expect("disposable multiline prompt did not finish");
}

#[tokio::test]
async fn a_busy_claude_pty_only_receives_multiline_paste_and_enter_after_its_turn_finishes() {
    timeout(Duration::from_secs(16), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join("claude");
        script(
            &executable,
            r#"
stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact prompt_delivery::busy_claude_multiline_prompt_child --nocapture
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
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
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let panel = PanelId::new("busy-multiline-agent").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel, AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        marker(&workspace, "busy-turn-started").await;
        let activity = peer.request::<agent::Activity>(&()).await;
        assert_eq!(activity.entries.len(), 1);
        assert_eq!(activity.entries[0].session, target.session);
        assert_eq!(activity.entries[0].status, AgentStatus::Running);

        let queue = peer.request::<agent::TerminalPrompts>(&target).await;
        let changed = peer.request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
            terminal: target.clone(),
            expected_revision: queue.revision,
            action: agent::PromptAction::Enqueue { text: "line one\nline two".into() },
        }).await;
        assert_eq!(changed.prompts.len(), 1);
        assert_eq!(changed.prompts[0].state, agent::PromptState::Queued);
        fs::write(workspace.join("probe-busy-input"), b"").unwrap();
        marker(&workspace, "multiline-turn-acknowledged").await;
        assert!(peer.request::<agent::TerminalPrompts>(&target).await.prompts.is_empty());
        assert_eq!(peer.request::<agent::Activity>(&()).await.entries[0].status, AgentStatus::Running);
        fs::write(workspace.join("retire-busy-multiline-child"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable native multiline queue did not settle");
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude launch with a private file"]
async fn claude_first_launch_prompt_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(8), async {
        let prompt = fs::read_to_string("observed-launch-prompt").unwrap();
        assert!(prompt.ends_with(ATTACHMENTS_ONLY_PROMPT));
        let (mut read, mut write) = hook_peer().await;
        let reply = call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            1,
            &report("UserPromptSubmit", Some(&prompt)),
        )
        .await;
        fs::write(
            "launch-first-hook.json",
            serde_json::to_vec(&reply).unwrap(),
        )
        .unwrap();
        fs::write("launch-first-hook-ready", b"").unwrap();
        wait_for_file(Path::new("retire-launch-first-hook")).await;
    })
    .await
    .expect("disposable first launch hook did not finish");
}

#[tokio::test]
#[ignore = "gap: native-agent-launch-has-no-initial-file-attachments"]
async fn an_attachment_only_native_agent_launch_delivers_its_file_through_the_first_hook() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let attachment = workspace.join("intro.txt");
        fs::write(&attachment, b"private first-turn input").unwrap();
        let executable = fixture.root().join("claude");
        script(
            &executable,
            r#"
printf '%s' "$1" > observed-launch-prompt
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact prompt_delivery::claude_first_launch_prompt_child --nocapture
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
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
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let panel = PanelId::new("first-hook-attachment").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (read, write) = owner_peer(&config).await;
        let mut peer = ActivityPeer { read, write, next_request: 1 };
        let session = peer.request::<terminal::Sessions>(&()).await.sessions.remove(0).id;
        assert_eq!(session.panel, panel);
        let control = AgentLaunchRequest {
            provider: AgentProvider::ClaudeCode,
            terminal: shell_request(session.clone()),
            prompt: Some(ATTACHMENTS_ONLY_PROMPT.into()),
            setup: None,
        };
        let mut raw = serde_json::to_value(&control).unwrap();
        raw["prompt"] = serde_json::json!("");
        raw["attachments"] = serde_json::json!([attachment]);
        let id = peer.next_request;
        peer.next_request += 1;
        peer.write.enqueue(&Frame::Control(Message::Request {
            id,
            method: terminal::LaunchAgent::SPEC.name.into(),
            params: raw,
        })).unwrap();
        peer.write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response { id: actual, reply })) =
            peer.read.next_frame().await.unwrap()
        else {
            panic!("missing native launch response");
        };
        assert_eq!(actual, id);
        let (accepted, launch) = match reply {
            Reply::Ok(value) => (true, terminal::LaunchAgent::decode_output(value).unwrap()),
            Reply::Error(error) => {
                assert_eq!(error.code, RpcErrorCode::InvalidRequest);
                assert!(!workspace.join("observed-launch-prompt").exists());
                let unchanged = peer.request::<terminal::Sessions>(&()).await.sessions.remove(0);
                assert_eq!(unchanged.id, session);
                assert_eq!(unchanged.state, terminal::SessionState::Idle);
                (false, peer.request::<terminal::LaunchAgent>(&control).await)
            }
        };
        let LaunchOutcome::Started { terminal } = launch.outcome else {
            panic!("verified Claude control did not start: {:?}", launch.outcome);
        };
        assert_eq!(launch.session, session);
        marker(&workspace, "launch-first-hook-ready").await;
        let first: api::AgentHookReply =
            serde_json::from_slice(&fs::read(workspace.join("launch-first-hook.json")).unwrap()).unwrap();
        let live = peer.request::<agent::Activity>(&()).await;
        assert!(live.entries.iter().any(|entry| {
            entry.session == session && entry.terminal == terminal && entry.status == AgentStatus::Running
        }));
        let prompt = fs::read_to_string(workspace.join("observed-launch-prompt")).unwrap();
        assert!(prompt.ends_with(ATTACHMENTS_ONLY_PROMPT));
        assert!(!prompt.contains("intro.txt"));
        assert_eq!(fs::read(&attachment).unwrap(), b"private first-turn input");
        fs::write(workspace.join("retire-launch-first-hook"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(
            accepted && first.prompt_context.as_ref().is_some_and(|text| text.contains("intro.txt")),
            "attachment-only launch was admitted={accepted}, first hook context={:?}",
            first.prompt_context,
        );
    })
    .await
    .expect("disposable native attachment-only launch did not settle");
}
