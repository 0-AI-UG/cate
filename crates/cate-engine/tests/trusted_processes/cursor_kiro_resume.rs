use super::{
    ScreenPeer, caller_terminal, config, create_caller_panels, grant, ready, run, session_catalog,
    terminal_catalog, terminal_options, transcript_fixture_peer,
};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::AgentProvider;
use cate_protocol::{
    Reply, RpcMethod, external_api as api, terminal_rpc as terminal, terminal_screen::Size,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::oneshot, time::timeout};

const SESSION: &str = "c0ffee00-resume-fixture";
const WAIT: Duration = Duration::from_secs(5);
/// A resume launch records its argv instead of running a turn.
const EXECUTABLE: &[u8] = br#"#!/bin/sh
case " $* " in
*" --resume "*|*" --resume-id "*)
    printf '%s\000' "$@" > resume-argv
    while [ ! -f resume-exit ]; do /bin/sleep 0.01; done
    exit 0 ;;
esac
exec "$CATE_AGENT_FIXTURE" --ignored --exact cursor_kiro_resume::report_resumable_turn --nocapture
"#;

async fn rpc<M: RpcMethod>(peer: &mut ScreenPeer, input: &M::Params) -> M::Output {
    let reply = caller_terminal::<M>(peer, input).await;
    let Reply::Ok(value) = reply else {
        panic!("resume fixture RPC {} failed: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

#[test]
#[ignore = "spawned inside the owned private Cursor or Kiro resume PTY"]
fn report_resumable_turn() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        let cwd = std::env::current_dir().unwrap();
        let transcript = std::env::var("CATE_FIXTURE_TRANSCRIPT").unwrap();
        let cursor = std::env::var("CATE_AGENT_PROVIDER").unwrap() == "cursor";
        let events: [&str; 3] = if cursor {
            ["sessionStart", "beforeSubmitPrompt", "stop"]
        } else {
            ["SessionStart", "UserPromptSubmit", "Stop"]
        };
        for (index, name) in events.into_iter().enumerate() {
            if index == 2 {
                fs::write("turn-running", b"true").unwrap();
                ready(Path::new("turn-stop")).await;
                if std::env::var_os("CATE_FIXTURE_SKIP_STOP").is_some() {
                    break;
                }
            }
            let payload = if cursor {
                json!({"hook_event_name":name,"conversation_id":SESSION,
                    "transcript_path":transcript,"status":"completed"})
            } else {
                json!({"hook_event_name":name,"session_id":SESSION,"cwd":cwd})
            };
            rpc::<api::ReportAgentHook>(
                &mut peer,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
        }
        fs::write("turn-stopped", b"true").unwrap();
        ready(Path::new("agent-exit")).await;
    });
}

/// Writes the provider's on-disk session the way the CLI does and returns
/// the launch profile with the transcript the hooks report.
fn provider_store(
    provider: AgentProvider,
    root: &Path,
    workspace: &Path,
    proven: bool,
) -> (AgentLaunchProfile, PathBuf) {
    let executable = root.join(provider.definition().executable);
    fs::write(&executable, EXECUTABLE).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut environment = BTreeMap::from([(
        "CATE_AGENT_FIXTURE".to_owned(),
        std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
    )]);
    let transcript = if provider == AgentProvider::Cursor {
        let data = fs::canonicalize(root).unwrap().join("cursor-data");
        // Cursor names the project directory after the workspace path.
        let slug = if proven {
            workspace
                .to_str()
                .unwrap()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-")
        } else {
            "foreign-project".to_owned()
        };
        let transcript = data
            .join("projects")
            .join(slug)
            .join("agent-transcripts")
            .join(SESSION)
            .join(format!("{SESSION}.jsonl"));
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let prompt = json!({"role":"user","message":{"content":[{"type":"text",
            "text":"<user_query>\nRetain the original Cursor prompt.\n</user_query>"}]}});
        fs::write(&transcript, format!("{prompt}\n")).unwrap();
        environment.insert("CURSOR_DATA_DIR".into(), data.to_str().unwrap().into());
        transcript
    } else {
        let home = fs::canonicalize(root).unwrap().join("kiro-home");
        let bucket = cate_foundation::sha256_hex(workspace.as_os_str().as_encoded_bytes());
        let directory = home.join("sessions").join(&bucket[..16]).join(SESSION);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("session.json"),
            json!({"id":SESSION,"workspacePaths":[workspace],"title":"Kiro resume"}).to_string(),
        )
        .unwrap();
        let prompt = json!({"id":"m1","timestamp":"2026-12-03T10:00:00Z",
            "payload":{"type":"user","content":"Retain the original Kiro prompt."}});
        let transcript = directory.join("messages.jsonl");
        fs::write(&transcript, format!("{prompt}\n")).unwrap();
        environment.insert("KIRO_HOME".into(), home.to_str().unwrap().into());
        if !proven {
            environment.insert("CATE_FIXTURE_SKIP_STOP".into(), "1".into());
        }
        transcript
    };
    environment.insert(
        "CATE_FIXTURE_TRANSCRIPT".into(),
        transcript.to_str().unwrap().into(),
    );
    (
        AgentLaunchProfile {
            executable,
            environment,
            hook_bridge: None,
        },
        transcript,
    )
}

async fn wait_session(
    peer: &mut ScreenPeer,
    state: terminal::SessionState,
) -> terminal::SessionInfo {
    timeout(WAIT, async {
        loop {
            let row = session_catalog(peer).await.sessions.remove(0);
            if row.state == state {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("terminal never reached {state:?}"))
}

async fn serve(
    config: &EngineConfig,
    provider: AgentProvider,
    profile: &AgentLaunchProfile,
    first: bool,
) -> (
    cate_model::EpochId,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<cate_engine::LocalServeReport>>,
) {
    let mut runtime = config.start_local_terminals().await.unwrap();
    if first {
        grant(&runtime.trust()).await;
    }
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile.clone())]))
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (shutdown, stop) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stop.await;
    }));
    (epoch, shutdown, serving)
}

async fn resume(
    peer: &mut ScreenPeer,
    restored: &terminal::SessionInfo,
    operation: u64,
) -> terminal::LaunchOutcome {
    let terminal = restored.terminal.unwrap();
    let source = terminal_catalog(peer)
        .await
        .terminals
        .into_iter()
        .find(|row| row.cursor.terminal == terminal)
        .unwrap()
        .cursor;
    rpc::<terminal::ResumeAgent>(
        peer,
        &terminal::ResumeAgentRequest {
            session: restored.id.clone(),
            source,
            operation,
        },
    )
    .await
    .outcome
}

fn check_resume(provider: AgentProvider, proven: bool) {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace().to_owned();
        let (profile, transcript) = provider_store(provider, fixture.root(), &workspace, proven);
        let (epoch, shutdown, serving) = serve(&config, provider, &profile, true).await;
        let mut peer = ScreenPeer::open(&config, Some(177), false).await;
        create_caller_panels(&mut peer, &epoch, &["resume-provider"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launched = rpc::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider,
                setup: None,
                prompt: None,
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
        let terminal::LaunchOutcome::Started { .. } = launched.outcome else {
            panic!("{provider:?} resume fixture did not start");
        };
        timeout(WAIT, ready(&workspace.join("turn-running")))
            .await
            .expect("private agent child did not start its turn");
        fs::write(workspace.join("turn-stop"), b"true").unwrap();
        timeout(WAIT, ready(&workspace.join("turn-stopped")))
            .await
            .expect("private agent child did not end its turn");
        fs::write(workspace.join("agent-exit"), b"true").unwrap();
        let exited = wait_session(&mut peer, terminal::SessionState::Exited).await;
        assert_eq!(exited.can_resume_agent, proven, "{provider:?}");
        let stamps = config
            .runtime
            .directory()
            .join(format!("{}-resume.json", provider.as_str()));
        assert_eq!(stamps.exists(), proven, "{provider:?}");
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        if !proven {
            return;
        }

        let (_, shutdown, serving) = serve(&config, provider, &profile, false).await;
        let mut peer = ScreenPeer::open(&config, Some(178), false).await;
        let restored = wait_session(&mut peer, terminal::SessionState::Exited).await;
        assert_eq!(restored.id.panel, session.panel);
        assert!(restored.can_resume_agent, "{provider:?}");
        // The same file and session cannot hide a changed first record.
        let original = fs::read_to_string(&transcript).unwrap();
        fs::write(&transcript, original.replace("Retain", "Change")).unwrap();
        assert_eq!(
            resume(&mut peer, &restored, 1).await,
            terminal::LaunchOutcome::Rejected {
                reason: terminal::LaunchRejection::Gone
            }
        );
        assert!(!workspace.join("resume-argv").exists());
        fs::write(&transcript, &original).unwrap();
        let resumed = resume(&mut peer, &restored, 2).await;
        assert!(
            matches!(resumed, terminal::LaunchOutcome::Started { .. }),
            "{resumed:?}"
        );
        timeout(WAIT, async {
            while !workspace.join("resume-argv").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("resume argv was not recorded");
        let mut expected = provider
            .definition()
            .resume_args(SESSION)
            .unwrap()
            .join("\0");
        expected.push('\0');
        assert_eq!(
            fs::read_to_string(workspace.join("resume-argv")).unwrap(),
            expected
        );
        fs::write(workspace.join("resume-exit"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn cursor_resume_binds_the_workspace_transcript_and_survives_restart() {
    check_resume(AgentProvider::Cursor, true);
}

#[test]
fn cursor_resume_rejects_a_transcript_outside_the_workspace_project() {
    check_resume(AgentProvider::Cursor, false);
}

#[test]
fn kiro_resume_binds_the_saved_session_and_survives_restart() {
    check_resume(AgentProvider::Kiro, true);
}

#[test]
fn kiro_resume_requires_a_saved_turn() {
    check_resume(AgentProvider::Kiro, false);
}
