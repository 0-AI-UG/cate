use super::*;
use cate_protocol::repository_rpc::BranchInventory;

#[tokio::test]
async fn refreshing_native_branch_choices_fetches_and_replaces_the_observed_inventory() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().canonicalize().unwrap().join("p");
            let upstream = project.join("upstream.git");
            fs::create_dir(&project).unwrap();
            git(&project, &["init", "-b", "fixture"]);
            git(
                &project,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--allow-empty",
                    "--no-gpg-sign",
                    "-m",
                    "Worktree base fixture",
                ],
            );
            let upstream_path = upstream.to_str().unwrap();
            git(&project, &["init", "--bare", upstream_path]);
            git(
                &project,
                &["push", upstream_path, "HEAD:refs/heads/remote-base"],
            );
            git(&project, &["remote", "add", "origin", upstream_path]);
            let tip = String::from_utf8(git(&project, &["rev-parse", "HEAD"])).unwrap();
            let remote_branch = FilePath::Utf8("refs/remotes/origin/remote-base".into());

            let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
            let mut connection = trusted_repository_connection(&device, &project).await;
            let client = connection.client_mut().unwrap();
            let mut repository = RepositorySession::default();
            repository.reconcile(Some(client));
            repository.open();
            repository.act(RepositoryAction::Branches);
            assert_pending_sources(&repository, "initial branch listing");
            repository.step(client).await;
            let observed = branches(&repository);
            assert!(observed.repository_present);
            assert!(
                !observed
                    .branches
                    .iter()
                    .any(|entry| entry.name == remote_branch)
            );
            let head = observed.head.clone();

            repository.act(RepositoryAction::FetchRemote {
                checkout: None,
                inventory: Arc::clone(&observed),
            });
            assert!(matches!(repository.screen(), RepositoryScreen::Open(view)
                if view.branch_mutating && view.branch_error.is_none()));
            let ended = Arc::new(Notify::new());
            repository.drive(client, false, &ended);
            while repository.mutating_repository_file() {
                tokio::select! {
                    () = ended.notified() => {}
                    step = connection.step(device.workspaces().host()) => { step.unwrap(); }
                }
                repository.drive(connection.client_mut().unwrap(), false, &ended);
            }
            let client = connection.client_mut().unwrap();
            assert_pending_sources(&repository, "refresh after Fetch");
            repository.step(client).await;
            let refreshed = branches(&repository);
            assert!(!Arc::ptr_eq(&observed, &refreshed));
            assert_eq!(refreshed.current, observed.current);
            assert_eq!(refreshed.head, head);
            let fetched = refreshed
                .branches
                .iter()
                .find(|entry| entry.name == remote_branch)
                .expect("the native branch inventory must contain the fetched choice");
            assert!(fetched.remote);
            assert_eq!(fetched.commit, tip.trim());
            assert_eq!(
                git(&project, &["rev-parse", "refs/remotes/origin/remote-base"]),
                tip.as_bytes()
            );

            drop(connection);
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
        }),
    )
    .await
    .expect("the private branch refresh fixture exceeded its deadline");
}

fn assert_pending_sources(repository: &RepositorySession, stage: &str) {
    assert!(repository.pending(), "{stage} must be pending");
    let RepositoryScreen::Open(view) = repository.screen() else {
        panic!("Repository closed during {stage}");
    };
    assert_eq!(view.branch_error, None, "{stage} failed");
    assert!(view.sources.is_none(), "{stage} exposed branch sources");
}

fn branches(repository: &RepositorySession) -> Arc<BranchInventory> {
    let RepositoryScreen::Open(view) = repository.screen() else {
        panic!("Repository closed before showing branch choices");
    };
    assert!(view.branch_error.is_none());
    let Some(RepositorySources::Branches(choices)) = &view.sources else {
        panic!("expected native branch choices after the runtime reply");
    };
    Arc::clone(choices)
}
