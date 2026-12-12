use super::*;
use cate_model::AgentProvider;
use cate_protocol::{CallerToken, external_api as api, repository_rpc as repo};
use std::os::unix::fs::PermissionsExt;

#[test]
fn native_agents_run_in_managed_checkouts_with_the_exact_supplied_prompt_names() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        initialize_worktree_fixture_repository(workspace);
        let executable = fixture.root().join("codex");
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nset -eu\n{}{}",
                crate::agent_start::CODEX_OPENS,
                r#"
test -t 0 && test -t 1 && test -t 2
IFS= read -r prompt
printf '%s\n' "$(pwd -P)" "$prompt" > agent-receipt-tmp
/bin/mv agent-receipt-tmp agent-receipt
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        // In use here: Auto turns its hooks on.
        fs::create_dir(workspace.join(".codex")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(profile(fixture.root().join("home"), "/bin/sh", &[]))
            .await
            .unwrap();
        let provider = AgentProvider::Codex;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                cate_engine::AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
                    hook_bridge: Some(std::env::var_os("CATE_TEST_CLI").unwrap().into()),
                },
            )]))
            .unwrap();
        grant(&runtime.trust()).await;
        let document = runtime.document_handle().clone();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(196), false).await;
        create_caller_panels(&mut owner, &epoch, &["agent-worktree-name-caller"]).await;
        let caller_session = session_catalog(&mut owner).await.sessions.remove(0).id;
        let marker = fixture.root().join("caller");
        caller_wire_launch(&mut owner, caller_session, &marker).await;
        let receipt = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(receipt["token"].as_str().unwrap().into()).unwrap();
        let mut policy = cli_policy(&mut owner).await;
        policy.enabled = true;
        policy.control = true;
        assert!(matches!(
            change_cli(&mut owner, &policy).await,
            Reply::Ok(_)
        ));
        let mut caller = caller_peer(&config, token, false).await;
        let status = output::<repo::Status>(&mut owner, &()).await;
        let commit = status.head.unwrap();

        for (prompt, name) in [
            (
                "Fix the flaky login test!",
                "agent-fix-the-flaky-login-test-x1y2",
            ),
            ("???", "agent-work-x1y2"),
        ] {
            let request = api::AgentStartRequest {
                prompt: prompt.into(),
                agent_id: Some(provider),
                title: None,
                worktree_id: None,
                canvas_panel_id: None,
            };
            let before = document.snapshot().await.unwrap();
            let reply = start_with_legacy_new_worktree(&mut caller, &request, name).await;
            assert!(
                matches!(&reply, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest),
                "legacy newWorktree input unexpectedly returned {reply:?}"
            );
            let after = document.snapshot().await.unwrap();
            assert_eq!(after.sequence, before.sequence);
            assert_eq!(after.document, before.document);

            let created = output::<repo::CreateWorktree>(
                &mut owner,
                &repo::CreateWorktreeRequest {
                    name: name.into(),
                    commit: commit.clone(),
                },
            )
            .await;
            assert_eq!(created.registration, FilePath::Utf8(name.into()));
            let repo::LinkedCheckout::Ready {
                path: FilePath::Utf8(path),
            } = created.checkout
            else {
                panic!("named managed checkout is not ready");
            };
            let checkout = Path::new(&path);
            assert_eq!(checkout.file_name().unwrap(), name);
            assert_eq!(
                fs::read(checkout.join("baseline.txt")).unwrap(),
                b"baseline\n"
            );
            let snapshot = document.snapshot().await.unwrap();
            let (worktree, _) = snapshot
                .document
                .worktrees
                .iter()
                .find(|(_, record)| record.path == path)
                .expect("published worktree");
            let started = output::<api::StartAgent>(
                &mut caller,
                &api::AgentStartRequest {
                    worktree_id: Some(worktree.clone()),
                    ..request
                },
            )
            .await;
            assert_eq!(started.agent_id, provider);
            let projected = document.snapshot().await.unwrap();
            assert_eq!(
                projected.document.panels[&started.panel_id]
                    .worktree
                    .as_ref(),
                Some(worktree)
            );
            let expected = format!("{path}\n{prompt}\n");
            let launched = checkout.join("agent-receipt");
            timeout(Duration::from_secs(10), async {
                loop {
                    if let Ok(actual) = fs::read_to_string(&launched) {
                        assert_eq!(actual, expected);
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the linked native agent did not record its checkout and prompt");
        }
        assert!(!workspace.join("agent-receipt").exists());
        drop((caller, document, owner));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

async fn output<M: RpcMethod>(peer: &mut ScreenPeer, request: &M::Params) -> M::Output {
    let reply = caller_terminal::<M>(peer, request).await;
    let Reply::Ok(value) = reply else {
        panic!("{} rejected private request: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

async fn start_with_legacy_new_worktree(
    peer: &mut ScreenPeer,
    request: &api::AgentStartRequest,
    name: &str,
) -> Reply {
    peer.next += 1;
    let mut message = api::StartAgent::request(peer.next, request).unwrap();
    let Message::Request { ref mut params, .. } = message else {
        unreachable!()
    };
    params["newWorktree"] = serde_json::json!(name);
    peer.write.enqueue(&Frame::Control(message)).unwrap();
    peer.write.flush().await.unwrap();
    peer.receive(peer.next).await
}
