use super::*;

async fn update_source_panel(
    document: &DocumentHandle,
    counter: u64,
    operation: Operation,
    discard: Option<PanelId>,
) {
    let current = document.snapshot().await.unwrap();
    document
        .apply(DocumentMutation {
            epoch: current.epoch.clone(),
            base_sequence: current.sequence,
            key: OperationKey {
                client: ClientId::new("review-source-title-fixture").unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![operation],
                discard: discard
                    .into_iter()
                    .map(|id| (id, cate_model::Discard::Anything))
                    .collect(),
            },
        })
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "gap: review-closed-source-titles"]
async fn review_conditional_history_observes_source_title_renames() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let pi_home = root.join("pi-data");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join("a.txt"), b"old\n").unwrap();
        commit_all(&workspace, &["*pi-*"]);
        let transcript = pi_home.join("sessions/project/date_pi-session.jsonl");
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        fs::write(
            transcript,
            format!(
                "{}\n",
                serde_json::json!({"type":"session", "version":3, "id":"pi-session", "cwd":workspace})
            ),
        )
        .unwrap();
        let executable = root.join(AgentProvider::Pi.definition().executable);
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact pi_edit::pi_edit_step_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home.clone()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        drop(trust);
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Pi,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("PI_CODING_AGENT_DIR".into(), pi_home.to_str().unwrap().into()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let panel_id = PanelId::new("review-source").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &panel_id, 1, None).await;
        let original_title = "Original review source";
        update_source_panel(
            &document,
            1,
            Operation::SetTitle { id: panel_id.clone(), title: original_title.into() },
            None,
        )
        .await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Pi).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let request = agent::EditHistoryRequest {
            checkout: None,
            source: Some(target.session.panel.clone()),
            before: None,
            limit: 1,
        };
        fs::write(workspace.join("run-successful-pi-edit"), b"").unwrap();
        wait_for_file(&workspace.join("pi-tool-2-replied")).await;
        let first = peer.request::<agent::EditHistory>(&request).await;
        assert_eq!(first.records.len(), 1);
        assert_eq!(first.records[0].source, target.session);
        assert_eq!(document.snapshot().await.unwrap().document.panels[&panel_id].title, original_title);

        let latest_title = "Fix checkout races";
        let (renamed, rename_observed) = {
            let (read, write) = owner_peer(&config).await;
            let mut observer = ActivityPeer { read, write, next_request: 1 };
            let poll_request = agent::EditHistoryPoll { page: request.clone(), after: first.cursor.clone() };
            let observation = observer.request::<agent::PollEditHistory>(&poll_request);
            tokio::pin!(observation);
            assert!(timeout(Duration::from_millis(100), &mut observation).await.is_err());

            update_source_panel(
                &document,
                2,
                Operation::SetTitle { id: panel_id.clone(), title: latest_title.into() },
                None,
            )
            .await;
            assert_eq!(document.snapshot().await.unwrap().document.panels[&panel_id].title, latest_title);
            let renamed = peer.request::<agent::EditHistory>(&request).await;
            let rename_observed = timeout(Duration::from_millis(500), &mut observation).await;
            (renamed, rename_observed)
        };

        fs::write(workspace.join("retire-pi-edit-fixture"), b"").unwrap();
        update_source_panel(
            &document,
            3,
            Operation::RemovePanel { id: panel_id.clone() },
            Some(panel_id.clone()),
        )
        .await;
        assert!(!document.snapshot().await.unwrap().document.panels.contains_key(&panel_id));
        drop(document);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (read, write) = owner_peer(&config).await;
        let mut reopened = ActivityPeer { read, write, next_request: 1 };
        let reloaded = reopened.request::<agent::EditHistory>(&request).await;
        assert_ne!(reloaded.cursor.epoch, first.cursor.epoch);
        assert_eq!(reloaded.records.len(), 1);
        assert_eq!(reloaded.records[0].source, first.records[0].source);
        drop(reopened);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(
            renamed.cursor.revision > first.cursor.revision,
            "committed source rename to {latest_title:?} left edit history revision at {}",
            first.cursor.revision
        );
        let observed = rename_observed.expect("the conditional edit history read missed the source rename");
        assert_eq!(observed, renamed);
        // Check the public history response so capture-time storage alone cannot
        // pass the title contract.
        for (page, title) in [(&first, original_title), (&renamed, latest_title), (&reloaded, latest_title)] {
            let response = serde_json::to_string(page).unwrap();
            let expected = serde_json::to_string(title).unwrap();
            assert!(response.contains(&expected), "history omitted source title {title:?}: {response}");
        }
    })
    .await
    .expect("disposable Review history title fixture did not finish");
}
