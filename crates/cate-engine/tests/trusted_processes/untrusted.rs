//! Until a person trusts a workspace nothing of it runs, and taking trust
//! back ends what runs (Electron `trust.test.ts`).
use super::run;
use super::{
    ScreenPeer, caller_terminal, config, create_caller_panels, session_catalog, terminal_options,
};
use cate_model::AgentProvider;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod, repository_rpc, skill_rpc, terminal_rpc as terminal,
    trust_rpc,
};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path};

/// Every program a call of the runtime could start notes that it ran.
const PROGRAMS: [&str; 6] = ["git", "gh", "codex", "claude", "opencode", "pi"];

fn stand_ins(bin: &Path, log: &Path) {
    fs::create_dir(bin).unwrap();
    for name in PROGRAMS {
        let program = bin.join(name);
        let script = format!("#!/bin/sh\necho {name} >> '{}'\nexit 1\n", log.display());
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

async fn raw(peer: &mut ScreenPeer, method: &str) -> Reply {
    peer.next += 1;
    let request = Message::Request {
        id: peer.next,
        method: method.into(),
        params: serde_json::Value::Null,
    };
    peer.write
        .enqueue(&cate_transport::Frame::Control(request))
        .unwrap();
    peer.write.flush().await.unwrap();
    peer.receive(peer.next).await
}

use std::time::Duration;
use tokio::time::timeout;

fn refused(reply: &Reply) -> bool {
    matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
}

fn shell_launch(session: terminal::SessionId, operation: u64) -> terminal::ShellLaunchRequest {
    terminal::ShellLaunchRequest {
        session,
        operation,
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 0,
        palette: terminal_options().palette,
    }
}

async fn set_trust(peer: &mut ScreenPeer, trusted: bool) {
    let current = match peer.call::<trust_rpc::Snapshot>(&()).await {
        Reply::Ok(value) => trust_rpc::Snapshot::decode_output(value).unwrap(),
        Reply::Error(error) => panic!("no trust: {error:?}"),
    };
    let change = trust_rpc::TrustChange {
        expected: current.cursor,
        trusted,
    };
    let reply = caller_terminal::<trust_rpc::Change>(peer, &change).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
}

#[test]
fn until_it_is_trusted_every_call_that_would_run_a_process_is_refused_and_none_runs() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, log) = (root.join("stand-ins"), root.join("ran.log"));
        stand_ins(&bin, &log);
        let home = root.join("untrusted-home");
        fs::create_dir(&home).unwrap();
        let shell = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), bin.display().to_string())]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        runtime.enable_agent_discovery().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(231), false).await;
        let mut ran = Vec::new();
        for method in repository_rpc::METHODS {
            let reply = raw(&mut peer, method.name).await;
            // Watching the checkouts is answered with none of them.
            let watches = method.name == <repository_rpc::WatchCheckouts as RpcMethod>::SPEC.name;
            if !watches && !refused(&reply) {
                ran.push((method.name, reply));
            }
        }
        assert!(ran.is_empty(), "not refused: {ran:?}");
        let skill = cate_model::skills::SkillToInstall {
            id: "s".into(),
            name: "s".into(),
            description: String::new(),
            source: cate_model::skills::SkillSourceRef {
                repo: "a/b".into(),
                reference: "main".into(),
                path: "s".into(),
            },
        };
        assert!(refused(&peer.call::<skill_rpc::Install>(&skill).await));
        let named = skill_rpc::SkillNamed { name: "s".into() };
        assert!(refused(&peer.call::<skill_rpc::Uninstall>(&named).await));

        create_caller_panels(&mut peer, &epoch, &["shell", "agent"]).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        let [agent, shell] = &sessions[..] else {
            panic!("two terminals");
        };
        let request = shell_launch(shell.id.clone(), 1);
        match caller_terminal::<terminal::Shell>(&mut peer, &request).await {
            reply @ Reply::Error(_) => assert!(refused(&reply), "{reply:?}"),
            Reply::Ok(value) => assert!(matches!(
                terminal::Shell::decode_output(value)
                    .unwrap()
                    .launch
                    .outcome,
                terminal::LaunchOutcome::Rejected {
                    reason: terminal::LaunchRejection::Untrusted
                }
            )),
        }
        let request = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: shell_launch(agent.id.clone(), 1),
        };
        match caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await {
            reply @ Reply::Error(_) => assert!(refused(&reply), "{reply:?}"),
            Reply::Ok(value) => assert_eq!(
                terminal::LaunchAgent::decode_output(value).unwrap().outcome,
                terminal::LaunchOutcome::Rejected {
                    reason: terminal::LaunchRejection::Untrusted
                }
            ),
        }
        let sessions = session_catalog(&mut peer).await.sessions;
        assert!(sessions.iter().all(|session| session.terminal.is_none()));
        assert!(!log.exists(), "{:?}", fs::read_to_string(&log));

        // The same stand-ins run once a person trusts the workspace.
        set_trust(&mut peer, true).await;
        let request = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: shell_launch(agent.id.clone(), 2),
        };
        let reply = caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        timeout(Duration::from_secs(5), async {
            while !log.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("no stand-in ran after trust");
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn taking_trust_back_ends_the_running_terminals() {
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("revoke-home");
        fs::create_dir(&home).unwrap();
        let shell = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(231), false).await;
        set_trust(&mut peer, true).await;
        create_caller_panels(&mut peer, &epoch, &["shell"]).await;
        let session = session_catalog(&mut peer).await.sessions[0].id.clone();
        let started =
            caller_terminal::<terminal::Shell>(&mut peer, &shell_launch(session.clone(), 1)).await;
        assert!(matches!(started, Reply::Ok(_)), "{started:?}");
        let shown = session_catalog(&mut peer).await.sessions;
        assert!(shown[0].terminal.is_some());
        set_trust(&mut peer, false).await;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while session_catalog(&mut peer).await.sessions[0].state == terminal::SessionState::Running
        {
            assert!(tokio::time::Instant::now() < deadline, "the shell goes on");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        match caller_terminal::<terminal::Shell>(&mut peer, &shell_launch(session, 2)).await {
            Reply::Error(_) => {}
            Reply::Ok(value) => assert!(matches!(
                terminal::Shell::decode_output(value)
                    .unwrap()
                    .launch
                    .outcome,
                terminal::LaunchOutcome::Rejected { .. }
            )),
        }
        assert_ne!(
            session_catalog(&mut peer).await.sessions[0].state,
            terminal::SessionState::Running
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
