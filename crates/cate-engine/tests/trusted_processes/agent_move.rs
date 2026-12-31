//! An agent goes along when a person switches its terminal to another
//! checkout (Electron `daemon.agents.test.ts`).
use super::{
    ScreenPeer, caller_terminal, create_caller_panels, grant, panel_change, run, session_catalog,
    terminal_panel_contract::initialize_worktree_fixture_repository,
};
use super::{agent_start::codex_opens, config};
use cate_engine::EngineConfig;
use cate_model::{AgentProvider, Batch, Discard, Operation, Panel, PanelId};
use cate_protocol::{
    ClosingWork, DocumentRpcResult, Reply, RpcMethod, agent_rpc as agent, document_rpc,
    external_api::TerminalResource, file_rpc::FilePath, repository_rpc as repo,
    terminal_rpc as rpc,
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const SESSION: &str = "6925f46a-a0ff-464b-a96e-5193d5116da5";

/// Notes where and how it was started, has one turn, and tells what a
/// later prompt was given.
fn fake_codex(bin: &Path) {
    let script = format!(
        r#"#!/bin/sh
set -eu
{opens}
printf '%s|%s\n' "$PWD" "$*" >> "$MOVE_LOG/launches"
rollout="$CODEX_HOME/sessions/2026/09/27/rollout-move-{SESSION}.jsonl"
if [ ! -f "$rollout" ]; then
    /bin/mkdir -p "${{rollout%/*}}"
    printf '{{"type":"session_meta","payload":{{"id":"{SESSION}","cwd":"%s"}}}}\n' "$PWD" > "$rollout"
    printf '{{"type":"event_msg","payload":{{"type":"user_message","message":"go on","images":[]}}}}\n' >> "$rollout"
fi
report() {{
    printf '{{"hook_event_name":"%s","session_id":"{SESSION}","prompt":"go on","cwd":"%s","transcript_path":"%s"}}' "$1" "$PWD" "$rollout" |
        cate_hook codex
}}
# What Codex is given beside a prompt before its turn begins.
context() {{
    printf '{{"agentId":"codex","terminalId":"%s","sessionId":"{SESSION}"}}' "$CATE_TERMINAL_ID" |
        /usr/bin/curl -sS --fail --noproxy '*' -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/prompt-context"
}}
at_prompt {SESSION}
case "$*" in
    *resume*) while [ ! -f "$MOVE_LOG/go" ]; do /bin/sleep 0.02; done ;;
esac
if [ -z "${{MOVE_SILENT:-}}" ]; then
    # Nothing is noted where there is nothing to tell.
    given=$(context)
    [ -z "$given" ] || printf '%s\n' "$given" >> "$MOVE_LOG/contexts"
    report TurnStart
    report TurnEnd
fi
exec /bin/cat
"#,
        opens = codex_opens(),
    );
    let path = bin.join("codex");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

async fn lines(path: &Path, count: usize) -> Vec<String> {
    timeout(Duration::from_secs(15), async {
        loop {
            let text = fs::read_to_string(path).unwrap_or_default();
            if text.lines().count() >= count {
                return text.lines().map(str::to_owned).collect();
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} never had {count} lines", path.display()))
}

#[test]
fn an_agent_takes_its_conversation_to_the_checkout_its_terminal_switches_to() {
    switch_checkout(true, false);
}

#[test]
fn an_agent_that_has_no_conversation_yet_starts_anew_where_its_terminal_switches_to() {
    switch_checkout(false, false);
}

#[test]
fn an_agent_typed_into_a_shell_takes_its_conversation_to_the_checkout_it_switches_to() {
    switch_checkout(true, true);
}

/// A computer with the fake Codex on its PATH: the shell people type into,
/// and where the fake notes what it was asked.
fn computer(fixture: &Path, prompted: bool) -> (cate_engine::TerminalShellProfile, PathBuf) {
    let (bin, home, log) = (
        fixture.join("move-bin"),
        fixture.join("move-home"),
        fixture.join("move-log"),
    );
    for folder in [&bin, &home, &log] {
        fs::create_dir(folder).unwrap();
    }
    let home = fs::canonicalize(home).unwrap();
    fake_codex(&bin);
    let shell = cate_engine::TerminalShellProfile {
        preferred: Some(cate_engine::ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![],
        }),
        fallbacks: vec![],
        home: home.clone(),
        terminal_type: "xterm-256color".into(),
        environment: BTreeMap::from([
            ("PATH".into(), format!("{}:/usr/bin:/bin", bin.display())),
            (
                "CODEX_HOME".into(),
                home.join("codex").to_str().unwrap().into(),
            ),
            ("MOVE_LOG".into(), log.to_str().unwrap().into()),
            ("MOVE_SILENT".into(), if prompted { "" } else { "1" }.into()),
        ]),
    };
    (shell, log)
}

async fn start(
    config: EngineConfig,
    shell: cate_engine::TerminalShellProfile,
) -> cate_engine::LocalRuntime {
    let codex = Path::new(&shell.environment["PATH"].split(':').next().unwrap()).join("codex");
    let mut environment = shell.environment.clone();
    environment.insert("HOME".into(), shell.home.to_str().unwrap().into());
    let mut runtime = config
        .start_local_terminals_with_shell(shell)
        .await
        .unwrap();
    // Connects Codex to Cate without a server of its own.
    runtime.use_cli("/usr/bin/true".into());
    runtime
        .configure_agent_launches(BTreeMap::from([(
            AgentProvider::Codex,
            cate_engine::AgentLaunchProfile {
                executable: codex,
                environment,
            },
        )]))
        .unwrap();
    runtime
}

/// Opens the panel's shell and types `codex` into it.
async fn type_codex(peer: &mut ScreenPeer, request: &rpc::ShellLaunchRequest) -> u64 {
    let Reply::Ok(value) = peer.call::<rpc::Shell>(request).await else {
        panic!("no shell");
    };
    let reply = rpc::Shell::decode_output(value).unwrap();
    let rpc::LaunchOutcome::Started { terminal } = reply.launch.outcome else {
        panic!("no shell: {reply:?}");
    };
    let typed = peer
        .call::<rpc::Control>(&rpc::TerminalCommand {
            epoch: reply.launch.session.epoch.clone(),
            sequence: 1,
            terminal,
            action: rpc::TerminalAction::Input {
                bytes: b"codex\r".to_vec(),
            },
        })
        .await;
    assert!(matches!(typed, Reply::Ok(_)), "{typed:?}");
    terminal
}

fn launch_request(session: rpc::SessionId) -> rpc::ShellLaunchRequest {
    rpc::ShellLaunchRequest {
        session,
        operation: 1,
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 0,
        palette: super::terminal_options().palette,
    }
}

#[test]
fn a_typed_agent_has_its_conversation_in_the_chat_and_resumes_after_a_restart() {
    run(async {
        let (fixture, config) = config();
        let workspace = fs::canonicalize(config.runtime.workspace()).unwrap();
        fs::create_dir(workspace.join(".codex")).unwrap();
        let (shell, log) = computer(fixture.root(), true);
        let runtime = start(config, shell.clone()).await;
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let stamps = runtime
            .endpoint()
            .paths()
            .directory()
            .join("codex-resume.json");
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut peer = ScreenPeer::open(&config, Some(233), false).await;
        create_caller_panels(&mut peer, &epoch, &["agent"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let terminal = type_codex(&mut peer, &launch_request(session.clone())).await;
        lines(&log.join("launches"), 1).await;

        let poll = agent::ConversationPoll {
            terminal: TerminalResource {
                session: session.clone(),
                terminal,
            },
            after: None,
        };
        timeout(Duration::from_secs(15), async {
            loop {
                if let Reply::Ok(value) = peer.call::<agent::PollConversation>(&poll).await
                    && let agent::ConversationUpdate::Snapshot { snapshot, .. } =
                        agent::PollConversation::decode_output(value).unwrap()
                    && snapshot
                        .page
                        .is_some_and(|page| page.messages.iter().any(|m| m.text == "go on"))
                {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the typed agent never had a conversation");
        timeout(Duration::from_secs(15), async {
            while !fs::read_to_string(&stamps).is_ok_and(|text| text.contains(SESSION)) {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("its session was never kept");
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = start(config, shell).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut peer = ScreenPeer::open(&config, Some(234), false).await;
        let restored = timeout(Duration::from_secs(15), async {
            loop {
                let shown = session_catalog(&mut peer).await.sessions.remove(0);
                if shown.can_resume_agent {
                    return shown;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the panel never offered to resume");
        let Reply::Ok(value) = peer.call::<rpc::List>(&()).await else {
            panic!("no screens");
        };
        let source = rpc::List::decode_output(value)
            .unwrap()
            .terminals
            .into_iter()
            .find(|row| Some(row.cursor.terminal) == restored.terminal)
            .unwrap()
            .cursor;
        let resumed = peer
            .call::<rpc::ResumeAgent>(&rpc::ResumeAgentRequest {
                session: restored.id,
                operation: 1,
                source,
            })
            .await;
        assert!(matches!(resumed, Reply::Ok(_)), "{resumed:?}");
        let launched = lines(&log.join("launches"), 2).await;
        assert!(
            launched[1].ends_with(&format!("|resume {SESSION}")),
            "{launched:?}"
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn switch_checkout(prompted: bool, typed: bool) {
    run(async move {
        let (fixture, config) = config();
        let workspace = fs::canonicalize(config.runtime.workspace()).unwrap();
        initialize_worktree_fixture_repository(&workspace);
        fs::create_dir(workspace.join(".codex")).unwrap();
        let (shell, log) = computer(fixture.root(), prompted);
        let runtime = start(config, shell).await;
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        grant(&runtime.trust()).await;
        let document = runtime.document_handle().clone();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(232), false).await;
        create_caller_panels(&mut peer, &epoch, &["agent"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;

        let Reply::Ok(value) = caller_terminal::<repo::Status>(&mut peer, &()).await else {
            panic!("no Git status");
        };
        let commit = repo::Status::decode_output(value).unwrap().head.unwrap();
        let create = repo::CreateWorktreeRequest {
            name: "side".into(),
            commit,
        };
        let Reply::Ok(value) = caller_terminal::<repo::CreateWorktree>(&mut peer, &create).await
        else {
            panic!("no worktree");
        };
        let repo::LinkedCheckout::Ready {
            path: FilePath::Utf8(side),
        } = repo::CreateWorktree::decode_output(value).unwrap().checkout
        else {
            panic!("the worktree is not ready");
        };

        if typed {
            type_codex(&mut peer, &launch_request(session)).await;
        } else {
            let launch = rpc::AgentLaunchRequest {
                provider: AgentProvider::Codex,
                prompt: None,
                setup: None,
                terminal: launch_request(session),
            };
            let reply = caller_terminal::<rpc::LaunchAgent>(&mut peer, &launch).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        }
        lines(&log.join("launches"), 1).await;

        // The question names the agent, and whether its conversation goes along.
        let panel = PanelId::new("agent").unwrap();
        let asked = cate_protocol::ClosePreparation {
            panels: vec![panel.clone()],
        };
        let blocker = timeout(Duration::from_secs(15), async {
            loop {
                let reply = peer.call::<document_rpc::PrepareClose>(&asked).await;
                if let Reply::Ok(value) = reply
                    && let DocumentRpcResult::Value(mut blockers) =
                        document_rpc::PrepareClose::decode_output(value).unwrap()
                    && let Some(blocker) = blockers.pop()
                    && matches!(&blocker.work, ClosingWork::Program { agent: Some(agent), .. }
                        if agent.resumes == prompted
                            && (agent.ready || !prompted)
                            && agent.name == "Codex")
                {
                    return blocker;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the question never named the agent");

        let before = document.snapshot().await.unwrap();
        let worktree = before
            .document
            .worktrees
            .iter()
            .find(|(_, record)| record.path == side)
            .map(|(id, _)| id.clone())
            .unwrap();
        let record = before.document.panels[&panel].clone();
        let switch = Batch {
            operations: vec![Operation::ReplacePanel {
                id: panel.clone(),
                panel: Panel {
                    worktree: Some(worktree),
                    ..record
                },
            }],
            discard: BTreeMap::from([(panel.clone(), Discard::Work(blocker.stamp))]),
        };
        let applied = panel_change(&mut peer, &epoch, 2, before.sequence, switch).await;
        assert!(
            matches!(applied, DocumentRpcResult::Value(_)),
            "{applied:?}"
        );

        // It continues there, and no viewer starts a shell meanwhile.
        let launched = lines(&log.join("launches"), 2).await;
        let (folder, args) = launched[1].split_once('|').unwrap();
        assert_eq!(Path::new(folder), Path::new(&side));
        match prompted {
            true => assert!(args.contains(&format!("resume {SESSION} -C .")), "{args}"),
            false => assert!(!args.contains("resume"), "{args}"),
        }
        timeout(Duration::from_secs(10), async {
            loop {
                let shown = session_catalog(&mut peer).await.sessions.remove(0);
                assert_ne!(shown.state, rpc::SessionState::Idle);
                if shown.state == rpc::SessionState::Running {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        if !prompted {
            drop(peer);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
            return;
        }
        // The note is set right after the start is answered.
        sleep(Duration::from_millis(300)).await;
        fs::write(log.join("go"), b"").unwrap();
        let contexts = lines(&log.join("contexts"), 1).await.join("\n");
        assert!(
            contexts.contains(&format!(
                "It worked in {} and now works in {side}.",
                workspace.display()
            )),
            "{contexts}"
        );

        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
