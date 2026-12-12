use super::*;
use crate::{screen_download, screen_offer};
use cate_engine::{EngineConfig, ShellCandidate, TerminalShellProfile};
use cate_protocol::{
    agent_rpc::EditCoverage,
    repository_rpc::{ChangeKind, DiffSide},
    screen_rpc::ScreenNext,
    terminal_screen::{Frame, Packet, Size},
};
use serde_json::Value;
use std::{
    io::{Read, Write},
    os::unix::{fs::symlink, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
};
use tokio::time::sleep;

const OBSERVER: u8 = 101;
const SESSION: &str = "fixture-kiro-approval";
const TURN: &str = "fixture-kiro-edit";
const FILE: &str = "target.txt";
const BEFORE: &str = "before\n";
const AFTER: &str = "after\n";
const APPROVAL: &str = "requires approval target.txt Allow";

#[test]
#[ignore = "spawned only inside a disposable Kiro approval PTY"]
fn report_approved_edit_through_installed_hook_commands() {
    run(async {
        let settings: Value =
            serde_json::from_slice(&fs::read(".kiro/hooks/cate-hook.json").unwrap()).unwrap();
        let hooks = settings["hooks"].as_array().unwrap();
        let cwd = std::env::current_dir().unwrap();
        let base = |event| json!({"hook_event_name":event, "session_id":SESSION, "turn_id":TURN, "cwd":cwd});
        post(hooks, "SessionStart", base("SessionStart"));
        post(hooks, "UserPromptSubmit", base("UserPromptSubmit"));
        println!("{APPROVAL}");
        std::io::stdout().flush().unwrap();
        let mut input = [0];
        while std::io::stdin().read(&mut input).unwrap() == 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(input, [b'\r']);
        let path = cwd.join(FILE);
        assert_eq!(fs::read_to_string(&path).unwrap(), BEFORE);
        fs::write(&path, AFTER).unwrap();
        let mut edit = base("PostToolUse");
        edit["tool_name"] = json!("str_replace");
        edit["tool_use_id"] = json!("kiro-approved-edit");
        edit["tool_input"] = json!({"path":path, "oldStr":"before", "newStr":"after"});
        edit["tool_response"] = json!(format!("Replaced text in {}", path.display()));
        post(hooks, "PostToolUse", edit);
        post(hooks, "Stop", base("Stop"));
        fs::write("kiro-approved-hooks-finished", b"true").unwrap();
        ready(Path::new("retire-kiro-approved")).await;
    });
}

#[test]
fn a_generated_kiro_hook_records_the_approved_terminal_edit_and_durable_diff() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let workspace = config.runtime.workspace();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join(FILE), BEFORE).unwrap();
        let executable = root.join("kiro-cli");
        fs::write(&executable, br#"#!/bin/sh
[ "$*" = 'chat --v3' ] || exit 32
/bin/stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 33
exec "$CATE_AGENT_FIXTURE" --ignored --exact kiro_lifecycle::approved_edit::report_approved_edit_through_installed_hook_commands --nocapture
"#).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = root.join("private Kiro hook bridge");
        symlink(
            PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("pinned CLI fixture"))
                .canonicalize()
                .unwrap(),
            &bridge,
        )
        .unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home: home.clone(),
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            })
            .await
            .unwrap();
        let provider = AgentProvider::Kiro;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    hook_bridge: Some(bridge),
                    environment: BTreeMap::from([
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                        ("KIRO_HOME".into(), home.to_str().unwrap().into()),
                    ]),
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let policy = trust.agent_hook_policy().await.unwrap();
        trust
            .set_agent_hook_mode(agent::HookModeChange {
                expected: policy.cursor,
                provider,
                mode: cate_model::AgentHookMode::On,
            })
            .await
            .unwrap();
        drop(trust);
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(OBSERVER), false).await;
        create_caller_panels(&mut peer, &epoch, &["private-kiro-approval"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = rpc::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider,
                prompt: None,
                setup: None,
                terminal: terminal::ShellLaunchRequest {
                    session: session.clone(),
                    operation: 1,
                    size: Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            },
        )
        .await;
        let terminal::LaunchOutcome::Started { terminal } = launch.outcome else {
            panic!("the private Kiro CLI did not start: {launch:?}");
        };
        see_approval(&config, &mut peer, terminal).await;
        let history = agent::EditHistoryRequest {
            checkout: None,
            source: Some(session.clone()),
            before: None,
            limit: 8,
        };
        assert!(
            rpc::<agent::EditHistory>(&mut peer, &history)
                .await
                .records
                .is_empty()
        );
        assert_eq!(fs::read_to_string(workspace.join(FILE)).unwrap(), BEFORE);
        let input = rpc::<terminal::Control>(
            &mut peer,
            &terminal::TerminalCommand {
                epoch,
                sequence: 1,
                terminal,
                action: terminal::TerminalAction::Input { bytes: vec![b'\r'] },
            },
        )
        .await;
        assert_eq!(
            input.outcome,
            terminal::TerminalOutcome::Input { accepted: 1 }
        );
        timeout(
            Duration::from_secs(5),
            ready(&workspace.join("kiro-approved-hooks-finished")),
        )
        .await
        .unwrap();
        let completed = rpc::<agent::Activity>(&mut peer, &()).await;
        assert_eq!(completed.entries[0].status, AgentStatus::Idle);
        assert_eq!(
            completed.turn_completions,
            [agent::AgentTurnCompletion {
                terminal: api::TerminalResource {
                    session: session.clone(),
                    terminal
                },
                sequence: 1,
            }]
        );
        assert_eq!(fs::read_to_string(workspace.join(FILE)).unwrap(), AFTER);
        let recorded = rpc::<agent::EditHistory>(&mut peer, &history).await;
        let [edit] = recorded.records.as_slice() else {
            panic!("expected one Kiro edit");
        };
        assert_eq!(edit.provider, provider);
        assert_eq!(edit.source, session);
        assert_eq!(edit.conversation, SESSION);
        assert_eq!(edit.turn.as_deref(), Some(TURN));
        let [file] = edit.files.as_slice() else {
            panic!("expected one captured file");
        };
        assert_eq!(file.changed.path, FilePath::Utf8(FILE.into()));
        assert_eq!(file.changed.kind, ChangeKind::Modified);
        assert_eq!(file.coverage, EditCoverage::Fragment);
        let request = agent::EditDiffRequest {
            record: edit.id,
            path: file.changed.path.clone(),
        };
        let diff = rpc::<agent::ReadEditDiff>(&mut peer, &request).await;
        let fragment = diff.fragment.as_ref().unwrap();
        assert_eq!(
            fragment.old,
            DiffSide::Text {
                text: "before".into()
            }
        );
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: "after".into()
            }
        );
        assert_eq!(fragment.hunks.as_ref().unwrap().len(), 1);
        fs::write(workspace.join("retire-kiro-approved"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut reopened = ScreenPeer::open(&config, Some(OBSERVER), false).await;
        assert_eq!(
            rpc::<agent::EditHistory>(&mut reopened, &history)
                .await
                .records,
            recorded.records
        );
        assert_eq!(
            rpc::<agent::ReadEditDiff>(&mut reopened, &request).await,
            diff
        );
        drop(reopened);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn post(hooks: &[Value], event: &str, payload: Value) {
    let command = hooks.iter().find(|hook| hook["trigger"] == event).unwrap()["action"]["command"]
        .as_str()
        .unwrap();
    let mut bridge = Command::new("/bin/sh")
        .args(["-c", command])
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(bridge.stdin.take().unwrap(), &payload).unwrap();
    let output = bridge.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{event} bridge failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
}

async fn see_approval(config: &EngineConfig, peer: &mut ScreenPeer, terminal: u64) {
    timeout(Duration::from_secs(5), async {
        let mut frame: Option<Frame> = None;
        let mut request = ScreenNext {
            view: 1,
            terminal,
            history_offset: 0,
            after: None,
            hidden: false,
        };
        loop {
            let (cursor, bulk, exit) = screen_offer(peer.update(&request).await);
            assert!(exit.is_none());
            let bytes = screen_download(config, OBSERVER, bulk).await.unwrap();
            let next = match Packet::decode_binary(&bytes).unwrap() {
                Packet::Snapshot(snapshot) => Frame::from_snapshot(snapshot).unwrap(),
                Packet::Delta(delta) => frame.as_ref().unwrap().apply(&delta).unwrap(),
            };
            if next
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                .contains(APPROVAL)
            {
                return;
            }
            frame = Some(next);
            request.after = Some(cursor);
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("native terminal screen never presented Kiro approval");
}
