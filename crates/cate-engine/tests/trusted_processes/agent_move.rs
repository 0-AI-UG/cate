//! An agent goes along when a person switches its terminal to another
//! checkout (Electron `daemon.agents.test.ts`).
use super::{
    ScreenPeer, caller_terminal, create_caller_panels, grant, panel_change, run, session_catalog,
    terminal_panel_contract::initialize_worktree_fixture_repository,
};
use super::{agent_start::CODEX_OPENS, config};
use cate_model::{AgentProvider, Batch, Discard, Operation, Panel, PanelId};
use cate_protocol::{
    ClosingWork, DocumentRpcResult, Reply, RpcMethod, document_rpc, file_rpc::FilePath,
    repository_rpc as repo, terminal_rpc as rpc,
};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::{sleep, timeout};

const SESSION: &str = "6925f46a-a0ff-464b-a96e-5193d5116da5";

/// Notes where and how it was started, has one turn, and tells what a
/// later prompt was given.
fn fake_codex(bin: &Path) {
    let script = format!(
        r#"#!/bin/sh
set -eu
{CODEX_OPENS}
printf '%s|%s\n' "$PWD" "$*" >> "$MOVE_LOG/launches"
rollout="$CODEX_HOME/sessions/2026/09/27/rollout-move-{SESSION}.jsonl"
if [ ! -f "$rollout" ]; then
    /bin/mkdir -p "${{rollout%/*}}"
    printf '{{"type":"session_meta","payload":{{"id":"{SESSION}","cwd":"%s"}}}}\n' "$PWD" > "$rollout"
fi
report() {{
    printf '{{"hook_event_name":"%s","session_id":"{SESSION}","prompt":"go on","cwd":"%s","transcript_path":"%s"}}' "$1" "$PWD" "$rollout" |
        CATE_HOOK_PROVIDER=codex "$MOVE_CLI" agent-hook
}}
case "$*" in
    *resume*) while [ ! -f "$MOVE_LOG/go" ]; do /bin/sleep 0.02; done ;;
esac
if [ -z "${{MOVE_SILENT:-}}" ]; then
    report UserPromptSubmit >> "$MOVE_LOG/contexts"
    report Stop > /dev/null
fi
exec /bin/cat
"#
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
    switch_checkout(true);
}

#[test]
fn an_agent_that_has_no_conversation_yet_starts_anew_where_its_terminal_switches_to() {
    switch_checkout(false);
}

fn switch_checkout(prompted: bool) {
    run(async move {
        let (fixture, config) = config();
        let workspace = fs::canonicalize(config.runtime.workspace()).unwrap();
        initialize_worktree_fixture_repository(&workspace);
        fs::create_dir(workspace.join(".codex")).unwrap();
        let (bin, home, log) = (
            fixture.root().join("move-bin"),
            fixture.root().join("move-home"),
            fixture.root().join("move-log"),
        );
        for folder in [&bin, &home, &log] {
            fs::create_dir(folder).unwrap();
        }
        let home = fs::canonicalize(home).unwrap();
        fake_codex(&bin);
        let cli = std::env::var("CATE_TEST_CLI").expect("run with the Cargo-built cate CLI");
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
                ("MOVE_CLI".into(), cli.clone()),
                ("MOVE_SILENT".into(), if prompted { "" } else { "1" }.into()),
            ]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        runtime.enable_agent_discovery(Some(cli.into())).unwrap();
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

        let launch = rpc::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            prompt: None,
            setup: None,
            terminal: rpc::ShellLaunchRequest {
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
            },
        };
        let reply = caller_terminal::<rpc::LaunchAgent>(&mut peer, &launch).await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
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
