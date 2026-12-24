use super::*;

#[tokio::test]
async fn recorded_review_mounts_lazily_and_keeps_source_identity_while_filters_load() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("review-view-recorded").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "review-view-recorded", 108, false).await;
    let mut review = ReviewSessions::default();
    let mounted = std::slice::from_ref(&panel);

    review.reconcile(Some(&mut client), mounted, true);
    let opening = review.screen().panel(&panel).unwrap();
    assert!(opening.loading);
    assert!(opening.page.is_none());
    assert!(opening.open.is_empty());
    assert!(opening.source.is_none());
    settle_review(&mut review, &mut client, &panel, |screen| {
        populated(screen)
            && screen
                .sources
                .iter()
                .any(|row| row.id.panel.as_str() == "empty")
    })
    .await;
    let initial = review.screen().panel(&panel).unwrap();
    assert!(initial.open.is_empty());
    assert!(!initial.loading);
    let empty_source = initial
        .sources
        .iter()
        .find(|row| row.id.panel.as_str() == "empty")
        .unwrap()
        .id
        .clone();
    let record = initial
        .page
        .as_ref()
        .unwrap()
        .records
        .iter()
        .find(|record| !record.files.is_empty())
        .unwrap();
    // A provider label can only come from a recorded contribution. The live
    // shell is still selectable as a terminal source, even with no edits.
    let records = &initial.page.as_ref().unwrap().records;
    let contributors = records
        .iter()
        .map(|record| (record.source.panel.as_str(), record.provider.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        contributors,
        [
            ("one", cate_model::AgentProvider::Codex.into()),
            ("two", cate_model::AgentProvider::Codex.into()),
        ]
        .into()
    );
    let captured_source = record.source.clone();
    assert_ne!(captured_source, empty_source);
    assert!(initial.sources.iter().any(|row| row.id == captured_source));
    let file = EditDiffRequest {
        record: record.id,
        path: record.files[0].changed.path.clone(),
        page: 0,
    };
    assert!(client.agent_review().take_request().is_none());

    review.act(&mut client, &panel, ReviewAction::File(file.clone()));
    let opening_diff = review.screen().panel(&panel).unwrap();
    assert!(opening_diff.loading);
    assert!(opening_diff.open_file(&file).unwrap().diff.is_none());
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .open_file(&file)
            .is_some_and(|open| open.diff.is_some())
    })
    .await;
    let expanded = review
        .screen()
        .panel(&panel)
        .unwrap()
        .open_file(&file)
        .unwrap()
        .clone();
    assert_eq!(expanded.page, 0);
    assert_eq!(expanded.record.source, captured_source);
    review.act(&mut client, &panel, ReviewAction::File(file.clone()));
    assert!(review.screen().panel(&panel).unwrap().open.is_empty());

    review.act(&mut client, &panel, ReviewAction::Refresh);
    settle_review(&mut review, &mut client, &panel, populated).await;
    assert!(review.screen().panel(&panel).unwrap().open.is_empty());

    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(empty_source.clone())),
    );
    let filtering = review.screen().panel(&panel).unwrap();
    assert_eq!(filtering.source.as_ref(), Some(&empty_source));
    assert!(filtering.loading);
    assert!(filtering.page.is_none());
    assert!(filtering.open.is_empty());
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| page.records.is_empty())
    })
    .await;
    let empty = review.screen().panel(&panel).unwrap();
    assert_eq!(empty.source.as_ref(), Some(&empty_source));
    assert!(!empty.loading);
    assert!(empty.error.is_none());
    assert!(empty.sources.iter().any(|row| row.id == captured_source));

    let mut stale_source = captured_source.clone();
    stale_source.generation += 1;
    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(stale_source)),
    );
    let unchanged = review.screen().panel(&panel).unwrap();
    assert_eq!(unchanged.source.as_ref(), Some(&empty_source));
    assert!(!unchanged.loading);
    assert!(client.agent_review().take_request().is_none());

    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(captured_source.clone())),
    );
    use cate_protocol::{
        Message, Reply, RpcError, RpcErrorCode, RpcMethod, agent_rpc::EditHistory,
    };
    let Some(Message::Request { id, method, params }) = client.agent_review().take_request() else {
        panic!("the selected source must start an exact history read");
    };
    assert_eq!(method, EditHistory::SPEC.name);
    let history = EditHistory::decode_params(params).unwrap();
    assert_eq!(history.source.as_ref(), Some(&captured_source.panel));
    assert!(review.screen().panel(&panel).unwrap().loading);
    // Deliver a rejected history request at the production client receipt
    // boundary, then let an explicit retry reach the real fixture runtime.
    client.agent_review().receive(
        id,
        Reply::Error(RpcError {
            code: RpcErrorCode::Internal,
            message: "fixture source history failed".into(),
        }),
    );
    review.reconcile(Some(&mut client), mounted, true);
    let failed = review.screen().panel(&panel).unwrap();
    assert_eq!(failed.source.as_ref(), Some(&captured_source));
    assert!(!failed.loading);
    assert!(failed.page.is_none() && failed.open.is_empty());
    assert_eq!(
        failed.error,
        Some("Could not load the recorded agent edits.")
    );

    review.act(&mut client, &panel, ReviewAction::Refresh);
    let retrying = review.screen().panel(&panel).unwrap();
    assert!(retrying.loading);
    assert!(retrying.error.is_none());
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen.page.as_ref().is_some_and(|page| {
            !page.records.is_empty()
                && page
                    .records
                    .iter()
                    .all(|record| record.source == captured_source)
        })
    })
    .await;
    let filtered = review.screen().panel(&panel).unwrap();
    assert!(filtered.open.is_empty());
    assert!(filtered.sources.iter().any(|row| row.id == empty_source));
    client.stop();
    stop_engine(runtime).await;
}

#[tokio::test]
#[ignore = "gap: review-history-offers-unrecorded-source"]
async fn empty_recorded_history_does_not_offer_an_unrecorded_terminal_as_a_history_source() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "review-empty-source", 109, true).await;
    let review_panel = PanelId::new("review-empty-history").unwrap();
    let terminal = PanelId::new("empty-terminal").unwrap();
    let stack = DockId::new("main-stack").unwrap();
    let panel = |kind, title: &str| Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    client
        .submit(Batch {
            operations: vec![
                Operation::CreatePanel {
                    id: review_panel.clone(),
                    panel: panel(PanelKind::Review, "Agent changes"),
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: stack.clone(),
                    },
                },
                Operation::CreatePanel {
                    id: terminal.clone(),
                    panel: panel(PanelKind::Terminal, "Shell"),
                    target: PlacementTarget::Tab { stack, index: 1 },
                },
            ],
            discard: Default::default(),
        })
        .unwrap();
    observe_sequence(&mut client, 1).await;

    let mut review = ReviewSessions::default();
    timeout(WAIT, async {
        loop {
            review.reconcile(Some(&mut client), std::slice::from_ref(&review_panel), true);
            let known_terminal =
                client
                    .session()
                    .terminal_sessions()
                    .catalog()
                    .is_some_and(|catalog| {
                        catalog
                            .sessions
                            .iter()
                            .any(|session| session.id.panel == terminal)
                    });
            let screen = review.screen().panel(&review_panel).unwrap();
            assert!(screen.error.is_none());
            if known_terminal && !screen.loading && screen.page.is_some() {
                break;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("both terminal catalog and empty edit history must be confirmed");
    let screen = review.screen().panel(&review_panel).unwrap();
    assert!(screen.source.is_none());
    assert!(screen.page.as_ref().unwrap().records.is_empty());
    let offered = screen
        .sources
        .iter()
        .any(|source| source.id.panel == terminal);
    client.stop();
    stop_engine(runtime).await;
    assert!(
        !offered,
        "the native Review source toolbar offers Shell despite empty recorded history"
    );
}
