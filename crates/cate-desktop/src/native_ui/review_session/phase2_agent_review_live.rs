use super::*;

fn fixture_git(paths: &WorkspacePaths, arguments: &[&str]) -> Vec<u8> {
    let output = Command::new("/usr/bin/git")
        .current_dir(paths.workspace())
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=cate-fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fixture git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

async fn start_live_review_source(fixture: &TestRun, paths: &WorkspacePaths) -> FixtureProcess {
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a compatible fixture engine");
    let mut runtime = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .arg("--agent-profiles")
            .arg(fixture.root().join("review-agent-profiles.json"))
            .current_dir(fixture.root()),
    )
    .unwrap();
    let ready = runtime.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    let history_seed = std::env::var_os("CATE_TEST_REVIEW_HISTORY_SEED").unwrap();
    let started = Command::new(history_seed)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", fixture.root())
        .args([
            "--ignored",
            "--exact",
            "agent_edit_history::start_native_desktop_review_source",
        ])
        .current_dir(fixture.root())
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "live Review fixture did not start: {}",
        String::from_utf8_lossy(&started.stderr)
    );

    runtime
}

async fn select_live_review_source(
    review: &mut ReviewSessions,
    client: &mut LocalReconnectSession,
    panel: &PanelId,
) -> cate_protocol::terminal_rpc::SessionId {
    settle_review(review, client, panel, |screen| {
        screen
            .sources
            .iter()
            .any(|source| source.id.panel.as_str() == "empty")
    })
    .await;
    eprintln!("Review loaded the live fixture source");
    let source = review
        .screen()
        .panel(panel)
        .unwrap()
        .sources
        .iter()
        .find(|source| source.id.panel.as_str() == "empty")
        .unwrap()
        .id
        .clone();
    review.act(client, panel, ReviewAction::Source(Some(source.clone())));
    settle_review(review, client, panel, |screen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| page.records.is_empty())
    })
    .await;
    eprintln!("Review settled the empty source before the hook");
    source
}

#[tokio::test]
async fn desktop_review_updates_from_an_agent_hook_while_git_status_stays_identical() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-live-review").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    use std::io::Write;
    let mut excludes = fs::OpenOptions::new()
        .append(true)
        .open(paths.workspace().join(".git/info/exclude"))
        .unwrap();
    excludes
        .write_all(b"\n/live-review.txt\n/request-live-review\n")
        .unwrap();
    drop(excludes);

    let runtime = start_live_review_source(&fixture, &paths).await;

    let mut client = open(&paths, "agent-live-review", 102, false).await;
    let mut review = ReviewSessions::default();
    let source = select_live_review_source(&mut review, &mut client, &panel).await;
    let before = fixture_git(&paths, &["status", "--porcelain=v1", "-z"]);
    let initial_revision = review
        .screen()
        .panel(&panel)
        .unwrap()
        .page
        .as_ref()
        .unwrap()
        .cursor
        .revision;
    fs::write(paths.workspace().join("request-live-review"), b"").unwrap();
    let observed = timeout(WAIT, async {
        loop {
            review.reconcile(Some(&mut client), std::slice::from_ref(&panel), true);
            let screen = review.screen().panel(&panel).unwrap();
            assert!(screen.error.is_none());
            if screen
                .page
                .as_ref()
                .is_some_and(|page| !page.records.is_empty())
            {
                return;
            }
            review.observe(&mut client);
            client.step().await.unwrap();
        }
    })
    .await;
    assert!(
        observed.is_ok(),
        "live Review did not receive the hook after the fixture write (file present: {})",
        paths.workspace().join("live-review.txt").is_file()
    );
    let after = review
        .screen()
        .panel(&panel)
        .unwrap()
        .page
        .as_ref()
        .unwrap();
    assert_eq!(after.cursor.revision, initial_revision + 1);
    assert_eq!(after.records.len(), 1);
    assert_eq!(after.records[0].source, source);
    assert_eq!(
        after.records[0].files[0].changed.path,
        cate_protocol::file_rpc::FilePath::Utf8("live-review.txt".into())
    );
    assert_eq!(
        fixture_git(&paths, &["status", "--porcelain=v1", "-z"]),
        before
    );
    let passive = [
        ("passive-editor", PanelKind::Editor),
        ("passive-browser", PanelKind::Browser),
        ("passive-canvas", PanelKind::Canvas),
        ("passive-surface", PanelKind::Surface),
        ("shell-without-agent", PanelKind::Terminal),
    ];
    let stack = DockId::new("main-stack").unwrap();
    let next = client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .sequence
        + 1;
    client
        .submit(Batch {
            operations: passive
                .iter()
                .enumerate()
                .map(|(index, (id, kind))| Operation::CreatePanel {
                    id: PanelId::new(*id).unwrap(),
                    panel: Panel {
                        kind: *kind,
                        title: (*id).into(),
                        canvas: (*kind == PanelKind::Canvas)
                            .then(|| cate_model::CanvasId::new("passive-canvas-content").unwrap()),
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Tab {
                        stack: stack.clone(),
                        index: index + 2,
                    },
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
    observe_sequence(&mut client, next).await;
    client.watch_agent_notifications(true);
    let activity = timeout(WAIT, async {
        loop {
            if let Some(snapshot) = client.take_agent_notification_snapshot()
                && snapshot
                    .activity
                    .entries
                    .iter()
                    .any(|entry| entry.session == source)
                && snapshot
                    .sessions
                    .sessions
                    .iter()
                    .any(|entry| entry.id.panel.as_str() == "shell-without-agent")
            {
                return snapshot.activity;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the live agent and ordinary shell must be observed together");
    let confirmed = client.session().core().projection().unwrap().confirmed();
    for (id, kind) in passive {
        assert_eq!(
            confirmed.document.panels[&PanelId::new(id).unwrap()].kind,
            kind
        );
        assert!(
            activity
                .entries
                .iter()
                .all(|entry| entry.session.panel.as_str() != id)
        );
    }
    assert!(
        activity
            .entries
            .iter()
            .all(|entry| entry.session.panel != panel)
    );
    let entries: Vec<_> = activity
        .entries
        .iter()
        .filter(|entry| entry.session.panel == source.panel)
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].session, source);
    assert_eq!(entries[0].provider, cate_model::AgentProvider::Codex);

    review.reconcile(Some(&mut client), &[], true);
    assert!(review.screen().panel(&panel).is_none());
    client.stop();
    stop_engine(runtime).await;
}

#[tokio::test]
async fn desktop_review_retains_and_groups_committed_edits_from_a_clean_checkout() {
    use super::super::super::ReviewCommitGroup;
    use std::io::Write;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-clean-review").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    fs::OpenOptions::new().append(true).open(paths.workspace().join(".git/info/exclude")).unwrap()
        .write_all(b"\n/finish-edits\n/linked\n/review-pr\n/new.txt\n/one.txt\n/request-live-review\n/request-next-review\n")
        .unwrap();
    let runtime = start_live_review_source(&fixture, &paths).await;
    let mut client = open(&paths, "agent-clean-review", 103, false).await;
    let mut review = ReviewSessions::default();
    let source = select_live_review_source(&mut review, &mut client, &panel).await;
    fs::write(paths.workspace().join("request-live-review"), b"").unwrap();
    fs::write(paths.workspace().join("request-next-review"), b"").unwrap();
    timeout(WAIT, async {
        loop {
            review.reconcile(Some(&mut client), std::slice::from_ref(&panel), true);
            let screen = review.screen().panel(&panel).unwrap();
            assert!(screen.error.is_none());
            if populated(screen) {
                return;
            }
            review.observe(&mut client);
            client.step().await.unwrap();
        }
    })
    .await
    .expect("both authenticated edits must reach Review before commit");
    let records = review.screen().panel(&panel).unwrap().page.clone().unwrap();
    assert!(
        records
            .records
            .iter()
            .all(|edit| edit.source == source && edit.matching_commit.is_none())
    );

    fixture_git(
        &paths,
        &["add", "--", "live-review.txt", "live-review-next.txt"],
    );
    fixture_git(
        &paths,
        &[
            "commit",
            "-m",
            "Review captured changes",
            "--",
            "live-review.txt",
            "live-review-next.txt",
        ],
    );
    let status = fixture_git(&paths, &["status", "--porcelain=v1", "-z"]);
    assert!(
        status.is_empty(),
        "the fixture checkout is not clean: {:?}",
        String::from_utf8_lossy(&status)
    );
    let head = String::from_utf8(fixture_git(&paths, &["rev-parse", "HEAD"])).unwrap();
    let hash = head.trim();
    timeout(WAIT, async {
        loop {
            review.reconcile(Some(&mut client), std::slice::from_ref(&panel), true);
            let screen = review.screen().panel(&panel).unwrap();
            assert!(screen.error.is_none());
            if screen.page.as_ref().is_some_and(|page| {
                page.records.len() == 2
                    && page.records.iter().all(|edit| {
                        edit.source == source && edit.matching_commit.as_deref() == Some(hash)
                    })
            }) {
                return;
            }
            review.observe(&mut client);
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the clean checkout must still qualify both historical real edits");
    let committed = review.screen().panel(&panel).unwrap().page.clone().unwrap();
    let group = ReviewCommitGroup::for_record(&committed.records[0]).unwrap();
    assert!(
        committed
            .records
            .iter()
            .all(|edit| ReviewCommitGroup::for_record(edit).as_ref() == Some(&group))
    );
    review.act(
        &mut client,
        &panel,
        ReviewAction::ToggleCommit(group.clone()),
    );
    assert!(committed.records.iter().all(|edit| {
        review
            .screen()
            .panel(&panel)
            .unwrap()
            .record_collapsed(edit)
    }));
    review.act(&mut client, &panel, ReviewAction::ToggleCommit(group));
    assert!(committed.records.iter().all(|edit| {
        !review
            .screen()
            .panel(&panel)
            .unwrap()
            .record_collapsed(edit)
    }));
    client.stop();
    stop_engine(runtime).await;

    let reopened = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "agent-clean-review-reopened", 104, false).await;
    let mut review = ReviewSessions::default();
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen.page.as_ref().is_some_and(|page| {
            committed
                .records
                .iter()
                .all(|record| page.records.contains(record))
        })
    })
    .await;
    assert!(fixture_git(&paths, &["status", "--porcelain=v1", "-z"]).is_empty());
    client.stop();
    stop_engine(reopened).await;
}

#[tokio::test]
async fn native_review_loads_an_authenticated_thousand_row_diff_in_bounded_display_pages() {
    use cate_client::ReviewDiffRows;
    use cate_protocol::file_rpc::FilePath;

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let panel = PanelId::new("agent-review-large-diff").unwrap();
    seed_review(&fixture, &paths, &panel).await;
    fs::write(paths.workspace().join("request-large-review-diff"), b"").unwrap();
    let runtime = start_live_review_source(&fixture, &paths).await;
    let mut client = open(&paths, "agent-review-large-diff", 105, false).await;
    let mut review = ReviewSessions::default();
    let path = FilePath::Utf8("live-review.txt".into());
    let record_matches = |record: &&cate_protocol::agent_rpc::RecordedEdit| {
        record.files.iter().any(|file| file.changed.path == path)
    };
    fs::write(paths.workspace().join("request-live-review"), b"").unwrap();
    let id = timeout(WAIT, async {
        loop {
            review.reconcile(Some(&mut client), std::slice::from_ref(&panel), true);
            let screen = review.screen().panel(&panel).unwrap();
            assert!(screen.error.is_none());
            assert!(
                screen.source.is_none(),
                "new Review must show recorded edits by default"
            );
            if let Some(record) = screen
                .page
                .as_ref()
                .and_then(|page| page.records.iter().find(record_matches))
            {
                return record.id;
            }
            review.observe(&mut client);
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the authenticated large edit must appear in an unfiltered Review");
    let file = EditDiffRequest { record: id, path };
    review.act(&mut client, &panel, ReviewAction::File(file.clone()));
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .open_file(&file)
            .and_then(|open| open.diff.as_ref())
            .is_some()
    })
    .await;
    let diff = review
        .screen()
        .panel(&panel)
        .unwrap()
        .open_file(&file)
        .unwrap()
        .diff
        .clone()
        .unwrap();
    assert!(
        serde_json::to_value(diff.as_ref())
            .unwrap()
            .get("patch")
            .is_none()
    );
    let rows = ReviewDiffRows::new(diff.fragment.as_ref().unwrap()).unwrap();
    for from in 0..2 {
        review.act(
            &mut client,
            &panel,
            ReviewAction::Rows {
                diff: diff.clone(),
                from,
                to: from + 1,
            },
        );
    }
    let open = review
        .screen()
        .panel(&panel)
        .unwrap()
        .open_file(&file)
        .unwrap();
    assert_eq!(open.page, 2);
    let shown = rows.page(open.page);
    assert_eq!(
        (shown.page_count, shown.total_rows, shown.rows.len()),
        (5, 1000, 200)
    );
    let first = shown.rows[0].new.unwrap();
    assert_eq!((first.number, first.text), (401, "line 401\n"));
    let other_source = review
        .screen()
        .panel(&panel)
        .unwrap()
        .sources
        .iter()
        .find(|source| source.id.panel.as_str() != "empty")
        .unwrap()
        .id
        .clone();
    review.act(
        &mut client,
        &panel,
        ReviewAction::Source(Some(other_source.clone())),
    );
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen.source.as_ref() == Some(&other_source)
            && screen.page.as_ref().is_some_and(|page| {
                !page.records.is_empty()
                    && page
                        .records
                        .iter()
                        .all(|record| record.source == other_source)
            })
    })
    .await;
    let screen = review.screen().panel(&panel).unwrap();
    assert!(
        !screen
            .page
            .as_ref()
            .unwrap()
            .records
            .iter()
            .any(|record| record.id == id)
    );
    assert!(
        screen
            .sources
            .iter()
            .any(|source| source.id.panel.as_str() == "empty")
    );
    client.stop();
    stop_engine(runtime).await;
}
