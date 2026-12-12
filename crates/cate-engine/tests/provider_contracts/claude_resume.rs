use super::*;
use cate_engine::{ShellCandidate, TerminalShellProfile};

#[path = "stamp_rotation.rs"]
mod stamp_rotation;

const SESSION: &str = "341e6a85-2dd3-4f97-a0d8-8471ad223648";
const WRAPPER: &str = r#"#!/bin/sh
set -eu
test -t 0 && test -t 1 && test -t 2
test "$CATE_AGENT_PROVIDER" = claude-code
fixture=$CATE_CLAUDE_FIXTURE
if [ "${1-}" = --resume ]; then
    test "$#" = 2
    printf '%s\000' "$@" >> "$fixture/resume-argv"
    while [ ! -f "$fixture/resume-exit" ]; do /bin/sleep 0.01; done
    exit 0
fi
CATE_HOOK_PROVIDER=claude-code "$CATE_CLAUDE_BRIDGE" agent-hook < "$fixture/start-hook"
: > "$fixture/ready"
while [ ! -f "$fixture/exit" ]; do
    if [ -f "$fixture/next-hook" ]; then
        CATE_HOOK_PROVIDER=claude-code "$CATE_CLAUDE_BRIDGE" agent-hook < "$fixture/next-hook"
        /bin/mv "$fixture/next-hook" "$fixture/hook-ack"
    fi
    /bin/sleep 0.01
done
if [ -f "$fixture/turn-hook" ]; then
    CATE_HOOK_PROVIDER=claude-code "$CATE_CLAUDE_BRIDGE" agent-hook < "$fixture/turn-hook"
fi
"#;

fn profile(root: &Path, workspace: &Path, event: Option<&str>) -> (AgentLaunchProfile, PathBuf) {
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    let config = root.join("claude-config");
    let bucket: String = workspace
        .to_str()
        .unwrap()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    let projects = config.join("projects").join(bucket);
    fs::create_dir_all(&projects).unwrap();
    let transcript = projects.join(format!("{SESSION}.jsonl"));
    let history = serde_json::json!({"type": "file-history-snapshot", "snapshot": {}});
    let user = serde_json::json!({
        "type": "user", "sessionId": SESSION, "cwd": workspace,
        "uuid": "125a7d46-4cc0-4d64-a0d8-e341d229ac29", "parentUuid": null,
        "message": {"role": "user", "content": "Retain the original project prompt."}
    });
    fs::write(&transcript, format!("{history}\n{user}\n")).unwrap();
    let hook = |kind| {
        serde_json::to_vec(&serde_json::json!({
            "hook_event_name": kind, "session_id": SESSION, "cwd": workspace, "transcript_path": transcript,
            "notification_type": "permission_prompt"
        }))
        .unwrap()
    };
    fs::write(root.join("start-hook"), hook("SessionStart")).unwrap();
    if let Some(event) = event {
        fs::write(root.join("turn-hook"), hook(event)).unwrap();
    }
    let executable = root.join("claude");
    fs::write(&executable, WRAPPER).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = [
        ("CATE_CLAUDE_BRIDGE", bridge.as_path()),
        ("CATE_CLAUDE_FIXTURE", root),
        ("CLAUDE_CONFIG_DIR", config.as_path()),
        ("HOME", root),
    ]
    .into_iter()
    .map(|(key, path)| (key.into(), path.to_str().unwrap().to_owned()))
    .collect();
    (
        AgentLaunchProfile {
            executable,
            hook_bridge: Some(bridge),
            environment,
        },
        transcript,
    )
}

#[tokio::test]
async fn claude_resume_requires_authenticated_turn_evidence_and_preserves_transcript_identity() {
    timeout(Duration::from_secs(30), async {
        for event in [
            None,
            Some("Stop"),
            Some("UserPromptSubmit"),
            Some("Notification"),
        ] {
            check_resume(event, false).await;
        }
    })
    .await
    .expect("Claude resume fixture deadline");
}

/// An older runtime kept such a file for Cursor, Grok and Kiro.
#[tokio::test]
async fn a_terminal_saved_with_a_former_agent_opens_as_a_plain_terminal() {
    timeout(Duration::from_secs(30), check_resume(Some("Stop"), true))
        .await
        .expect("former agent terminal fixture deadline");
}

async fn check_resume(event: Option<&str>, former: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let provider = AgentProvider::ClaudeCode;
    let (profile, transcript) = profile(&root, &workspace, event);
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile.clone())]))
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
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contract = contracts()
        .into_iter()
        .find(|contract| contract.provider == provider)
        .unwrap();
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let launched = peer
        .call::<rpc::LaunchAgent>(&launch(provider, session.clone()))
        .await;
    let rpc::LaunchOutcome::Started { .. } = launched.outcome else {
        panic!("initial Claude launch failed: {launched:?}");
    };
    wait_file(&root.join("ready")).await;
    fs::write(root.join("exit"), []).unwrap();
    let exited = wait_session(&mut peer, rpc::SessionState::Exited).await;
    assert_eq!(exited.can_resume_agent, event.is_some(), "{event:?}");
    assert_eq!(
        config
            .runtime
            .directory()
            .join("claude-resume.json")
            .exists(),
        event.is_some()
    );
    drop((peer, trust));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();

    if former {
        let directory = config.runtime.directory();
        fs::rename(
            directory.join("claude-resume.json"),
            directory.join("grok-resume.json"),
        )
        .unwrap();
    }
    let mut runtime = config
        .start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home: root.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        })
        .await
        .unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let restored = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0);
    assert_eq!(restored.id.panel, session.panel);
    assert_ne!(restored.id.epoch, session.epoch);
    let resumable = event.is_some() && !former;
    assert_eq!(restored.can_resume_agent, resumable, "{event:?}");
    if !resumable {
        assert_eq!(restored.state, rpc::SessionState::Idle);
        let shell = launch(provider, restored.id).terminal;
        let launched = peer.call::<rpc::Shell>(&shell).await;
        assert!(
            matches!(launched.launch.outcome, rpc::LaunchOutcome::Started { .. }),
            "{launched:?}"
        );
    } else {
        assert_eq!(restored.state, rpc::SessionState::Exited);
        let mut request = rpc::ResumeAgentRequest {
            session: restored.id,
            source: cursor(&mut peer, restored.terminal.unwrap()).await,
            operation: 1,
        };
        // The same inode and same session ID cannot hide changes to its prefix.
        let original = fs::read_to_string(&transcript).unwrap();
        fs::write(&transcript, original.replace("Retain", "Change")).unwrap();
        rejected_launch(&mut peer, &request, &root).await;
        fs::write(&transcript, original).unwrap();

        request.operation += 1;
        let retired = root.join("original-transcript");
        fs::rename(&transcript, &retired).unwrap();
        fs::copy(&retired, &transcript).unwrap();
        rejected_launch(&mut peer, &request, &root).await;
        fs::rename(retired, transcript).unwrap();

        request.operation += 1;
        let launched = peer.call::<rpc::ResumeAgent>(&request).await;
        assert!(launched.matches(&request));
        assert!(
            matches!(launched.outcome, rpc::LaunchOutcome::Started { .. }),
            "{launched:?}"
        );
        assert_eq!(peer.call::<rpc::ResumeAgent>(&request).await, launched);
        wait_file(&root.join("resume-argv")).await;
        assert_eq!(
            fs::read(root.join("resume-argv")).unwrap(),
            format!("--resume\0{SESSION}\0").as_bytes()
        );
        fs::write(root.join("resume-exit"), []).unwrap();
        wait_session(&mut peer, rpc::SessionState::Exited).await;
    }
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

async fn rejected_launch(peer: &mut Peer, request: &rpc::ResumeAgentRequest, root: &Path) {
    let rejected = peer.call::<rpc::ResumeAgent>(request).await;
    assert_eq!(
        rejected.outcome,
        rpc::LaunchOutcome::Rejected {
            reason: rpc::LaunchRejection::Gone
        }
    );
    assert_eq!(peer.call::<rpc::ResumeAgent>(request).await, rejected);
    assert!(!root.join("resume-argv").exists());
}
