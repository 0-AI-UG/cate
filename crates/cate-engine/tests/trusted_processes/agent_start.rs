//! `cate agent start` from a Cate terminal (legacy e2e/agent-start.spec.ts):
//! the actual CLI, holding the calling terminal's credentials, starts a fake
//! `codex` found on the shell PATH in a new terminal panel beside the caller, in
//! the caller's checkout, and types it the prompt once it is at its prompt. A
//! restart never replays either.
use super::{
    ScreenPeer, caller_peer, caller_terminal, caller_wire_launch, caption_snapshot, change_cli,
    cli_policy, config, continuation_exited, grant, panel_change, ready, run, session_catalog,
    terminal_catalog, terminal_command,
};
use cate_model::*;
use cate_protocol::{
    CallerToken, DocumentRpcResult, Reply, RpcMethod, external_api as api, terminal_rpc,
};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::{sleep, timeout};

#[path = "agent_start/places.rs"]
mod places;

/// Codex before its first prompt: it reports nothing, and says through its app
/// server that it trusts Cate's hooks. Its first line is its first prompt.
pub(super) const CODEX_OPENS: &str = r#"
if [ "${1-}" = app-server ]; then
    IFS= read -r _
    printf '%s\n' '{"id":1,"result":{}}'
    IFS= read -r _
    IFS= read -r request
    cwd=$(printf '%s\n' "$request" | /usr/bin/sed 's/.*"cwds":\["\([^"]*\)".*/\1/')
    printf '{"id":2,"result":{"data":[{"cwd":"%s","errors":[],"hooks":[{"sourcePath":"%s/.codex/hooks.json","handlerType":"command","command":"CATE_HOOK_PROVIDER=codex fixture agent-hook","enabled":true,"trustStatus":"trusted"}]}]}}\n' "$cwd" "$cwd"
    exit 0
fi
# Its TUI takes pastes, as Codex's does at its input.
printf '\033[?2004h'
pasted() { printf '%s' "$1" | /usr/bin/sed "s/$(printf '\033')\\[20[01]~//g"; }
"#;
const CODEX_FIRST_TURN: &str = r#"
IFS= read -r first
first=$(pasted "$first")
report() {
    printf '{"hook_event_name":"%s","session_id":"6925f46a-a0ff-464b-a96e-5193d5116da5","prompt":"%s"}' "$1" "$first" |
        CATE_HOOK_PROVIDER=codex "$CATE_START_TEST_CLI" agent-hook > /dev/null
}
report UserPromptSubmit
report Stop
printf '%s\n' "$first" > agent-first-prompt
"#;

fn fake_codex(bin: &Path, log: &Path, report_title: bool, terminal_input: &str) {
    let script = bin.join("codex");
    let title_hook = if report_title {
        r#"
while [ ! -f report-test-title ]; do /bin/sleep 0.02; done
CATE_HOOK_PROVIDER=codex "$CATE_START_TEST_CLI" agent-hook < test-session-start.json
/usr/bin/touch test-title-hook-acknowledged
"#
    } else {
        ""
    };
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nset -eu\n{CODEX_OPENS}\nprintf '%s\\n%s\\n' \"$PWD\" \"$*\" >> '{}'\n{title_hook}\n{CODEX_FIRST_TURN}\n{terminal_input}",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

fn launches(log: &Path) -> String {
    fs::read_to_string(log).unwrap_or_default()
}

pub(super) async fn cli(
    config: &cate_engine::EngineConfig,
    token: &CallerToken,
    args: &[&str],
) -> std::process::Output {
    tokio::process::Command::new(
        std::env::var_os("CATE_TEST_CLI")
            .expect("run via cargo xtask test or inject the actual Cargo CLI artifact"),
    )
    .args(args)
    .env_clear()
    .env("CATE_SOCKET", config.runtime.socket())
    .env("CATE_TOKEN", token.as_str())
    .output()
    .await
    .unwrap()
}

#[test]
fn cli_agent_start_launches_beside_the_caller_and_types_the_prompt() {
    verify_agent_start(false, None);
}

#[test]
#[ignore = "gap: native-agent-placement-ack-waits-for-terminal-launch"]
fn cli_agent_start_acknowledges_placement_before_its_first_terminal_spawns() {
    verify_agent_start(true, None);
}

#[test]
fn cli_agent_start_preserves_the_explicit_title_and_reports_its_unproven_live_run() {
    verify_agent_start(false, Some("  Alpha "));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentStartScenario {
    Canvas,
    Detached,
    AutomaticShell,
}

#[test]
fn cli_started_agent_keeps_its_live_process_when_placed_in_a_detached_window() {
    verify_agent_start_lifecycle(false, None, AgentStartScenario::Detached);
}

#[test]
#[ignore = "gap: started-agent-exit-requires-explicit-shell-continuation"]
fn exited_cli_started_agent_automatically_replaces_its_terminal_without_replay() {
    verify_agent_start_lifecycle(false, None, AgentStartScenario::AutomaticShell);
}

fn verify_agent_start(expect_early_placement: bool, requested_title: Option<&str>) {
    verify_agent_start_lifecycle(
        expect_early_placement,
        requested_title,
        AgentStartScenario::Canvas,
    );
}

fn verify_agent_start_lifecycle(
    expect_early_placement: bool,
    requested_title: Option<&str>,
    scenario: AgentStartScenario,
) {
    run(async {
        let (fixture, config) = config();
        let workspace = fs::canonicalize(config.runtime.workspace()).unwrap();
        // In use here: Auto turns its hooks on.
        fs::create_dir(workspace.join(".codex")).unwrap();
        let bin = fixture.root().join("agent-bin");
        fs::create_dir(&bin).unwrap();
        let log = fixture.root().join("codex-launches");
        let terminal_input = if scenario == AgentStartScenario::Canvas {
            "exec /bin/cat\n"
        } else {
            r#"
printf '%s\n' "$$" > agent-started
while IFS= read -r line; do
    line=$(pasted "$line")
    case "$line" in
        finish-e2e) exit 0 ;;
        *) printf '%s %s\n' "$$" "$line" > agent-follow-up ;;
    esac
done
"#
        };
        fake_codex(&bin, &log, requested_title.is_some(), terminal_input);
        let home = fixture.root().join("start-home");
        fs::create_dir(&home).unwrap();
        let codex_home = home.join("codex");
        if requested_title.is_some() {
            let session_id = "6925f46a-a0ff-464b-a96e-5193d5116da5";
            let transcript = codex_home.join(format!(
                "sessions/2026/09/27/rollout-title-{session_id}.jsonl"
            ));
            fs::create_dir_all(transcript.parent().unwrap()).unwrap();
            let header = serde_json::json!({"type":"session_meta","payload":{"id":session_id,"cwd":workspace}});
            let message = serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"Private title provenance"}});
            fs::write(&transcript, format!("{header}\n{message}\n")).unwrap();
            let index = serde_json::json!({
                "id": session_id,
                "thread_name": "Automatic provider title",
                "updated_at": "2026-09-27T18:09:29.100Z",
            });
            fs::write(codex_home.join("session_index.jsonl"), format!("{index}\n")).unwrap();
            let hook = serde_json::json!({
                "hook_event_name":"SessionStart",
                "session_id":session_id,
                "source":"startup",
                "transcript_path":transcript,
                "cwd":workspace,
            });
            fs::write(
                workspace.join("test-session-start.json"),
                serde_json::to_vec(&hook).unwrap(),
            )
            .unwrap();
        }
        let profile = || cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home: home.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([
                ("PATH".into(), format!("{}:/usr/bin:/bin", bin.display())),
                ("CODEX_HOME".into(), codex_home.to_str().unwrap().into()),
                (
                    "CATE_START_TEST_CLI".into(),
                    std::env::var("CATE_TEST_CLI").unwrap(),
                ),
            ]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(profile())
            .await
            .unwrap();
        runtime
            .enable_agent_discovery(Some(std::env::var_os("CATE_TEST_CLI").unwrap().into()))
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(233), false).await;

        // The calling terminal sits on a canvas.
        let canvas = CanvasId::new("board").unwrap();
        let caller = PanelId::new("caller").unwrap();
        let created = panel_change(
            &mut peer,
            &epoch,
            1,
            0,
            Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: PanelId::new("canvas").unwrap(),
                        panel: Panel {
                            kind: PanelKind::Canvas,
                            title: "Canvas".into(),
                            canvas: Some(canvas.clone()),
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target: PlacementTarget::window(WindowId::main()),
                    },
                    Operation::CreatePanel {
                        id: caller.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: NodeId::new("caller-node").unwrap(),
                            stack: DockId::new("caller-stack").unwrap(),
                            rect: Rect {
                                x: 40.0,
                                y: 40.0,
                                width: 540.0,
                                height: 500.0,
                            },
                        },
                    },
                ],
                discard: Default::default(),
            },
        )
        .await;
        assert!(
            matches!(created, DocumentRpcResult::Value(_)),
            "{created:?}"
        );
        let policy = cli_policy(&mut peer).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.enabled = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));

        let session = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|session| session.id.panel == caller)
            .unwrap()
            .id;
        let marker = fixture.root().join("caller");
        caller_wire_launch(&mut peer, session, &marker).await;
        let credentials = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(credentials["token"].as_str().unwrap().to_owned()).unwrap();

        let output = cli(&config, &token, &["agent", "types", "--json"]).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let types: Vec<api::AgentType> = serde_json::from_slice(&output.stdout).unwrap();
        let expected_types: Vec<_> = AgentProvider::ALL
            .into_iter()
            .map(|agent_id| api::AgentType {
                agent_id,
                display_name: agent_id.definition().display_name.into(),
                ready: agent_id == AgentProvider::Codex,
            })
            .collect();
        assert_eq!(types, expected_types);
        let Reply::Ok(value) =
            caller_terminal::<terminal_rpc::AgentProviders>(&mut peer, &()).await
        else {
            panic!("the workspace provider catalog did not answer");
        };
        assert_eq!(
            terminal_rpc::AgentProviders::decode_output(value).unwrap(),
            [AgentProvider::Codex]
        );
        assert!(launches(&log).is_empty());

        let codex = bin.join("codex");
        let moved = bin.join("codex-unavailable");
        fs::rename(&codex, &moved).unwrap();
        let mut caller_api = caller_peer(&config, token.clone(), false).await;
        // The project is set up for it, so it stays one to offer.
        let Reply::Ok(value) = caller_terminal::<api::ListAgentTypes>(&mut caller_api, &()).await
        else {
            panic!("the provider catalog of the set up project did not answer");
        };
        assert_eq!(
            api::ListAgentTypes::decode_output(value).unwrap(),
            expected_types
        );
        fs::remove_dir_all(workspace.join(".codex")).unwrap();
        let Reply::Ok(value) = caller_terminal::<api::ListAgentTypes>(&mut caller_api, &()).await
        else {
            panic!("the directly admitted caller provider catalog did not answer");
        };
        let unavailable = api::ListAgentTypes::decode_output(value).unwrap();
        assert_eq!(
            unavailable,
            expected_types
                .into_iter()
                .map(|entry| api::AgentType {
                    ready: false,
                    ..entry
                })
                .collect::<Vec<_>>()
        );
        let Reply::Ok(value) =
            caller_terminal::<terminal_rpc::AgentProviders>(&mut peer, &()).await
        else {
            panic!("the updated workspace provider catalog did not answer");
        };
        assert!(
            terminal_rpc::AgentProviders::decode_output(value)
                .unwrap()
                .is_empty()
        );
        assert!(launches(&log).is_empty());
        let without_provider = caption_snapshot(&mut peer).await;
        let request = api::AgentStartRequest {
            prompt: "unchosen provider must not launch".into(),
            agent_id: None,
            title: None,
            worktree_id: None,
            canvas_panel_id: None,
            terminal_panel_id: None,
            new_worktree: None,
            position: None,
        };
        let result = caller_terminal::<api::StartAgent>(&mut caller_api, &request).await;
        assert!(matches!(result, Reply::Error(error)
            if error.code == cate_protocol::RpcErrorCode::Conflict
                && error.message == "agent-hooks-not-ready: No agent CLI is installed on this computer, or all are off in Settings → Agents."));
        let after_automatic_refusal = caption_snapshot(&mut peer).await;
        assert_eq!(after_automatic_refusal.sequence, without_provider.sequence);
        assert_eq!(after_automatic_refusal.document, without_provider.document);
        assert!(launches(&log).is_empty());
        fs::rename(moved, codex).unwrap();
        drop(caller_api);

        let before_refusals = caption_snapshot(&mut peer).await;
        for args in [
            &["agent", "start", "--agent", "pi", "task"][..],
            &["agent", "start", "--agent", "unknown-provider", "task"],
            &["agent", "start", "--agent", "codex"],
        ] {
            let output = cli(&config, &token, args).await;
            assert!(!output.status.success(), "unexpected launch for {args:?}");
        }
        assert_eq!(
            caption_snapshot(&mut peer).await.sequence,
            before_refusals.sequence
        );
        assert!(launches(&log).is_empty());

        let mut start_args = vec!["agent", "start", "--json", "--agent", "codex"];
        if let Some(title) = requested_title {
            start_args.extend(["--title", title]);
        }
        start_args.extend(["--", "--literal task; no shell"]);
        let output = cli(&config, &token, &start_args).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let started: api::AgentStarted = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(started.agent_id, AgentProvider::Codex);
        let at_acknowledgement = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel == started.panel_id)
            .expect("agent placement acknowledgement must name the visible panel");
        timeout(Duration::from_secs(10), async {
            while !launches(&log).ends_with("\n\n") {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the started agent never ran");
        // Its interactive session, without arguments.
        let launched = format!("{}\n\n", workspace.display());
        assert_eq!(launches(&log), launched);

        // Placed on the caller's canvas beside it, titled after its prompt.
        let snapshot = caption_snapshot(&mut peer).await;
        let document = &snapshot.document;
        let panel = &document.panels[&started.panel_id];
        assert_eq!(panel.kind, PanelKind::Terminal);
        assert_eq!(
            panel.title,
            requested_title
                .map(str::trim)
                .unwrap_or("--literal task; no shell")
        );
        assert_eq!(
            panel.allows_automatic_terminal_title(),
            requested_title.is_none()
        );
        if let Some(title) = requested_title {
            let mut observer = caller_peer(&config, token.clone(), false).await;
            let Reply::Ok(runs) = caller_terminal::<api::ListAgents>(&mut observer, &()).await
            else {
                panic!("authenticated caller did not see live agents");
            };
            let runs = api::ListAgents::decode_output(runs).unwrap();
            let [run] = runs.as_slice() else {
                panic!("expected one real live agent: {runs:?}")
            };
            assert_eq!(run.panel_id, started.panel_id);
            assert_eq!(run.title, title.trim());
            // It works from the start: its prompt is on its way.
            assert_eq!(run.state, AgentStatus::Running);
            assert!(!run.can_receive_prompt);
            assert_eq!((run.blocked, run.prompts.queued), (None, 1));
            fs::write(workspace.join("report-test-title"), b"").unwrap();
            timeout(Duration::from_secs(15), async {
                loop {
                    let Reply::Ok(runs) =
                        caller_terminal::<api::ListAgents>(&mut observer, &()).await
                    else {
                        panic!("failed to read the authenticated provider run")
                    };
                    let runs = api::ListAgents::decode_output(runs).unwrap();
                    if workspace.join("test-title-hook-acknowledged").is_file()
                        && runs.iter().any(|entry| {
                            entry.panel_id == started.panel_id
                                && entry.state == AgentStatus::Idle
                                && entry.can_receive_prompt
                                && entry.prompts == api::AgentPromptCounts::default()
                        })
                    {
                        break;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the private Codex title hook did not bind the exact launch");
            sleep(Duration::from_millis(1100)).await;
            assert_eq!(
                caption_snapshot(&mut peer).await.document.panels[&started.panel_id].title,
                title.trim()
            );
        }
        let Some(Placement::Canvas {
            canvas: placed,
            node,
            ..
        }) = document.placements().unwrap().remove(&started.panel_id)
        else {
            panic!("the agent panel is not on a canvas");
        };
        assert_eq!(placed, canvas);
        let rect = document.canvases[&canvas].nodes[&node].rect;
        assert_eq!((rect.x, rect.y), (620.0, 40.0));

        let first = workspace.join("agent-first-prompt");
        timeout(Duration::from_secs(15), async {
            while fs::read_to_string(&first).ok().as_deref() != Some("--literal task; no shell\n") {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the started agent did not get its prompt");

        // The panel's next start is a plain shell. The first launch was consumed.
        let source = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel == started.panel_id)
            .unwrap();
        let command = source.terminal.unwrap();
        let input = |terminal, sequence, bytes: &[u8]| terminal_rpc::TerminalCommand {
            epoch: epoch.clone(),
            terminal,
            sequence,
            action: terminal_rpc::TerminalAction::Input {
                bytes: bytes.to_vec(),
            },
        };
        let mut sequence = 1;
        if scenario != AgentStartScenario::Canvas {
            let started = workspace.join("agent-started");
            timeout(Duration::from_secs(5), async {
                while !started.is_file() {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the fixture agent did not enter its input loop");
            if scenario == AgentStartScenario::Detached {
                let window = WindowId::new("detached-agent").unwrap();
                assert!(matches!(
                    panel_change(
                        &mut peer,
                        &epoch,
                        2,
                        snapshot.sequence,
                        Batch {
                            operations: vec![Operation::MovePanel {
                                id: source.id.panel.clone(),
                                target: PlacementTarget::window(window.clone()),
                            }],
                            discard: Default::default(),
                        },
                    )
                    .await,
                    DocumentRpcResult::Value(_)
                ));
                assert_eq!(
                    caption_snapshot(&mut peer)
                        .await
                        .document
                        .placements()
                        .unwrap()[&source.id.panel],
                    Placement::Window { window, index: 0 }
                );
                let moved = session_catalog(&mut peer)
                    .await
                    .sessions
                    .into_iter()
                    .find(|row| row.id == source.id)
                    .unwrap();
                assert_eq!(moved.terminal, Some(command));
                assert_eq!(moved.state, terminal_rpc::SessionState::Running);
                let follow_up = b"still-here\r";
                let Reply::Ok(sent) =
                    terminal_command(&mut peer, &input(command, sequence, follow_up)).await
                else {
                    panic!("the detached PTY did not accept the follow-up");
                };
                assert_eq!(
                    terminal_rpc::Control::decode_output(sent).unwrap().outcome,
                    terminal_rpc::TerminalOutcome::Input {
                        accepted: follow_up.len() as u32,
                    }
                );
                let reply = workspace.join("agent-follow-up");
                let expected = format!(
                    "{} still-here\n",
                    fs::read_to_string(started).unwrap().trim()
                );
                timeout(Duration::from_secs(5), async {
                    while fs::read_to_string(&reply).ok().as_deref() != Some(&expected) {
                        sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("the original agent process did not read the detached follow-up");
                assert_eq!(launches(&log), launched);
                sequence += 1;
            }
        }
        let exit_input: &[u8] = if scenario == AgentStartScenario::Canvas {
            b"\x04"
        } else {
            b"finish-e2e\r"
        };
        let Reply::Ok(eof) =
            terminal_command(&mut peer, &input(command, sequence, exit_input)).await
        else {
            panic!("the first agent terminal did not accept its exit input");
        };
        assert_eq!(
            terminal_rpc::Control::decode_output(eof).unwrap().outcome,
            terminal_rpc::TerminalOutcome::Input {
                accepted: exit_input.len() as u32
            }
        );
        if scenario == AgentStartScenario::AutomaticShell {
            let mut observed = source.clone();
            let automatically_replaced = timeout(Duration::from_secs(2), async {
                loop {
                    observed = session_catalog(&mut peer)
                        .await
                        .sessions
                        .into_iter()
                        .find(|row| row.id == source.id)
                        .unwrap();
                    if observed.state == terminal_rpc::SessionState::Running
                        && observed
                            .terminal
                            .is_some_and(|terminal| terminal != command)
                    {
                        break;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .is_ok();
            assert_eq!(launches(&log), launched);
            drop(peer);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
            assert!(
                automatically_replaced,
                "the agent exited after finish-e2e; its panel kept the original PTY {command:?} as {observed:?} instead of automatically starting a plain shell"
            );
            return;
        }
        let exited = timeout(
            Duration::from_secs(5),
            continuation_exited(&mut peer, &source.id),
        )
        .await
        .unwrap();
        assert_eq!(exited.terminal, Some(command));
        if requested_title.is_some() {
            let mut observer = caller_peer(&config, token.clone(), false).await;
            let Reply::Ok(runs) = caller_terminal::<api::ListAgents>(&mut observer, &()).await
            else {
                panic!("authenticated caller did not see the post-exit list");
            };
            assert!(api::ListAgents::decode_output(runs).unwrap().is_empty());
        }
        let cursor = terminal_catalog(&mut peer)
            .await
            .terminals
            .into_iter()
            .find(|row| row.cursor.terminal == command)
            .unwrap()
            .cursor;
        let Reply::Ok(continued) = caller_terminal::<terminal_rpc::ContinueShell>(
            &mut peer,
            &terminal_rpc::ContinueShellRequest {
                session: source.id.clone(),
                source: cursor,
                operation: 1,
            },
        )
        .await
        else {
            panic!("the panel shell could not be continued");
        };
        let terminal_rpc::LaunchOutcome::Started { terminal } =
            terminal_rpc::ContinueShell::decode_output(continued)
                .unwrap()
                .outcome
        else {
            panic!("the panel did not continue as a shell");
        };
        assert_ne!(command, terminal);
        let replacement = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id == source.id)
            .unwrap();
        assert_eq!(replacement.terminal, Some(terminal));
        let marker = workspace.join("plain-shell-confirmed");
        let shell_input = b"printf 'plain shell' > plain-shell-confirmed; exit 0\n";
        let Reply::Ok(accepted) =
            terminal_command(&mut peer, &input(terminal, sequence + 1, shell_input)).await
        else {
            panic!("the replacement shell did not accept its command");
        };
        assert_eq!(
            terminal_rpc::Control::decode_output(accepted)
                .unwrap()
                .outcome,
            terminal_rpc::TerminalOutcome::Input {
                accepted: u32::try_from(shell_input.len()).unwrap()
            }
        );
        timeout(
            Duration::from_secs(5),
            continuation_exited(&mut peer, &source.id),
        )
        .await
        .unwrap();
        assert_eq!(fs::read(marker).unwrap(), b"plain shell");
        assert_eq!(launches(&log), launched);

        // A runtime restart restores the panel without replaying its task.
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(profile())
            .await
            .unwrap();
        runtime
            .enable_agent_discovery(Some(std::env::var_os("CATE_TEST_CLI").unwrap().into()))
            .unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(234), false).await;
        assert!(
            caption_snapshot(&mut peer)
                .await
                .document
                .panels
                .contains_key(&started.panel_id)
        );
        sleep(Duration::from_millis(500)).await;
        assert_eq!(launches(&log), launched);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        if expect_early_placement {
            assert!(
                at_acknowledgement.terminal.is_none()
                    && matches!(
                        at_acknowledgement.state,
                        terminal_rpc::SessionState::Idle | terminal_rpc::SessionState::Starting
                    ),
                "CLI placement acknowledgement returned after native terminal start: {at_acknowledgement:?}"
            );
        }
    });
}

#[test]
fn an_oversized_agent_prompt_never_places_or_starts_a_review_terminal() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        fs::create_dir(config.runtime.workspace().join(".codex")).unwrap();
        let bin = root.join("review-agent-bin");
        let home = root.join("review-agent-home");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&home).unwrap();
        let log = root.join("review-agent-launches");
        fake_codex(&bin, &log, false, "exec /bin/cat\n");
        let mut runtime = config
            .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
                preferred: Some(cate_engine::ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([
                    ("PATH".into(), bin.display().to_string()),
                    (
                        "CATE_START_TEST_CLI".into(),
                        std::env::var("CATE_TEST_CLI").unwrap(),
                    ),
                ]),
            })
            .await
            .unwrap();
        runtime
            .enable_agent_discovery(Some(std::env::var_os("CATE_TEST_CLI").unwrap().into()))
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(233), false).await;
        super::create_caller_panels(&mut peer, &epoch, &["review-source"]).await;

        let mut allow = cli_policy(&mut peer).await;
        allow.enabled = true;
        allow.enabled = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut sessions = session_catalog(&mut peer).await.sessions;
        assert_eq!(sessions.len(), 1);
        let marker = root.join("review-caller");
        let number = caller_wire_launch(&mut peer, sessions.pop().unwrap().id, &marker).await;
        let credentials = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(credentials["token"].as_str().unwrap().to_owned()).unwrap();
        let mut caller = caller_peer(&config, token, false).await;
        let before = caption_snapshot(&mut peer).await;

        let request = api::AgentStartRequest {
            prompt: "x".repeat(120_001),
            agent_id: Some(AgentProvider::Codex),
            title: None,
            worktree_id: None,
            canvas_panel_id: None,
            terminal_panel_id: None,
            new_worktree: None,
            position: None,
        };
        let reply = caller_terminal::<api::StartAgent>(&mut caller, &request).await;
        assert!(matches!(reply, Reply::Error(error)
            if error.code == cate_protocol::RpcErrorCode::InvalidRequest
                && error.message == "invalid agent start"));
        let after = caption_snapshot(&mut peer).await;
        assert_eq!(after.sequence, before.sequence);
        assert_eq!(after.document, before.document);
        let catalog = terminal_catalog(&mut peer).await;
        let [terminal] = &catalog.terminals[..] else {
            panic!("only the calling terminal should exist after rejection");
        };
        assert_eq!(terminal.cursor.terminal, number);
        assert!(launches(&log).is_empty());

        let valid = api::AgentStartRequest {
            prompt: "Review this small edit".into(),
            ..request
        };
        let reply = caller_terminal::<api::StartAgent>(&mut caller, &valid).await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        let first = config.runtime.workspace().join("agent-first-prompt");
        timeout(Duration::from_secs(10), async {
            while !launches(&first).contains(&valid.prompt) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the exact same caller can launch the private agent for a small prompt");
        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
