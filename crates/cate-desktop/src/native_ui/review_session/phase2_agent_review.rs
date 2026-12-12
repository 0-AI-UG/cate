#[path = "phase2_agent_review_live.rs"]
mod phase2_agent_review_live;

#[path = "phase2_review_view.rs"]
mod phase2_review_view;

use super::*;

async fn seed_review(fixture: &TestRun, paths: &WorkspacePaths, panel: &PanelId) {
    let runtime = start_engine(fixture, paths).await;
    let mut client = open(paths, "agent-review-seed", 98, true).await;
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Review,
                    title: "Agent changes".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main-stack").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    observe_sequence(&mut client, 1).await;
    client.stop();
    stop_engine(runtime).await;

    let history_seed = std::env::var_os("CATE_TEST_REVIEW_HISTORY_SEED")
        .expect("inject the agent-edit fixture test binary");
    let seeded = Command::new(history_seed)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", fixture.root())
        .args([
            "--ignored",
            "--exact",
            "agent_edit_history::seed_native_desktop_review_history",
        ])
        .current_dir(fixture.root())
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "isolated Review fixture failed: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );
}

fn scope(
    source: Option<cate_protocol::terminal_rpc::SessionId>,
) -> cate_protocol::agent_rpc::ReviewPromptRequest {
    cate_protocol::agent_rpc::ReviewPromptRequest {
        checkout: None,
        source,
    }
}

fn populated(screen: &ReviewScreen) -> bool {
    screen
        .page
        .as_ref()
        .is_some_and(|page| page.records.len() == 2)
}

#[tokio::test]
async fn desktop_review_reads_cold_and_warm_recorded_history_without_git() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-review-history").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    fs::rename(
        paths.workspace().join(".git"),
        fixture.root().join("parked-git"),
    )
    .unwrap();
    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "agent-review-without-git", 99, false).await;
    let mut review = ReviewSessions::default();
    settle_review(&mut review, &mut client, &panel, populated).await;
    let cold = review.screen().panel(&panel).unwrap().page.clone().unwrap();
    assert!(
        cold.records
            .iter()
            .all(|record| record.matching_commit.is_none())
    );
    assert!(
        cold.records
            .iter()
            .flat_map(|record| &record.files)
            .any(|file| {
                file.changed.path == cate_protocol::file_rpc::FilePath::Utf8("new.txt".into())
            })
    );
    review.observe(&mut client);
    let observed_early = timeout(Duration::from_millis(250), async {
        loop {
            client.step().await.unwrap();
            review.reconcile(Some(&mut client), std::slice::from_ref(&panel), true);
            let warm = review.screen().panel(&panel).unwrap();
            if warm.page.as_ref() != Some(&cold) || warm.loading {
                return;
            }
        }
    })
    .await;
    assert!(
        observed_early.is_err(),
        "waiting for fresh attribution displaced cached Review history"
    );
    assert!(!paths.workspace().join(".git").exists());
    // "Review with…" covers every record, or exactly the chosen source.
    let all = client.agent_review_prompt(&scope(None)).await.unwrap();
    let source = cold.records[0].source.clone();
    let scoped = client
        .agent_review_prompt(&scope(Some(source)))
        .await
        .unwrap();
    for (index, record) in cold.records.iter().enumerate() {
        let heading = format!("Record {} · codex: ", record.id);
        assert!(all.contains(&heading), "{all}");
        assert_eq!(scoped.contains(&heading), index == 0, "{scoped}");
    }
    client.stop();
    stop_engine(runtime).await;
}

#[tokio::test]
#[ignore = "gap: review-retarget-clears-local-expanded-file"]
async fn retargeting_review_to_its_recorded_source_preserves_the_expanded_file() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-review-retarget").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "agent-review-retarget", 100, false).await;
    let mut review = ReviewSessions::default();
    settle_review(&mut review, &mut client, &panel, populated).await;
    let screen = review.screen().panel(&panel).unwrap();
    let record = &screen.page.as_ref().unwrap().records[0];
    let source = record.source.clone();
    let file = EditDiffRequest {
        record: record.id,
        path: record.files[0].changed.path.clone(),
    };
    review.act(&mut client, &panel, ReviewAction::File(file.clone()));
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .open_file(&file)
            .is_some_and(|open| open.diff.is_some())
    })
    .await;
    let before = review
        .screen()
        .panel(&panel)
        .unwrap()
        .open_file(&file)
        .unwrap()
        .diff
        .clone();
    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(source.clone())),
    );
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| page.records.len() == 1)
    })
    .await;
    let after = review.screen().panel(&panel).unwrap();
    assert_eq!(after.source.as_ref(), Some(&source));
    assert_eq!(after.page.as_ref().unwrap().records[0].id, file.record);
    let expanded = after.open_file(&file).and_then(|open| open.diff.clone());
    client.stop();
    stop_engine(runtime).await;
    assert_eq!(
        expanded, before,
        "retargeting Review to the current file's actual source discarded the local expanded diff"
    );
}

#[tokio::test]
async fn retargeting_review_uses_the_selected_terminals_linked_checkout() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-worktree-review").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "agent-worktree-review", 101, false).await;
    let source_panel = PanelId::new("empty").unwrap();
    let worktree = cate_model::WorktreeId::new("review-pr").unwrap();
    let before = client.session().core().projection().unwrap().confirmed();
    assert!(before.document.panels[&panel].worktree.is_none());
    assert_eq!(
        fs::canonicalize(&before.document.worktrees[&worktree].path).unwrap(),
        fs::canonicalize(paths.workspace().join("review-pr")).unwrap()
    );
    let next = before.sequence + 1;
    client
        .submit(Batch {
            operations: vec![Operation::SetPanelWorktree {
                id: source_panel.clone(),
                worktree: Some(worktree.clone()),
            }],
            discard: Default::default(),
        })
        .unwrap();
    observe_sequence(&mut client, next).await;
    let mut review = ReviewSessions::default();
    settle_review(&mut review, &mut client, &panel, populated).await;
    let sources = &review.screen().panel(&panel).unwrap().sources;
    assert!(sources.iter().all(|row| row.id.panel != source_panel));
    let source = client
        .session()
        .terminal_sessions()
        .catalog()
        .unwrap()
        .sessions
        .iter()
        .find(|session| session.id.panel == source_panel)
        .unwrap()
        .id
        .clone();
    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(source.clone())),
    );
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| page.records.is_empty())
    })
    .await;
    assert_eq!(
        review.screen().panel(&panel).unwrap().source.as_ref(),
        Some(&source)
    );
    let after = client.session().core().projection().unwrap().confirmed();
    assert_eq!(
        after.document.panels[&source_panel].worktree.as_ref(),
        Some(&worktree)
    );
    let observed = after.document.panels[&panel].worktree.clone();
    client.stop();
    stop_engine(runtime).await;
    assert_eq!(
        observed,
        Some(worktree),
        "the existing Review selected the linked terminal but kept its old checkout"
    );
}

#[tokio::test]
#[ignore = "gap: native-review-source-not-restored-after-relaunch"]
async fn relaunched_desktop_review_preserves_the_original_agent_session_filter() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-review-relaunch").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    fs::write(
        paths.workspace().join("unreported.ts"),
        b"unreported workspace edit\n",
    )
    .unwrap();

    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "review-agent-client", 106, false).await;
    let mut review = ReviewSessions::default();
    settle_review(&mut review, &mut client, &panel, populated).await;
    let screen = review.screen().panel(&panel).unwrap();
    let original = screen.page.as_ref().unwrap();
    let selected = original.records[0].clone();
    let other = original.records[1].clone();
    assert_eq!(selected.provider, cate_model::AgentProvider::Codex.into());
    assert_eq!(other.provider, selected.provider);
    assert_ne!(selected.source, other.source);
    assert!(
        original
            .records
            .iter()
            .flat_map(|record| &record.files)
            .all(|file| {
                file.changed.path != cate_protocol::file_rpc::FilePath::Utf8("unreported.ts".into())
            })
    );
    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(selected.source.clone())),
    );
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| page.records == [selected.clone()])
    })
    .await;
    assert_eq!(
        review.screen().panel(&panel).unwrap().source.as_ref(),
        Some(&selected.source)
    );
    client.stop();
    stop_engine(runtime).await;

    let restarted = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "review-agent-client", 106, false).await;
    let mut review = ReviewSessions::default();
    let document = &client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document;
    assert_eq!(document.panels[&panel].kind, PanelKind::Review);
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| !page.records.is_empty())
    })
    .await;
    let relaunched = review.screen().panel(&panel).unwrap();
    let source = relaunched.source.clone();
    let visible_ids: Vec<_> = relaunched
        .page
        .as_ref()
        .unwrap()
        .records
        .iter()
        .map(|record| record.id)
        .collect();
    client.stop();
    stop_engine(restarted).await;

    assert_eq!(
        (source, visible_ids),
        (Some(selected.source), vec![selected.id]),
        "native Review relaunched the same panel and durable history, but did not restore its terminal source filter"
    );
}
