use super::*;

#[tokio::test]
#[ignore = "gap: repository-initial-working-view-omits-commit-composer"]
async fn initial_repository_view_loads_combined_changes_and_the_commit_composer() {
    let view = inspect_partially_staged_repository(false).await;
    assert!(
        view.combined.is_some() && view.commit.is_some(),
        "initial Source Control opened {:?} (combined changes: {}, commit composer: {})",
        view.comparison,
        view.combined.is_some(),
        view.commit.is_some(),
    );
}

#[tokio::test]
async fn combined_repository_keeps_the_commit_draft_while_loading_a_partially_staged_file() {
    let view = inspect_partially_staged_repository(true).await;
    assert_eq!(view.commit.as_ref().unwrap().draft, "main draft");
    let path = FilePath::Utf8("partial.ts".into());
    let Some(ExpandedRepositoryFile::Combined(diff)) = view.expanded.get(&path) else {
        panic!("the selected partially staged file did not expand");
    };
    assert_eq!(
        diff.staged.as_ref().and_then(diff_text),
        Some(("baseline\n", "staged edit\n"))
    );
    assert_eq!(
        diff.working.as_ref().and_then(diff_text),
        Some(("staged edit\n", "working edit\n"))
    );
}

async fn inspect_partially_staged_repository(combined: bool) -> Arc<RepositorySnapshot> {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let file = project.join("partial.ts");
            fs::write(&file, b"baseline\n").unwrap();
            git(&project, &["init", "-b", "fixture"]);
            git(&project, &["add", "--", "partial.ts"]);
            git(
                &project,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "Repository fixture",
                ],
            );
            fs::write(&file, b"staged edit\n").unwrap();
            git(&project, &["add", "--", "partial.ts"]);
            fs::write(&file, b"working edit\n").unwrap();

            let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
            let mut connection = trusted_repository_connection(&device, &project).await;
            let client = connection.client_mut().unwrap();
            let mut repository = RepositorySession::default();
            repository.reconcile(Some(client));
            repository.open();
            if combined {
                repository.act(RepositoryAction::CompareCombined);
                repository.reconcile(Some(client));
                repository.act(RepositoryAction::CommitDraft {
                    checkout: None,
                    value: "main draft".into(),
                });
            }
            repository.step(client).await;
            let RepositoryScreen::Open(view) = repository.screen() else {
                panic!("Repository did not open");
            };
            assert!(view.error.is_none(), "Repository error: {:?}", view.error);
            assert!(view.inventory_ready);
            assert!(view.expanded.is_empty());
            let path = FilePath::Utf8("partial.ts".into());
            assert!(view.files.iter().any(|change| change.path == path));
            if combined {
                let row = view.combined.as_ref().unwrap().rows[&path].clone();
                assert!(row.action(IndexEdit::Stage).is_some());
                assert!(row.action(IndexEdit::Unstage).is_some());
                repository.act(RepositoryAction::SelectCombined {
                    checkout: None,
                    key: path,
                    row,
                });
                repository.step(client).await;
            }
            let RepositoryScreen::Open(view) = repository.screen() else {
                panic!("Repository closed while loading Changes");
            };
            let view = Arc::clone(view);
            drop(connection);
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
            view
        }),
    )
    .await
    .expect("the private Source Control fixture exceeded its deadline")
}
