use super::*;
use cate_engine::TrustHandle;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    WorktreeStatus,
};
use cate_protocol::{DocumentMutation, OperationKey};

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

async fn set_trust(trust: &TrustHandle, trusted: bool) {
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted,
        })
        .await
        .unwrap();
}

async fn start_fixture(trusted: bool) -> (RepositoryFixture, TrustHandle) {
    let (files, config) = config();
    let root = config.runtime.workspace();
    git(root, &["init", "-b", "main"]);
    fs::write(root.join("README.md"), b"hello\n").unwrap();
    git(root, &["add", "--", "README.md"]);
    git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "Initial",
            "--",
            "README.md",
        ],
    );
    let runtime = config.start_local_terminals().await.unwrap();
    let trust = runtime.trust();
    if trusted {
        set_trust(&trust, true).await;
    }
    let (stop, task) = serve(runtime);
    let peer = Peer::open(&config, Some(99), false).await;
    (
        RepositoryFixture {
            files,
            config,
            stop,
            task,
            peer,
        },
        trust,
    )
}

fn readme_diff() -> repo::DiffRequest {
    repo::DiffRequest {
        comparison: repo::Comparison::Working,
        path: path("README.md"),
        previous_path: None,
    }
}

async fn bind_terminal(fixture: &mut RepositoryFixture, checkout: &Path) -> PanelId {
    let before = fixture.snapshot().await;
    let worktree = before
        .document
        .worktrees
        .iter()
        .find(|(_, worktree)| Path::new(&worktree.path) == checkout)
        .unwrap()
        .0
        .clone();
    let id = PanelId::new("bound-terminal").unwrap();
    apply_document(
        fixture,
        &before,
        1,
        Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "Bound terminal".into(),
                canvas: None,
                worktree: Some(worktree.clone()),
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("root").unwrap(),
            },
        },
    )
    .await;
    let after = fixture.snapshot().await;
    assert_eq!(after.document.panels[&id].worktree, Some(worktree));
    id
}

async fn apply_document(
    fixture: &mut RepositoryFixture,
    before: &DocumentSnapshot,
    counter: u64,
    operation: Operation,
) {
    let applied = ok::<document::Apply>(
        &mut fixture.peer,
        &DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("repository-fixture").unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
        },
    )
    .await;
    assert!(
        matches!(applied, DocumentRpcResult::Value(_)),
        "panel mutation must be accepted: {applied:?}"
    );
}

#[test]
fn repository_diff_exposes_exact_uncommitted_text_and_loses_access_on_revocation() {
    run(async {
        let (mut fixture, trust) = start_fixture(true).await;
        let baseline = fixture.status().await.head.unwrap();
        fs::write(fixture.root().join("README.md"), b"updated\n").unwrap();
        let status = fixture.status().await;
        assert_eq!(status.head.as_deref(), Some(baseline.as_str()));
        assert!(
            status
                .changes
                .iter()
                .any(|change| change.path == path("README.md")
                    && change.area == repo::ChangeArea::Working)
        );
        let diff = ok::<repo::Diff>(&mut fixture.peer, &readme_diff()).await;
        assert_eq!(
            diff.old,
            repo::DiffSide::Text {
                text: "hello\n".into()
            }
        );
        assert_eq!(
            diff.new,
            repo::DiffSide::Text {
                text: "updated\n".into()
            }
        );
        assert_eq!(
            diff.hunks.unwrap(),
            [repo::DiffHunk {
                old_start: 0,
                old_end: 1,
                new_start: 0,
                new_end: 1
            }]
        );

        set_trust(&trust, false).await;
        rejected(
            fixture.peer.call::<repo::Diff>(&readme_diff()).await,
            RpcErrorCode::Unauthorized,
        );
        assert_eq!(
            fs::read(fixture.root().join("README.md")).unwrap(),
            b"updated\n"
        );
        fixture.stop().await;
    });
}

#[test]
#[ignore = "gap: repository-missing-managed-checkout-bound-cleanup"]
fn removing_an_externally_deleted_managed_checkout_retires_its_record_and_panel() {
    run(async {
        let (mut fixture, _trust) = start_fixture(true).await;
        let (consent, checkout) = fixture.create("missing-managed").await;
        let panel = bind_terminal(&mut fixture, &checkout).await;
        fs::remove_dir_all(&checkout).unwrap();
        assert!(!checkout.exists());
        let inventory = ok::<repo::Worktrees>(&mut fixture.peer, &()).await;
        let linked = inventory
            .linked
            .iter()
            .find(|entry| entry.registration == consent.registration)
            .unwrap();
        assert_eq!(
            linked.checkout,
            repo::LinkedCheckout::Missing {
                path: path(checkout.to_str().unwrap())
            }
        );
        let registration = fixture.root().join(".git/worktrees/missing-managed");
        let result = fixture.peer.call::<repo::RemoveWorktree>(&consent).await;
        let after = fixture.snapshot().await;
        let git_registration_remains = registration.exists();
        fixture.stop().await;
        assert!(
            matches!(result, Reply::Ok(_)),
            "legacy removal should clean up a physically missing checkout: {result:?}; managed records={}, bound panel={}, Git registration={git_registration_remains}",
            after.document.worktrees.len(),
            after.document.panels.contains_key(&panel)
        );
        assert!(after.document.worktrees.is_empty());
        assert!(!after.document.panels.contains_key(&panel));
        assert!(!git_registration_remains);
    });
}

#[test]
#[ignore = "gap: repository-archive-rebind-to-primary"]
fn archive_preserves_the_terminal_and_reassigns_it_to_the_implicit_primary_checkout() {
    run(async {
        let (mut fixture, _trust) = start_fixture(true).await;
        let (consent, checkout) = fixture.create("rebind-to-primary").await;
        let id = bind_terminal(&mut fixture, &checkout).await;
        let primary_head = fixture.status().await.head;
        let reply = fixture.peer.call::<repo::RemoveWorktree>(&consent).await;
        let after = fixture.snapshot().await;
        assert_eq!(fixture.status().await.head, primary_head);
        if matches!(&reply, Reply::Error(error) if error.code == RpcErrorCode::Conflict) {
            assert!(after.document.panels[&id].worktree.is_some());
            apply_document(
                &mut fixture,
                &after,
                2,
                Operation::SetPanelWorktree {
                    id: id.clone(),
                    worktree: None,
                },
            )
            .await;
            let archived = ok::<repo::RemoveWorktree>(&mut fixture.peer, &consent).await;
            assert_eq!(archived.state, repo::WorktreeArchiveState::Recoverable);
            let explicit = fixture.snapshot().await;
            assert_eq!(explicit.document.panels[&id].worktree, None);
            assert!(explicit.document.worktrees.is_empty());
        }
        fixture.stop().await;
        assert!(
            matches!(reply, Reply::Ok(_)),
            "archive should reassign the bound terminal to primary: {reply:?}; terminal binding: {:?}",
            after.document.panels[&id].worktree
        );
        assert_eq!(after.document.panels[&id].worktree, None);
        assert!(after.document.worktrees.is_empty());
        assert!(!checkout.exists());
    });
}

#[test]
fn refused_archive_of_staged_changes_preserves_the_ready_record_and_allows_clean_retry() {
    run(async {
        let (mut fixture, _trust) = start_fixture(true).await;
        let (consent, checkout) = fixture.create("staged-dirty").await;
        let before = fixture.snapshot().await;
        let record = before.document.worktrees.values().next().unwrap();
        assert_eq!(record.status, WorktreeStatus::Ready);
        fs::write(checkout.join("dirty.txt"), b"x\n").unwrap();
        git(&checkout, &["add", "--", "dirty.txt"]);
        rejected(
            fixture.peer.call::<repo::RemoveWorktree>(&consent).await,
            RpcErrorCode::Conflict,
        );
        let refused = fixture.snapshot().await;
        assert_eq!(refused.sequence, before.sequence);
        assert_eq!(refused.document.worktrees, before.document.worktrees);
        assert_eq!(git_bytes(&checkout, &["show", ":dirty.txt"]), b"x\n");
        assert_eq!(fs::read(checkout.join("dirty.txt")).unwrap(), b"x\n");

        git(&checkout, &["restore", "--staged", "--", "dirty.txt"]);
        fs::remove_file(checkout.join("dirty.txt")).unwrap();
        let completed = ok::<repo::RemoveWorktree>(&mut fixture.peer, &consent).await;
        assert_eq!(completed.state, repo::WorktreeArchiveState::Recoverable);
        assert!(fixture.snapshot().await.document.worktrees.is_empty());
        assert!(!checkout.exists());
        fixture.stop().await;
    });
}

#[test]
#[ignore = "gap: repository-prune-stale-managed-document-bindings"]
fn pruning_missing_git_registration_retires_stale_document_metadata_and_bound_panel() {
    run(async {
        let (mut fixture, _trust) = start_fixture(true).await;
        let (consent, checkout) = fixture.create("pruned-checkout").await;
        let panel = bind_terminal(&mut fixture, &checkout).await;
        git(
            fixture.root(),
            &["worktree", "unlock", checkout.to_str().unwrap()],
        );
        fs::remove_dir_all(&checkout).unwrap();
        git(fixture.root(), &["worktree", "prune", "--expire", "now"]);
        assert!(
            !fixture
                .root()
                .join(".git/worktrees/pruned-checkout")
                .exists()
        );
        let inventory = ok::<repo::Worktrees>(&mut fixture.peer, &()).await;
        assert!(
            inventory
                .linked
                .iter()
                .all(|entry| entry.registration != consent.registration)
        );
        let after = fixture.snapshot().await;
        fixture.stop().await;
        assert!(
            after.document.worktrees.is_empty(),
            "the reconciled native inventory left a stale managed record and kept terminal binding {:?}",
            after.document.panels[&panel].worktree
        );
        assert!(!after.document.panels.contains_key(&panel));
    });
}

#[test]
fn repository_routes_fence_reads_mutations_and_watches_before_trust_and_after_revocation() {
    run(async {
        let (mut fixture, trust) = start_fixture(false).await;
        let head = String::from_utf8(git_bytes(fixture.root(), &["rev-parse", "HEAD"]))
            .unwrap()
            .trim()
            .to_owned();
        let initial = fixture.snapshot().await;
        let refs = git_bytes(fixture.root(), &["show-ref"]);
        let index = fs::read(fixture.root().join(".git/index")).unwrap();
        let working = repo::RepositoryWatch { after: None };
        for reply in [
            fixture.peer.call::<repo::Status>(&()).await,
            fixture.peer.call::<repo::Worktrees>(&()).await,
            fixture.peer.call::<repo::Watch>(&working).await,
            fixture.peer.call::<repo::Diff>(&readme_diff()).await,
            fixture
                .peer
                .call::<repo::CreateWorktree>(&repo::CreateWorktreeRequest {
                    name: "untrusted-target".into(),
                    commit: head,
                })
                .await,
            fixture
                .peer
                .call::<repo::RemoveWorktree>(&repo::RemoveWorktreeRequest {
                    registration: path("untrusted-target"),
                    observation: "0".repeat(64),
                })
                .await,
            fixture
                .peer
                .call::<repo::PrepareCommit>(&repo::CommitPreparationRequest { checkout: None })
                .await,
            fixture
                .peer
                .call::<repo::InspectPullRequest>(&repo::InspectPullRequestRequest {
                    repository: "cate-fixture/private".into(),
                    number: 7,
                })
                .await,
        ] {
            rejected(reply, RpcErrorCode::Unauthorized);
        }
        assert_eq!(fixture.snapshot().await, initial);
        assert_eq!(git_bytes(fixture.root(), &["show-ref"]), refs);
        assert_eq!(fs::read(fixture.root().join(".git/index")).unwrap(), index);
        assert!(
            !fixture
                .root()
                .join(".cate/worktrees/untrusted-target")
                .exists()
        );

        set_trust(&trust, true).await;
        let (archive, checkout) = fixture.create("trusted-control").await;
        fs::write(fixture.root().join("README.md"), b"staged while trusted\n").unwrap();
        git(fixture.root(), &["add", "--", "README.md"]);
        let prepared = ok::<repo::PrepareCommit>(
            &mut fixture.peer,
            &repo::CommitPreparationRequest { checkout: None },
        )
        .await;
        assert_eq!(prepared.staged_files, 1);
        let active = ok::<repo::Watch>(&mut fixture.peer, &working).await;
        let repo::RepositoryWatchResult::Changed { revision, status } = active else {
            panic!("trusted watch never published");
        };
        assert!(
            status
                .changes
                .iter()
                .any(|change| change.area == repo::ChangeArea::Staged)
        );
        let saved = fixture.snapshot().await;
        let refs = git_bytes(fixture.root(), &["show-ref"]);
        let index = fs::read(fixture.root().join(".git/index")).unwrap();
        let resume = repo::RepositoryWatch {
            after: Some(revision),
        };
        let pending = fixture.peer.send::<repo::Watch>(&resume).await;
        assert!(
            timeout(Duration::from_millis(80), fixture.peer.receive())
                .await
                .is_err(),
            "trusted watch should be pending before the authority changes"
        );

        set_trust(&trust, false).await;
        fs::write(fixture.root().join("after-revocation"), b"real disk change").unwrap();
        let (id, reply) = timeout(Duration::from_secs(3), fixture.peer.receive())
            .await
            .unwrap();
        assert_eq!(id, pending);
        rejected(reply, RpcErrorCode::Unauthorized);
        rejected(
            fixture.peer.call::<repo::Watch>(&resume).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            fixture
                .peer
                .call::<repo::CreateCommit>(&repo::CreateCommitRequest {
                    preparation: prepared,
                    message: "Refused while untrusted".into(),
                })
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            fixture.peer.call::<repo::RemoveWorktree>(&archive).await,
            RpcErrorCode::Unauthorized,
        );
        assert_eq!(fixture.snapshot().await, saved);
        assert_eq!(git_bytes(fixture.root(), &["show-ref"]), refs);
        assert_eq!(fs::read(fixture.root().join(".git/index")).unwrap(), index);
        assert!(checkout.is_dir());
        fixture.stop().await;
    });
}
