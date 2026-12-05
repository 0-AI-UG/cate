//! Repository contracts exercised through the local runtime and a real private Git repository.
use super::*;
use cate_protocol::{
    DocumentRpcResult, DocumentSnapshot, document_rpc as document, repository_rpc as repo,
    trust_rpc::TrustChange,
};

#[path = "legacy_repository/phase2_github_account.rs"]
mod phase2_github_account;

#[path = "legacy_repository/phase2_repository_client_flows.rs"]
mod phase2_repository_client_flows;

#[path = "legacy_repository/phase2_repository_discovery.rs"]
mod phase2_repository_discovery;

#[path = "legacy_repository/phase2_repository_file_url.rs"]
mod phase2_repository_file_url;

#[path = "legacy_repository/phase2_repository_review.rs"]
mod phase2_repository_review;

#[path = "legacy_repository/phase2_repository_state.rs"]
mod phase2_repository_state;

#[path = "legacy_repository/phase4_repository_queries.rs"]
mod phase4_repository_queries;

struct RepositoryFixture {
    files: TestRun,
    config: EngineConfig,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
    peer: Peer,
}

fn output<M: RpcMethod>(reply: Reply) -> M::Output {
    let Reply::Ok(value) = reply else {
        panic!("{} failed: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

impl RepositoryFixture {
    async fn start() -> Self {
        let (files, config) = config();
        init_git(config.runtime.workspace());
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let peer = Peer::open(&config, Some(99), false).await;
        Self {
            files,
            config,
            stop,
            task,
            peer,
        }
    }

    fn root(&self) -> &Path {
        self.config.runtime.workspace()
    }

    async fn status(&mut self) -> repo::RepositoryStatus {
        output::<repo::Status>(self.peer.call::<repo::Status>(&()).await)
    }

    async fn snapshot(&mut self) -> DocumentSnapshot {
        let DocumentRpcResult::Value(snapshot) =
            output::<document::Snapshot>(self.peer.call::<document::Snapshot>(&()).await)
        else {
            panic!("expected a confirmed workspace document snapshot");
        };
        snapshot
    }

    async fn create(&mut self, name: &str) -> (repo::RemoveWorktreeRequest, std::path::PathBuf) {
        let request = repo::CreateWorktreeRequest {
            name: name.into(),
            commit: self.status().await.head.unwrap(),
        };
        let created =
            output::<repo::CreateWorktree>(self.peer.call::<repo::CreateWorktree>(&request).await);
        let checkout = self.root().join(".cate/worktrees").join(name);
        assert_eq!(
            created.checkout,
            repo::LinkedCheckout::Ready {
                path: FilePath::Utf8(checkout.to_str().unwrap().into()),
            }
        );
        let remove = repo::RemoveWorktreeRequest {
            registration: created.registration,
            observation: created.observation.unwrap(),
        };
        (remove, checkout)
    }

    async fn stop(self) {
        drop(self.peer);
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}

#[test]
fn repository_watch_starts_clean_and_publishes_the_staged_write() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let initial = output::<repo::Watch>(
            fixture
                .peer
                .call::<repo::Watch>(&repo::RepositoryWatch { after: None })
                .await,
        );
        let repo::RepositoryWatchResult::Changed { revision, status } = initial else {
            panic!("repository watch did not send its initial snapshot");
        };
        assert!(status.repository_present);
        assert!(status.head.is_some());
        assert!(status.changes.is_empty());
        fs::write(fixture.root().join("hello.txt"), b"hello\n").unwrap();
        git(fixture.root(), &["add", "--", "hello.txt"]);
        let request = repo::RepositoryWatch {
            after: Some(revision.clone()),
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let update = output::<repo::Watch>(fixture.peer.call::<repo::Watch>(&request).await);
            if let repo::RepositoryWatchResult::Changed {
                revision: next,
                status,
            } = update
            {
                assert_eq!(next.epoch, revision.epoch);
                assert!(next.status > revision.status);
                assert!(next.content > revision.content);
                assert_eq!(status.changes.len(), 1);
                let change = &status.changes[0];
                assert_eq!(change.path, FilePath::Utf8("hello.txt".into()));
                assert_eq!(change.kind, repo::ChangeKind::Added);
                assert_eq!(change.area, repo::ChangeArea::Staged);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "staged write never reached the watcher"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        fixture.stop().await;
    });
}

#[test]
fn worktree_removal_never_accepts_the_primary_checkout() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let initial = fixture.status().await;
        fs::write(fixture.root().join("keep.txt"), b"primary content").unwrap();
        let (control, checkout) = fixture.create("control").await;
        let (primary_request, primary_root) = (
            repo::RemoveWorktreeRequest {
                registration: FilePath::Utf8("main".into()),
                observation: control.observation.clone(),
            },
            fixture.root().to_owned(),
        );
        let before = fixture.snapshot().await;
        let result = fixture
            .peer
            .call::<repo::RemoveWorktree>(&primary_request)
            .await;
        assert!(
            matches!(result, Reply::Error(_)),
            "primary checkout was removable: {result:?}"
        );
        assert_eq!(fixture.snapshot().await.sequence, before.sequence);
        assert_eq!(fixture.status().await.head, initial.head);
        assert_eq!(
            fs::read(primary_root.join("keep.txt")).unwrap(),
            b"primary content"
        );
        assert!(checkout.is_dir());
        let archive = output::<repo::RemoveWorktree>(
            fixture.peer.call::<repo::RemoveWorktree>(&control).await,
        );
        assert_eq!(archive.registration, control.registration);
        assert!(!checkout.exists());
        fixture.stop().await;
    });
}

#[test]
fn failed_worktree_create_publishes_neither_checkout_nor_durable_record() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let initial = fixture.snapshot().await;
        let request = repo::CreateWorktreeRequest {
            name: "broken".into(),
            commit: "f".repeat(40),
        };
        let refusal = fixture.peer.call::<repo::CreateWorktree>(&request).await;
        assert!(
            matches!(refusal, Reply::Error(_)),
            "unknown Git object was accepted: {refusal:?}"
        );
        let after = fixture.snapshot().await;
        assert_eq!(after.sequence, initial.sequence);
        assert!(after.document.worktrees.is_empty());
        let inventory = output::<repo::Worktrees>(fixture.peer.call::<repo::Worktrees>(&()).await);
        assert!(inventory.records.is_empty() && inventory.linked.is_empty());
        assert!(!fixture.root().join(".cate/worktrees/broken").exists());
        assert!(!fixture.root().join(".git/worktrees/broken").exists());
        let (valid, _) = fixture.create("broken").await;
        assert_eq!(valid.registration, FilePath::Utf8("broken".into()));
        fixture.stop().await;
    });
}

#[test]
fn concurrent_identical_worktree_removals_share_one_archive_receipt() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let (request, checkout) = fixture.create("concurrent").await;
        let before = fixture.snapshot().await;
        let mut other = Peer::open(&fixture.config, Some(100), false).await;
        let (first, duplicate) = tokio::join!(
            fixture.peer.call::<repo::RemoveWorktree>(&request),
            other.call::<repo::RemoveWorktree>(&request),
        );
        let after = fixture.snapshot().await;
        assert_eq!(after.sequence, before.sequence + 1);
        assert!(after.document.worktrees.is_empty());
        assert!(!checkout.exists());
        let inventory = output::<repo::Worktrees>(fixture.peer.call::<repo::Worktrees>(&()).await);
        assert_eq!(inventory.archives.len(), 1);
        drop(other);
        fixture.stop().await;
        assert_eq!(
            first, duplicate,
            "both already-issued requests should receive the single archive receipt"
        );
        assert!(matches!(first, Reply::Ok(_)));
    });
}

#[test]
#[ignore = "gap: repository-late-worktree-removal-receipt"]
fn later_worktree_removal_rejects_the_retired_checkout() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let (request, checkout) = fixture.create("retired").await;
        output::<repo::RemoveWorktree>(fixture.peer.call::<repo::RemoveWorktree>(&request).await);
        assert!(!checkout.exists());
        let state = fixture.snapshot().await;
        let late = fixture.peer.call::<repo::RemoveWorktree>(&request).await;
        assert_eq!(fixture.snapshot().await.sequence, state.sequence);
        fixture.stop().await;
        rejected(late, RpcErrorCode::Gone);
    });
}

#[test]
#[ignore = "gap: repository-external-worktree-auto-adoption"]
fn repository_inventory_adopts_an_external_checkout_once() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let external = fixture.files.root().join("external");
        git(
            fixture.root(),
            &[
                "worktree",
                "add",
                "-b",
                "external-branch",
                external.to_str().unwrap(),
            ],
        );
        let before = fixture.snapshot().await;
        for _ in 0..2 {
            let state = output::<repo::Worktrees>(fixture.peer.call::<repo::Worktrees>(&()).await);
            assert!(state.repository_present);
            assert_eq!(state.linked.len(), 1);
            assert_eq!(
                state.linked[0].registration,
                FilePath::Utf8("external".into())
            );
        }
        let after = fixture.snapshot().await;
        fixture.stop().await;
        assert_eq!(
            after.sequence,
            before.sequence + 1,
            "two inventories should add exactly one external checkout record"
        );
        let recorded: Vec<_> = after
            .document
            .worktrees
            .iter()
            .map(|(_, worktree)| Path::new(&worktree.path))
            .collect();
        assert_eq!(recorded, vec![external.as_path()]);
    });
}

#[test]
#[ignore = "gap: repository-managed-broken-gitfile-cleanup"]
fn removing_a_managed_checkout_with_a_broken_gitfile_preserves_its_files() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let (request, checkout) = fixture.create("broken-gitfile").await;
        git(&checkout, &["switch", "-c", "broken-gitfile"]);
        let keep = checkout.join("keep.txt");
        fs::write(&keep, b"unrelated local bytes").unwrap();
        fs::remove_file(checkout.join(".git")).unwrap();
        let reply = fixture.peer.call::<repo::RemoveWorktree>(&request).await;
        assert_eq!(fs::read(keep).unwrap(), b"unrelated local bytes");
        git(
            fixture.root(),
            &["rev-parse", "--verify", "refs/heads/broken-gitfile"],
        );
        let after = fixture.snapshot().await;
        output::<repo::Worktrees>(fixture.peer.call::<repo::Worktrees>(&()).await);
        let after_inventory = fixture.snapshot().await;
        fixture.stop().await;
        assert!(matches!(&reply, Reply::Ok(_)), "cleanup failed: {reply:?}");
        assert!(
            after.document.worktrees.is_empty(),
            "the broken managed checkout still owns its record after removal: {reply:?}"
        );
        assert!(
            after_inventory
                .document
                .worktrees
                .iter()
                .all(|(_, worktree)| Path::new(&worktree.path) != checkout),
            "inventory restored the broken checkout's retired record"
        );
    });
}

#[test]
#[ignore = "gap: repository-managed-externally-removed-cleanup"]
fn removing_a_checkout_that_git_already_removed_retires_its_record() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let (request, checkout) = fixture.create("already-removed").await;
        git(&checkout, &["switch", "-c", "already-removed"]);
        git(
            fixture.root(),
            &["worktree", "unlock", checkout.to_str().unwrap()],
        );
        git(
            fixture.root(),
            &["worktree", "remove", checkout.to_str().unwrap()],
        );
        assert!(!checkout.exists());
        assert!(
            !fixture
                .root()
                .join(".git/worktrees/already-removed")
                .exists()
        );
        let reply = fixture.peer.call::<repo::RemoveWorktree>(&request).await;
        git(
            fixture.root(),
            &["rev-parse", "--verify", "refs/heads/already-removed"],
        );
        let after = fixture.snapshot().await;
        fixture.stop().await;
        assert!(matches!(&reply, Reply::Ok(_)), "cleanup failed: {reply:?}");
        assert!(
            after.document.worktrees.is_empty(),
            "engine kept ownership after Git removed the checkout and registration: {reply:?}"
        );
    });
}

#[test]
#[ignore = "gap: repository-managed-cleanup-without-git"]
fn missing_managed_checkout_can_be_removed_without_repository_metadata() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let (request, checkout) = fixture.create("missing").await;
        let parked = fixture.files.root().join("saved-checkout");
        fs::rename(&checkout, &parked).unwrap();
        let administration = fixture.root().join(".git");
        let saved = fixture.files.root().join("saved-administration");
        fs::rename(&administration, &saved).unwrap();
        let reply = fixture.peer.call::<repo::RemoveWorktree>(&request).await;
        let after = fixture.snapshot().await;
        fs::rename(saved, administration).unwrap();
        assert!(parked.is_dir());
        fixture.stop().await;
        assert!(matches!(&reply, Reply::Ok(_)), "cleanup failed: {reply:?}");
        assert!(
            after.document.worktrees.is_empty(),
            "missing checkout record survived when Git administration was unavailable: {reply:?}"
        );
    });
}
