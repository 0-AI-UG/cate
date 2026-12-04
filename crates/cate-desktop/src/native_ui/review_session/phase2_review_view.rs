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
    let captured_source = record.source.clone();
    assert_ne!(captured_source, empty_source);
    assert!(initial.sources.iter().any(|row| row.id == captured_source));
    let file = EditDiffRequest {
        record: record.id,
        path: record.files[0].changed.path.clone(),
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

    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(captured_source.clone())),
    );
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
