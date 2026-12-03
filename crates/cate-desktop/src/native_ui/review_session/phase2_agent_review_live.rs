use super::*;

fn fixture_git_status(paths: &WorkspacePaths) -> Vec<u8> {
    let output = Command::new("/usr/bin/git")
        .current_dir(paths.workspace())
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["status", "--porcelain=v1", "-z"])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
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

    let mut client = open(&paths, "agent-live-review", 102, false).await;
    let mut review = ReviewSessions::default();
    settle_review(&mut review, &mut client, &panel, |screen| {
        screen
            .sources
            .iter()
            .any(|source| source.id.panel.as_str() == "empty")
    })
    .await;
    eprintln!("Review loaded the live fixture source");
    let source = review
        .screen()
        .panel(&panel)
        .unwrap()
        .sources
        .iter()
        .find(|source| source.id.panel.as_str() == "empty")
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
    eprintln!("Review settled the empty source before the hook");
    let before = fixture_git_status(&paths);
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
    assert_eq!(fixture_git_status(&paths), before);
    review.reconcile(Some(&mut client), &[], true);
    assert!(review.screen().panel(&panel).is_none());
    client.stop();
    stop_engine(runtime).await;
}
