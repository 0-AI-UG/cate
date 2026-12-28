use super::*;
use cate_protocol::file_rpc::FilePath;

#[tokio::test]
async fn generated_opencode_plugin_links_a_completed_child_edit_to_the_parent_panel() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join("parent.txt"), b"old").unwrap();
        fs::write(workspace.join("child.txt"), b"before").unwrap();
        fs::write(workspace.join("patched.txt"), b"before\n").unwrap();
        commit_all(&workspace, &["opencode-*", ".opencode/"]);
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI"));
        let node = PathBuf::from(std::env::var_os("CATE_TEST_NODE").expect("inject the Node executable"));
        assert!(node.is_absolute() && node.is_file());
        let database = root.join("opencode.db");
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, parent_id TEXT, time_created INTEGER, title TEXT);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO session VALUES ('ses_parent123', ?1, NULL, 100, 'Parent'),
             ('ses_child123', ?1, 'ses_parent123', 101, 'Child')",
            [workspace.to_str().unwrap()],
        )
        .unwrap();
        drop(db);
        let fixture_source = root.join("opencode-events.mjs");
        fs::write(&fixture_source, include_str!("opencode_child.mjs")).unwrap();
        let executable = root.join(AgentProvider::OpenCode.definition().executable);
        fs::write(
            &executable,
            b"#!/bin/sh\n\"$CATE_TEST_NODE\" \"$CATE_TEST_SCRIPT\" > opencode-fixture-output 2>&1 || exit 1\nexec /bin/cat\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec![] }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            })
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::OpenCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("OPENCODE_DB".into(), database.to_str().unwrap().into()),
                        ("CATE_TEST_NODE".into(), node.to_str().unwrap().into()),
                        ("CATE_TEST_SCRIPT".into(), fixture_source.to_str().unwrap().into()),
                    ]),
                    hook_bridge: Some(cli),
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let panel_id = PanelId::new("opencode-child-fixture").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &panel_id, AgentProvider::OpenCode).await;
        let request = agent::EditHistoryRequest {
            checkout: None,
            source: Some(target.session.panel.clone()),
            before: None,
            limit: 8,
        };
        wait_for_file(&workspace.join("opencode-call-failed")).await;
        let early = peer.call::<agent::EditHistory>(&request).await;
        let failed = FilePath::Utf8("failed.txt".into());
        let mut files = early.records.iter().flat_map(|record| &record.files);
        assert!(files.any(|file| file.changed.path == failed), "a failed call of the sub-agent left its edit to a later one: {early:?}");
        fs::write(workspace.join("opencode-go-on"), b"").unwrap();
        timeout(Duration::from_secs(5), async {
            while !workspace.join("opencode-plugin-finished").is_file() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("generated plugin fixture did not finish: {}", fs::read_to_string(workspace.join("opencode-fixture-output")).unwrap_or_default()));
        assert_eq!(fs::read(workspace.join("child.txt")).unwrap(), b"after");
        let history = peer
            .call::<agent::EditHistory>(&request)
            .await;
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        feed.apply(peer.call::<agent::PollConversation>(&feed.request()).await).unwrap();
        let steps = &feed.snapshot().unwrap().steps;
        assert!(steps.iter().any(|step| step.subject.as_deref() == Some("parent.txt")));
        // As Electron, the sub-agent's calls are in its own chat alone.
        assert!(steps.iter().all(|step| step.tool != "Bash" && step.subject.as_deref() != Some("child.txt")));
        let child = peer
            .call::<agent::SubagentConversation>(&agent::SubagentConversationRequest {
                terminal: target.clone(),
                id: "ses_child123".into(),
            })
            .await;
        drop(trust);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(child.steps.iter().any(|step| step.subject.as_deref() == Some("child.txt")));

        // What the sub-agent writes belongs to the turn that started it, and
        // OpenCode does not tell when a tool starts.
        for record in &history.records {
            assert_eq!((&record.source, record.conversation.as_str()), (&target.session, "ses_parent123"));
            assert_eq!(record.tool, None);
        }
        let mut changes: Vec<_> = history.records.iter()
            .flat_map(|record| &record.files)
            .map(|file| (file.changed.path.clone(), file.coverage, file.ambiguous, file.additions, file.deletions))
            .collect();
        changes.sort_by_key(|change| format!("{:?}", change.0));
        let row = |path: &str, deletions| (FilePath::Utf8(path.into()), agent::EditCoverage::Patch, false, Some(1), Some(deletions));
        assert_eq!(changes, [
            row("child.txt", 1), row("failed.txt", 0), row("long.txt", 0), row("parent.txt", 1), row("patched.txt", 1), row("written.txt", 0),
        ]);
    })
    .await
    .expect("disposable OpenCode child-edit fixture did not finish");
}
