use super::*;
use serde_json::json;

const APPROVED: &str = "approved";
const ROOT: &str = "root";
const ROOT_PROMPT: &str = "Prompt from the root Codex thread";

#[derive(Clone, Copy)]
enum Candidates {
    RootAndChild,
    Ambiguous,
    Missing,
    Partial,
    Foreign,
}

#[tokio::test]
#[ignore = "gap: codex-process-root-rollout-binding"]
async fn root_rollout_binds_when_owned_codex_holds_duplicate_root_and_child_descriptors() {
    let identity = observe_owned_candidates(Candidates::RootAndChild).await;
    assert_eq!(
        identity,
        Some((ROOT.into(), ROOT_PROMPT.into())),
        "the owned Codex PTY held the same complete root twice and a complete child once"
    );
}

#[tokio::test]
async fn codex_conversation_does_not_publish_ambiguous_missing_partial_or_foreign_rollouts() {
    for candidates in [
        Candidates::Ambiguous,
        Candidates::Missing,
        Candidates::Partial,
        Candidates::Foreign,
    ] {
        assert_eq!(observe_owned_candidates(candidates).await, None);
    }
}

async fn observe_owned_candidates(candidates: Candidates) -> Option<(String, String)> {
    timeout(Duration::from_secs(12), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("codex-home");
        let sessions = home.join("sessions/2026/11/02");
        let foreign = root.join("other-codex/sessions/2026/11/02");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&foreign).unwrap();
        let candidate_paths = match candidates {
            Candidates::RootAndChild => {
                let root = rollout(&sessions, &workspace, ROOT, json!("cli"), ROOT_PROMPT);
                let child = rollout(
                    &sessions,
                    &workspace,
                    "child",
                    json!({"subagent":{"thread_spawn":{"parent_thread_id":ROOT}}}),
                    "Prompt from the child Codex thread",
                );
                vec![root.clone(), child, root]
            }
            Candidates::Ambiguous => [
                rollout(
                    &sessions,
                    &workspace,
                    "first",
                    json!("cli"),
                    "First candidate",
                ),
                rollout(
                    &sessions,
                    &workspace,
                    "second",
                    json!("cli"),
                    "Second candidate",
                ),
            ]
            .into(),
            Candidates::Missing => Vec::new(),
            Candidates::Partial => {
                let file = sessions.join("rollout-2026-11-02T12-00-00-partial.jsonl");
                fs::write(&file, br#"{"type":"session_meta""#).unwrap();
                vec![file]
            }
            Candidates::Foreign => vec![rollout(
                &foreign,
                &workspace,
                "foreign",
                json!("cli"),
                "The other profile's prompt",
            )],
        };
        let (control, control_id, control_prompt) =
            if matches!(candidates, Candidates::RootAndChild) {
                (candidate_paths[0].clone(), ROOT, ROOT_PROMPT)
            } else {
                let prompt = "Authenticated control";
                (
                    rollout(&sessions, &workspace, APPROVED, json!("cli"), prompt),
                    APPROVED,
                    prompt,
                )
            };
        let payload = json!({"hook_event_name":"SessionStart","session_id":control_id,
            "source":"startup","cwd":workspace,"transcript_path":control});
        fs::write(
            workspace.join("session-start.json"),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
        let executable = root.join("codex");
        fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
test -t 0 && test -t 1 && test -t 2
if [ "$CANDIDATE_COUNT" -ge 1 ]; then exec 7< "$CANDIDATE_ONE"; fi
if [ "$CANDIDATE_COUNT" -ge 2 ]; then exec 8< "$CANDIDATE_TWO"; fi
if [ "$CANDIDATE_COUNT" -ge 3 ]; then exec 9< "$CANDIDATE_THREE"; fi
touch candidates-open
while [ ! -f report-session-start ]; do /bin/sleep 0.01; done
CATE_HOOK_PROVIDER=codex "$CATE_FIXTURE_CLI" agent-hook < session-start.json
touch hook-reported
while [ ! -f retire ]; do /bin/sleep 0.01; done
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let provider = AgentProvider::Codex;
        let mut environment = BTreeMap::from([
            ("CODEX_HOME".into(), home.to_str().unwrap().into()),
            ("HOME".into(), home.to_str().unwrap().into()),
            (
                "CATE_FIXTURE_CLI".into(),
                std::env::var("CATE_TEST_CLI").expect("pinned CLI fixture"),
            ),
            ("CANDIDATE_COUNT".into(), candidate_paths.len().to_string()),
        ]);
        for (variable, path) in ["CANDIDATE_ONE", "CANDIDATE_TWO", "CANDIDATE_THREE"]
            .into_iter()
            .zip(&candidate_paths)
        {
            environment.insert(variable.into(), path.to_str().unwrap().into());
        }
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    hook_bridge: None,
                    environment,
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
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        let contract = contracts()
            .into_iter()
            .find(|row| row.provider == provider)
            .unwrap();
        create_panels(&mut peer, epoch, &[contract]).await;
        let session = peer
            .call::<terminal_rpc::Sessions>(&())
            .await
            .sessions
            .remove(0)
            .id;
        let launch = peer
            .call::<terminal_rpc::LaunchAgent>(&launch(provider, session.clone()))
            .await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = launch.outcome else {
            panic!("the private Codex terminal did not start");
        };
        wait_file(&workspace.join("candidates-open")).await;
        sleep(Duration::from_millis(1100)).await;
        let target = TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let reply = peer
            .call::<agent_rpc::PollConversation>(&feed.request())
            .await;
        feed.apply(reply).unwrap();
        let identity = feed
            .snapshot()
            .unwrap()
            .page
            .as_ref()
            .map(|page| (page.provider_session.clone(), page.messages[0].text.clone()));
        fs::write(workspace.join("report-session-start"), b"").unwrap();
        wait_file(&workspace.join("hook-reported")).await;
        let page = peer
            .call::<agent_rpc::Conversation>(&agent_rpc::ConversationRequest {
                terminal: target,
                older_than: None,
            })
            .await;
        assert_eq!(page.provider_session, control_id);
        assert_eq!(page.messages[0].text, control_prompt);
        fs::write(workspace.join("retire"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        identity
    })
    .await
    .expect("isolated Codex rollout binding fixture deadline")
}

fn rollout(sessions: &Path, workspace: &Path, id: &str, source: Value, prompt: &str) -> PathBuf {
    let file = sessions.join(format!("rollout-2026-11-02T12-00-00-{id}.jsonl"));
    let header = json!({"type":"session_meta","payload":{"id":id,"cwd":workspace,"source":source}});
    let line = json!({"type":"event_msg","payload":{"type":"user_message","message":prompt}});
    fs::write(&file, format!("{header}\n{line}\n")).unwrap();
    file
}
