use super::{Workspace, advance, file};
use crate::native_ui::{
    repository::{
        RepositoryAction, RepositorySnapshot, RepositorySources, file_path_label,
        worktrees::WorktreeIntegrationDirection,
    },
    repository_session::{RepositoryScreen, RepositorySession},
};
use cate_desktop::LocalReconnectSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{Batch, Operation, WorktreeStatus};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        CreateWorktreeRequest, LinkedCheckout, LinkedWorktree, WorktreeArchiveState,
        WorktreeInventory, WorktreeRecord, WorktreeRepositorySelection,
    },
};
use cate_test_support::{FixtureProcess, TestRun};
use std::{
    fs, io::ErrorKind, os::unix::fs::PermissionsExt, path::Path, process::Command, sync::Arc,
    time::Duration,
};
use tokio::time::timeout;

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn init(root: &Path, branch: &str) -> String {
    git(root, &["init", "-b", branch]);
    fs::write(root.join("tracked.txt"), "baseline\n").unwrap();
    git(root, &["add", "--", "tracked.txt"]);
    git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            "Baseline",
        ],
    );
    git(root, &["rev-parse", "HEAD"])
}

async fn launch(fixture: TestRun, project: &Path) -> Workspace {
    let paths =
        WorkspacePaths::new(project, &DataPaths::new(&fixture.root().join("d")).unwrap()).unwrap();
    let home = fixture.root().join("home");
    fs::create_dir(&home).unwrap();
    let mut runtime = FixtureProcess::spawn(
        Command::new(std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .current_dir(fixture.root()),
    )
    .unwrap();
    assert_eq!(
        runtime.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );
    Workspace {
        fixture,
        paths,
        runtime,
    }
}

async fn workspace() -> (Workspace, String) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("p");
    fs::create_dir(&project).unwrap();
    let head = init(&project, "main");
    (launch(fixture, &project).await, head)
}

async fn managed(client: &mut LocalReconnectSession, name: &str, head: &str) -> LinkedWorktree {
    client
        .repository_create_worktree(&CreateWorktreeRequest {
            name: name.into(),
            commit: head.into(),
        })
        .await
        .unwrap()
}

fn checkout_path(worktree: &LinkedWorktree) -> &Path {
    let LinkedCheckout::Ready {
        path: cate_protocol::file_rpc::FilePath::Utf8(path),
    } = &worktree.checkout
    else {
        panic!("managed checkout is not ready: {worktree:?}");
    };
    Path::new(path)
}

#[tokio::test]
#[ignore = "gap: editor-sidebar-does-not-follow-worktree-checkout"]
async fn files_sidebar_replaces_its_listing_when_mounted_in_a_linked_checkout() {
    let (workspace, head) = workspace().await;
    fs::write(
        workspace.paths.workspace().join("primary-only.ts"),
        "main\n",
    )
    .unwrap();
    let (mut client, mut files) = workspace.open(true).await;
    let linked = managed(&mut client, "sidebar-checkout", &head).await;
    fs::write(checkout_path(&linked).join("linked-only.ts"), "linked\n").unwrap();

    let primary = FilePath::UnixBytes(b"primary-only.ts".to_vec());
    let linked_only = FilePath::UnixBytes(b"linked-only.ts".to_vec());
    let has_file = |page: &cate_protocol::file_rpc::FileListPage, path: &FilePath| {
        page.entries.iter().any(|entry| &entry.name == path)
    };
    let initial = advance(&mut files, &mut client, |view| {
        !view.listing_pending && view.page.is_some()
    })
    .await;
    assert!(has_file(initial.page.as_deref().unwrap(), &primary));
    assert!(!has_file(initial.page.as_deref().unwrap(), &linked_only));

    assert!(files.close(&mut client));
    let mut generation = 0;
    files.open_canvas(
        &mut client,
        None,
        Some(WorktreeRepositorySelection {
            registration: linked.registration,
            observation: linked.observation.unwrap(),
        }),
        &mut generation,
    );
    let updated = advance(&mut files, &mut client, |view| {
        !view.listing_pending && view.page.is_some()
    })
    .await;
    workspace.stop(client).await;

    let displayed = updated.page.as_deref().unwrap();
    assert!(
        has_file(displayed, &linked_only) && !has_file(displayed, &primary),
        "remounting the explorer in a linked checkout must list only that checkout: {:?}",
        displayed.entries
    );
}

fn screen(repository: &RepositorySession) -> &Arc<RepositorySnapshot> {
    let RepositoryScreen::Open(snapshot) = repository.screen() else {
        panic!("Repository is not open in the native session");
    };
    snapshot
}

fn inventory(repository: &RepositorySession) -> &Arc<WorktreeInventory> {
    let Some(RepositorySources::Worktrees(view)) = &screen(repository).sources else {
        panic!("native Repository did not select its Worktrees view");
    };
    assert!(!view.busy, "{:?}", view.status);
    view.inventory
        .as_ref()
        .expect("worktree inventory was not shown")
}

async fn worktrees(client: &mut LocalReconnectSession) -> RepositorySession {
    let mut repository = RepositorySession::default();
    repository.reconcile(Some(client));
    repository.open();
    repository.act(RepositoryAction::Worktrees);
    repository.step(client).await;
    inventory(&repository);
    repository
}

async fn settle(repository: &mut RepositorySession, client: &mut LocalReconnectSession) {
    timeout(Duration::from_secs(8), async {
        while repository.pending() {
            repository.step(client).await;
        }
    })
    .await
    .expect("native Repository did not settle");
}

#[tokio::test]
async fn worktree_integration_requires_a_primary_branch_but_removal_remains_available() {
    let (workspace, base) = workspace().await;
    let primary = workspace.paths.workspace();
    let (mut client, _) = workspace.open(true).await;
    let linked = managed(&mut client, "feature", &base).await;
    let linked_root = checkout_path(&linked);
    git(linked_root, &["switch", "-c", "feature"]);
    git(primary, &["switch", "--detach", &base]);

    let mut repository = worktrees(&mut client).await;
    let observed = Arc::clone(inventory(&repository));
    let selected = observed
        .linked
        .iter()
        .find(|row| row.registration == linked.registration)
        .unwrap()
        .clone();
    for direction in [
        WorktreeIntegrationDirection::IntoPrimary,
        WorktreeIntegrationDirection::FromPrimary,
    ] {
        repository.act(RepositoryAction::PrepareWorktreeIntegration {
            inventory: Arc::clone(&observed),
            target: Box::new(selected.clone()),
            direction,
        });
        assert!(
            matches!(&screen(&repository).sources, Some(RepositorySources::Worktrees(view))
            if view.busy && view.status.as_deref() == Some("Checking branches…"))
        );
        settle(&mut repository, &mut client).await;
        let Some(RepositorySources::Worktrees(view)) = &screen(&repository).sources else {
            panic!("a branch refusal must remain visible in Worktrees");
        };
        assert!(view.integration_target.is_none());
        assert_eq!(
            view.status.as_deref(),
            Some("Check out a local branch in the primary checkout first.")
        );
    }

    repository.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
        selected.clone(),
    )));
    assert!(
        matches!(&screen(&repository).sources, Some(RepositorySources::Worktrees(view))
        if view.removal_target.as_deref() == Some(&selected))
    );
    repository.act(RepositoryAction::CancelWorktreeRemoval);
    assert!(
        matches!(&screen(&repository).sources, Some(RepositorySources::Worktrees(view))
        if view.removal_target.is_none())
    );
    assert!(inventory(&repository).archives.is_empty());
    assert_eq!(git(primary, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        git(linked_root, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
    assert_eq!(git(linked_root, &["rev-parse", "HEAD"]), base);
    workspace.stop(client).await;
}

#[tokio::test]
async fn cancelling_worktree_confirmation_keeps_both_observed_checkouts_and_fences_old_clicks() {
    let (workspace, base) = workspace().await;
    let (mut client, _) = workspace.open(true).await;
    let first = managed(&mut client, "first", &base).await;
    let second = managed(&mut client, "second", &base).await;
    let mut repository = worktrees(&mut client).await;
    let initial = Arc::clone(inventory(&repository));
    assert_eq!(initial.linked.len(), 2);
    let confirmation = |repository: &RepositorySession| {
        let Some(RepositorySources::Worktrees(view)) = &screen(repository).sources else {
            panic!("removal confirmation must stay in the native Worktrees view");
        };
        view.removal_target.as_deref().cloned()
    };

    for (selected, other) in [(&first, &second), (&second, &first)] {
        repository.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
            selected.clone(),
        )));
        assert_eq!(confirmation(&repository).as_ref(), Some(selected));
        repository.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
            other.clone(),
        )));
        repository.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            other.clone(),
        )));
        assert_eq!(confirmation(&repository).as_ref(), Some(selected));
        assert!(!repository.mutating_worktree());

        repository.act(RepositoryAction::CancelWorktreeRemoval);
        repository.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            selected.clone(),
        )));
        assert!(confirmation(&repository).is_none());
        assert!(!repository.mutating_worktree());
    }

    repository.act(RepositoryAction::Worktrees);
    settle(&mut repository, &mut client).await;
    let confirmed = inventory(&repository);
    assert!(!Arc::ptr_eq(confirmed, &initial));
    assert_eq!(confirmed.linked, initial.linked);
    assert!(confirmed.archives.is_empty());
    for row in &confirmed.linked {
        let checkout = checkout_path(row);
        assert_eq!(
            fs::read(checkout.join("tracked.txt")).unwrap(),
            b"baseline\n"
        );
        assert_eq!(git(checkout, &["rev-parse", "HEAD"]), base);
    }
    workspace.stop(client).await;
}

#[tokio::test]
async fn unreadable_checkout_cannot_be_confirmed_and_does_not_block_a_separate_archive() {
    let (workspace, base) = workspace().await;
    let primary = workspace.paths.workspace();
    let (mut client, _) = workspace.open(true).await;
    let unreadable = managed(&mut client, "unreadable", &base).await;
    let clean = managed(&mut client, "clean", &base).await;
    let mut repository = worktrees(&mut client).await;
    assert!(inventory(&repository).linked.contains(&unreadable));
    assert!(inventory(&repository).linked.contains(&clean));

    let unreadable_root = checkout_path(&unreadable);
    let gitfile = unreadable_root.join(".git");
    let gitfile_bytes = fs::read(&gitfile).unwrap();
    let permissions = fs::metadata(&gitfile).unwrap().permissions();
    fs::set_permissions(&gitfile, fs::Permissions::from_mode(0)).unwrap();
    assert_eq!(
        fs::read(&gitfile).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    repository.act(RepositoryAction::Worktrees);
    settle(&mut repository, &mut client).await;
    let observed = inventory(&repository);
    let current_unreadable = observed
        .linked
        .iter()
        .find(|row| row.registration == unreadable.registration)
        .unwrap()
        .clone();
    assert_eq!(current_unreadable.checkout, LinkedCheckout::Unverified);
    assert!(current_unreadable.observation.is_none());
    assert!(observed.linked.contains(&clean));
    for selected in [&unreadable, &current_unreadable] {
        repository.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
            selected.clone(),
        )));
        repository.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            selected.clone(),
        )));
        assert!(
            matches!(&screen(&repository).sources, Some(RepositorySources::Worktrees(view))
            if view.removal_target.is_none() && !view.busy)
        );
        assert!(!repository.mutating_worktree());
    }

    repository.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
        clean.clone(),
    )));
    assert!(
        matches!(&screen(&repository).sources, Some(RepositorySources::Worktrees(view))
        if view.removal_target.as_deref() == Some(&clean))
    );
    repository.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
        clean.clone(),
    )));
    settle(&mut repository, &mut client).await;
    let archived = inventory(&repository);
    assert_eq!(archived.linked.len(), 1);
    assert_eq!(archived.linked[0].checkout, LinkedCheckout::Unverified);
    assert_eq!(archived.archives.len(), 1);
    assert_eq!(archived.archives[0].registration, clean.registration);
    assert_eq!(
        archived.archives[0].state,
        WorktreeArchiveState::Recoverable
    );
    assert!(!checkout_path(&clean).exists());
    fs::set_permissions(&gitfile, permissions).unwrap();
    assert_eq!(fs::read(&gitfile).unwrap(), gitfile_bytes);
    assert_eq!(
        fs::read(unreadable_root.join("tracked.txt")).unwrap(),
        b"baseline\n"
    );
    assert_eq!(git(unreadable_root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(primary, &["rev-parse", "HEAD"]), base);
    workspace.stop(client).await;
}

#[tokio::test]
async fn repository_switches_checkout_files_and_branch_head_without_mixing_remote_namespaces() {
    let (workspace, base) = workspace().await;
    let primary = workspace.paths.workspace();
    let (mut client, _) = workspace.open(true).await;
    let linked = managed(&mut client, "linked", &base).await;
    let checkout = checkout_path(&linked);
    git(checkout, &["switch", "-c", "feature"]);
    git(
        checkout,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Linked feature tip",
        ],
    );
    let linked_tip = git(checkout, &["rev-parse", "HEAD"]);
    assert_ne!(base, linked_tip);
    for (remote, reference, commit) in [
        ("origin", "refs/remotes/origin/topic", &base),
        ("upstream", "refs/remotes/upstream/topic", &linked_tip),
    ] {
        let endpoint = workspace.fixture.root().join(format!("{remote}.git"));
        let endpoint = endpoint.to_str().unwrap();
        git(primary, &["init", "--bare", endpoint]);
        git(primary, &["remote", "add", remote, endpoint]);
        git(primary, &["update-ref", reference, commit]);
    }
    fs::write(primary.join("primary-only.txt"), b"primary\n").unwrap();
    fs::write(checkout.join("linked-only.txt"), b"linked\n").unwrap();

    let mut repository = worktrees(&mut client).await;
    let selected = inventory(&repository)
        .linked
        .iter()
        .find(|row| row.registration == linked.registration)
        .unwrap()
        .clone();
    for (action, branch, expected_tip, visible, hidden) in [
        (
            RepositoryAction::ReviewWorktree(Box::new(selected)),
            "refs/heads/feature",
            &linked_tip,
            "linked-only.txt",
            "primary-only.txt",
        ),
        (
            RepositoryAction::ReviewPrimary,
            "refs/heads/main",
            &base,
            "primary-only.txt",
            "linked-only.txt",
        ),
    ] {
        repository.act(action);
        repository.watch(&mut client).await;
        settle(&mut repository, &mut client).await;
        let shown = screen(&repository);
        assert!(shown.inventory_ready && shown.refresh_error.is_none());
        assert!(
            shown
                .files
                .iter()
                .any(|change| change.path == file(visible))
        );
        assert!(shown.files.iter().all(|change| change.path != file(hidden)));

        repository.act(RepositoryAction::Branches);
        settle(&mut repository, &mut client).await;
        let Some(RepositorySources::Branches(choices)) = &screen(&repository).sources else {
            panic!("the selected checkout must publish its branch inventory");
        };
        assert_eq!(choices.current, Some(file(branch)));
        assert_eq!(choices.head.as_ref(), Some(expected_tip));
        for (reference, tip) in [
            ("refs/remotes/origin/topic", &base),
            ("refs/remotes/upstream/topic", &linked_tip),
        ] {
            assert!(choices.branches.iter().any(|branch| {
                branch.remote && branch.name == file(reference) && branch.commit == *tip
            }));
        }
    }
    workspace.stop(client).await;
}

#[tokio::test]
async fn repository_worktrees_joins_live_managed_checkouts_and_lists_missing_and_orphan_records() {
    let (workspace, head) = workspace().await;
    let primary = workspace.paths.workspace();
    let (mut client, _) = workspace.open(true).await;
    let active = managed(&mut client, "feature-a", &head).await;
    let missing = managed(&mut client, "missing", &head).await;
    let orphan = managed(&mut client, "gone", &head).await;
    fs::remove_dir_all(checkout_path(&missing)).unwrap();
    git(
        primary,
        &[
            "worktree",
            "unlock",
            checkout_path(&orphan).to_str().unwrap(),
        ],
    );
    git(
        primary,
        &[
            "worktree",
            "remove",
            checkout_path(&orphan).to_str().unwrap(),
        ],
    );

    let mut repository = worktrees(&mut client).await;
    let shown = inventory(&repository);
    assert!(shown.repository_present);
    assert_eq!(
        shown.linked,
        [
            active.clone(),
            LinkedWorktree {
                registration: file("missing"),
                checkout: LinkedCheckout::Missing {
                    path: file(checkout_path(&missing).to_str().unwrap()),
                },
                locked: missing.locked,
                observation: None,
            },
        ]
    );
    let mut records = shown.records.clone();
    records.sort_by(|left, right| left.registration().cmp(right.registration()));
    assert_eq!(
        records,
        [
            WorktreeRecord::Managed {
                registration: file("feature-a")
            },
            WorktreeRecord::Stale {
                registration: file("gone")
            },
            WorktreeRecord::Stale {
                registration: file("missing")
            },
        ]
    );
    assert!(shown.archives.is_empty());
    let projection = client.session().core().projection().unwrap();
    let actual = &projection.confirmed().document.worktrees;
    assert_eq!(actual.len(), 3);
    assert!(actual.values().any(|worktree| {
        Path::new(&worktree.path) == checkout_path(&active)
            && worktree.status == WorktreeStatus::Ready
            && !worktree.color.is_empty()
    }));

    let branch = client.repository_branches().await.unwrap();
    assert_eq!(branch.current, Some(file("refs/heads/main")));
    assert!(
        screen(&repository).checkout.is_none(),
        "primary is the default Review scope"
    );
    repository.act(RepositoryAction::ReviewWorktree(Box::new(active.clone())));
    assert_eq!(
        screen(&repository).checkout.as_ref().unwrap().registration,
        active.registration
    );
    repository.act(RepositoryAction::ReviewPrimary);
    assert!(screen(&repository).checkout.is_none());
    workspace.stop(client).await;
}

#[tokio::test]
#[ignore = "gap: repository-worktrees-document-label"]
async fn repository_worktree_row_uses_the_confirmed_document_label() {
    let (workspace, head) = workspace().await;
    let (mut client, _) = workspace.open(true).await;
    let linked = managed(&mut client, "feature-a", &head).await;
    let (id, mut record) = timeout(Duration::from_secs(8), async {
        loop {
            let projection = client.session().core().projection().unwrap();
            if let Some((id, worktree)) = projection
                .confirmed()
                .document
                .worktrees
                .iter()
                .find(|(_, worktree)| Path::new(&worktree.path) == checkout_path(&linked))
            {
                return (id.clone(), worktree.clone());
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("runtime did not publish the managed checkout");
    let expected = Box::new(record.clone());
    record.label = Some("Feature A".into());
    let update = client
        .submit(Batch {
            operations: vec![Operation::CompareWorktree {
                id: id.clone(),
                expected,
                replacement: Box::new(record.clone()),
            }],
            discard: Default::default(),
        })
        .unwrap();
    let confirmation = timeout(Duration::from_secs(8), async {
        loop {
            let projection = client.session().core().projection().unwrap();
            if projection.confirmed().document.worktrees.get(&id) == Some(&record) {
                break Ok(());
            }
            if let Some(issue) = projection
                .pending()
                .find(|pending| pending.id == update)
                .and_then(|pending| pending.issue.clone())
            {
                break Err(issue);
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("runtime did not confirm the linked checkout label");

    if let Err(issue) = confirmation {
        workspace.stop(client).await;
        panic!(
            "native Workspace must confirm the document label before the Worktrees row can display it: {issue:?}"
        );
    }

    let repository = worktrees(&mut client).await;
    let row = &inventory(&repository).linked[0];
    assert_eq!(row.registration, linked.registration);
    // WorktreeView::render passes this registration to the row's title.
    let title = file_path_label(&row.registration);
    workspace.stop(client).await;
    assert_eq!(
        title,
        record.label.unwrap(),
        "the native Worktrees row should show its confirmed document label"
    );
}

#[tokio::test]
async fn native_repository_reuses_an_unchanged_shared_checkout_status_snapshot() {
    let (workspace, head) = workspace().await;
    let (mut client, _) = workspace.open(true).await;
    let linked = managed(&mut client, "linked", &head).await;
    let mut repository = worktrees(&mut client).await;
    repository.act(RepositoryAction::ReviewWorktree(Box::new(linked.clone())));
    repository.watch(&mut client).await;
    settle(&mut repository, &mut client).await;

    let first_consumer = Arc::clone(screen(&repository));
    let second_consumer = Arc::clone(screen(&repository));
    assert!(Arc::ptr_eq(&first_consumer, &second_consumer));
    let initial = first_consumer.worktree_cursor.as_ref().unwrap();
    assert_eq!(initial.checkout.registration, linked.registration);
    assert!(first_consumer.refresh_error.is_none());
    assert!(first_consumer.files.is_empty());

    repository.watch(&mut client).await;
    assert!(!repository.pending());
    assert!(Arc::ptr_eq(&first_consumer, screen(&repository)));
    assert!(Arc::ptr_eq(
        initial,
        screen(&repository).worktree_cursor.as_ref().unwrap()
    ));

    fs::write(checkout_path(&linked).join("tracked.txt"), "linked edit\n").unwrap();
    timeout(Duration::from_secs(8), async {
        while screen(&repository).worktree_cursor.as_deref() == Some(initial.as_ref()) {
            repository.watch(&mut client).await;
        }
    })
    .await
    .expect("a linked checkout edit did not reach the native status watch");
    settle(&mut repository, &mut client).await;
    let changed = screen(&repository);
    assert!(!Arc::ptr_eq(&first_consumer, changed));
    assert_ne!(
        initial.status,
        changed.worktree_cursor.as_ref().unwrap().status
    );
    assert!(changed.refresh_error.is_none());
    assert_eq!(
        changed
            .files
            .iter()
            .map(|row| &row.path)
            .collect::<Vec<_>>(),
        [&file("tracked.txt")]
    );
    assert!(
        first_consumer.files.is_empty(),
        "old consumer snapshot was mutated"
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn nested_repository_worktrees_exclude_parent_checkout_metadata() {
    let (outer, head) = workspace().await;
    let (mut outside, _) = outer.open(true).await;
    managed(&mut outside, "outside", &head).await;
    let outer_repository = worktrees(&mut outside).await;
    assert_eq!(
        inventory(&outer_repository).records,
        [WorktreeRecord::Managed {
            registration: file("outside")
        }]
    );

    let nested_path = outer.paths.workspace().join("nested");
    fs::create_dir(&nested_path).unwrap();
    let nested_head = init(&nested_path, "nested-main");
    let nested = launch(TestRun::new_in(Path::new("/tmp")).unwrap(), &nested_path).await;
    let (mut inside, _) = nested.open(true).await;
    let nested_repository = worktrees(&mut inside).await;
    let shown = inventory(&nested_repository);
    assert!(shown.repository_present);
    assert!(shown.linked.is_empty() && shown.records.is_empty() && shown.archives.is_empty());
    let branches = inside.repository_branches().await.unwrap();
    assert_eq!(branches.current, Some(file("refs/heads/nested-main")));
    assert_eq!(branches.head.as_deref(), Some(nested_head.as_str()));
    assert!(
        inside
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .worktrees
            .is_empty()
    );
    nested.stop(inside).await;
    outer.stop(outside).await;
}

#[tokio::test]
#[ignore = "gap: native-repository-overview-cold-reopen"]
async fn reopening_native_repository_displays_cached_changes_until_live_revalidation() {
    let (workspace, _) = workspace().await;
    let project = workspace.paths.workspace();
    fs::write(project.join("tracked.txt"), "edited on first open\n").unwrap();
    let (mut client, _) = workspace.open(true).await;

    let mut repository = RepositorySession::default();
    repository.reconcile(Some(&client));
    repository.open();
    assert!(repository.pending());
    assert!(!screen(&repository).inventory_ready);
    settle(&mut repository, &mut client).await;
    let initial = Arc::clone(screen(&repository));
    assert!(initial.inventory_ready);
    assert_eq!(
        initial
            .files
            .iter()
            .map(|file| file_path_label(&file.path))
            .collect::<Vec<_>>(),
        ["tracked.txt"]
    );
    repository.close();
    assert!(matches!(repository.screen(), RepositoryScreen::Closed));

    fs::write(project.join("tracked.txt"), "baseline\n").unwrap();
    fs::write(project.join("new.txt"), "revalidated live inventory\n").unwrap();
    repository.open();
    assert!(repository.pending());
    let retained = Arc::clone(screen(&repository));
    settle(&mut repository, &mut client).await;
    let refreshed = screen(&repository);
    assert!(refreshed.inventory_ready);
    assert_eq!(
        refreshed
            .files
            .iter()
            .map(|file| file_path_label(&file.path))
            .collect::<Vec<_>>(),
        ["new.txt"]
    );
    let retained_paths = retained
        .files
        .iter()
        .map(|file| file_path_label(&file.path))
        .collect::<Vec<_>>();
    workspace.stop(client).await;

    println!(
        "pending reopen inventory ready={} and its cached files were {retained_paths:?}",
        retained.inventory_ready
    );
    assert_eq!(
        (retained.inventory_ready, retained_paths),
        (true, vec!["tracked.txt".into()]),
        "native repository should show its confirmed inventory while revalidating a reopened view",
    );
}

#[tokio::test]
async fn native_repository_shows_loading_then_distinguishes_unavailable_metadata_from_an_empty_checkout()
 {
    use crate::native_ui::repository::worktrees::WorktreeView;

    fn view(repository: &RepositorySession) -> &WorktreeView {
        let Some(RepositorySources::Worktrees(view)) = &screen(repository).sources else {
            panic!("native Repository did not select Worktrees");
        };
        view
    }

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("p");
    fs::create_dir(&project).unwrap();
    let workspace = launch(fixture, &project).await;
    let (mut client, _) = workspace.open(true).await;

    let mut repository = RepositorySession::default();
    repository.reconcile(Some(&client));
    repository.open();
    repository.act(RepositoryAction::Worktrees);
    assert!(view(&repository).busy);
    assert!(view(&repository).inventory.is_none());
    assert_eq!(
        view(&repository).status.as_deref(),
        Some("Loading worktrees…")
    );
    repository.step(&mut client).await;
    let empty = inventory(&repository);
    assert!(!empty.repository_present);
    assert!(empty.linked.is_empty());
    assert!(view(&repository).status.is_none());

    fs::write(project.join(".git"), b"invalid git directory reference\n").unwrap();
    repository.close();
    repository.open();
    repository.act(RepositoryAction::Worktrees);
    assert!(view(&repository).busy);
    repository.step(&mut client).await;
    let failed = view(&repository);
    assert!(!failed.busy);
    let status = failed.status.clone();
    let clean_inventory = failed.inventory.is_some();
    workspace.stop(client).await;

    println!("invalid Git metadata completion: status={status:?}, inventory={clean_inventory}");
    assert!(status.is_some_and(|text| text.starts_with("Loading worktrees failed.")));
    assert!(
        !clean_inventory,
        "invalid Git metadata must not become an empty inventory"
    );
}

#[tokio::test]
async fn repository_shows_local_changes_and_limits_pull_request_inspection_to_its_origin() {
    use crate::native_ui::repository::worktrees::PullRequestForm;
    use cate_protocol::repository_rpc::{Comparison, InspectPullRequestRequest};

    let (workspace, _) = workspace().await;
    let project = workspace.paths.workspace();
    git(
        project,
        &["remote", "add", "origin", "git@github.com:org/project.git"],
    );
    fs::write(project.join("tracked.txt"), "local change\n").unwrap();
    let (mut client, _) = workspace.open(true).await;

    let mut repository = RepositorySession::default();
    repository.reconcile(Some(&client));
    repository.open();
    settle(&mut repository, &mut client).await;
    assert!(screen(&repository).inventory_ready);
    assert_eq!(screen(&repository).files.len(), 1);
    assert_eq!(
        file_path_label(&screen(&repository).files[0].path),
        "tracked.txt"
    );

    repository.act(RepositoryAction::Worktrees);
    settle(&mut repository, &mut client).await;
    assert!(inventory(&repository).repository_present);
    repository.act(RepositoryAction::PreparePullRequestCheckout);
    repository.act(RepositoryAction::InspectPullRequest(
        InspectPullRequestRequest {
            repository: "other/project".into(),
            number: 42,
        },
    ));
    assert!(repository.pending());
    settle(&mut repository, &mut client).await;
    let Some(RepositorySources::Worktrees(view)) = &screen(&repository).sources else {
        panic!("native Repository did not keep its Worktrees view");
    };
    assert!(matches!(view.pull_request, Some(PullRequestForm::Input)));
    let status = view.status.as_deref().expect("missing origin refusal");
    assert!(
        status.starts_with("Inspecting the pull request failed."),
        "{status}"
    );
    assert!(
        status.contains("Workspace origin does not identify the requested GitHub repository"),
        "{status}"
    );
    assert!(inventory(&repository).linked.is_empty());

    repository.act(RepositoryAction::Compare(Comparison::Working));
    settle(&mut repository, &mut client).await;
    assert!(screen(&repository).sources.is_none());
    assert!(screen(&repository).inventory_ready);
    assert_eq!(screen(&repository).files.len(), 1);
    assert_eq!(
        file_path_label(&screen(&repository).files[0].path),
        "tracked.txt"
    );
    workspace.stop(client).await;
}
