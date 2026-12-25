use super::*;
use cate_protocol::agent_rpc::RecordedEdit;
use cate_test_support::TestRun;
use tokio::{sync::oneshot, task::JoinHandle};

pub(super) async fn record_patch(peer: &mut ScreenPeer, cwd: &Path, source: &str, token: &str) {
    let patch = if source == "patch-history" {
        let file = cwd.join("file.txt");
        assert_eq!(fs::read(&file).unwrap(), b"before\n");
        fs::write(&file, b"after\n").unwrap();
        "*** Begin Patch\n*** Update File: file.txt\n@@\n-before\n+after\n*** End Patch\n"
    } else {
        let file = cwd.join("one.txt");
        assert!(!file.exists());
        fs::write(&file, b"recorded one\n").unwrap();
        "*** Begin Patch\n*** Add File: one.txt\n+recorded one\n*** End Patch\n"
    };
    assert!(matches!(
        caller_terminal::<api::ReportAgentHook>(peer, &report(cwd, patch, "tracked-edit", 0)).await,
        Reply::Ok(_)
    ));
    mark_source_ready(cwd, source, token);
}

struct History {
    _fixture: TestRun,
    config: EngineConfig,
    peer: ScreenPeer,
    request: EditHistoryRequest,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl History {
    async fn start(source: &str) -> Self {
        Self::start_with_git(source, true).await
    }

    async fn start_with_git(source: &str, with_git: bool) -> Self {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        if with_git {
            init_git(root);
        }
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let (stop, closed) = oneshot::channel();
        let task = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = closed.await;
                })
                .await
                .unwrap();
        });
        let mut peer = ScreenPeer::open(&config, Some(186), false).await;
        create_caller_panels(&mut peer, &epoch, &[source]).await;
        let source = session_catalog(&mut peer).await.sessions.remove(0).id;
        launch_fixture_source(&mut peer, root, &source).await;
        Self {
            _fixture: fixture,
            config,
            peer,
            request: EditHistoryRequest {
                checkout: None,
                source: Some(source.panel),
                before: None,
                limit: 8,
            },
            stop,
            task,
        }
    }

    fn root(&self) -> &Path {
        self.config.runtime.workspace()
    }

    async fn records(&mut self) -> Vec<RecordedEdit> {
        read::<agent::EditHistory>(&mut self.peer, &self.request)
            .await
            .records
    }

    async fn await_commit_attribution(&mut self, id: u64, hash: &str) -> Vec<RecordedEdit> {
        let records = self.records().await;
        assert_eq!(records[0].id, id);
        assert_eq!(
            records[0].commit().map(|commit| commit.id.as_str()),
            Some(hash)
        );
        records
    }

    async fn assert_pending(&mut self, file: &str, kind: ChangeKind) -> RecordedEdit {
        let records = self.records().await;
        let [record] = records.as_slice() else {
            panic!("expected one attributable edit: {records:?}");
        };
        assert_eq!(record.commit(), None);
        assert!(record.files[0].uncommitted || !self.root().join(".git").exists());
        let [edit] = record.files.as_slice() else {
            panic!("expected one edited file: {record:?}");
        };
        assert_eq!(edit.changed.path, path(file));
        assert_eq!(edit.changed.kind, kind);
        record.clone()
    }

    async fn close(self) {
        fs::write(self.root().join("finish-edits"), []).unwrap();
        drop(self.peer);
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }

    fn commit_addition(&self) -> String {
        git(self.root(), &["add", "--", "one.txt"]);
        git(self.root(), &["commit", "-m", "Feature", "--", "one.txt"]);
        git(self.root(), &["rev-parse", "HEAD"])
    }
}

fn init_git(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("file.txt"), b"before\n").unwrap();
    git(root, &["add", "--", "file.txt"]);
    git(root, &["commit", "-m", "Baseline", "--", "file.txt"]);
}

#[test]
fn restored_tracked_bytes_prune_the_pending_edit_despite_other_changes() {
    run(async {
        let mut fixture = History::start("patch-history").await;
        let original = fixture
            .assert_pending("file.txt", ChangeKind::Modified)
            .await;
        assert_eq!(
            fs::read(fixture.root().join("file.txt")).unwrap(),
            b"after\n"
        );
        fs::write(fixture.root().join("file.txt"), b"before\n").unwrap();
        fs::write(fixture.root().join("unrelated.txt"), b"keep me\n").unwrap();
        assert!(git(fixture.root(), &["diff", "HEAD", "--", "file.txt"]).is_empty());
        assert!(git(fixture.root(), &["status", "--porcelain"]).contains("?? unrelated.txt"));
        let restored = fixture.records().await;
        fixture.close().await;
        assert!(
            !restored.iter().any(|edit| edit.id == original.id),
            "fully reversed captured patch still appears in the durable history"
        );
    });
}

#[test]
fn explicit_git_revert_prunes_a_record_that_survived_a_later_unrelated_edit() {
    run(async {
        let mut fixture = History::start("patch-history").await;
        let original = fixture
            .assert_pending("file.txt", ChangeKind::Modified)
            .await;
        git(fixture.root(), &["add", "--", "file.txt"]);
        git(
            fixture.root(),
            &["commit", "-m", "Feature", "--", "file.txt"],
        );
        let hash = git(fixture.root(), &["rev-parse", "HEAD"]);
        fs::write(fixture.root().join("file.txt"), b"different\n").unwrap();
        assert!(
            fixture
                .records()
                .await
                .iter()
                .any(|edit| edit.id == original.id)
        );

        git(fixture.root(), &["restore", "--", "file.txt"]);
        git(fixture.root(), &["revert", "--no-commit", &hash]);
        let message = format!("This reverts commit {hash}.");
        git(
            fixture.root(),
            &[
                "commit",
                "-m",
                "Revert \"Feature\"",
                "-m",
                &message,
                "--",
                "file.txt",
            ],
        );
        assert_eq!(
            fs::read(fixture.root().join("file.txt")).unwrap(),
            b"before\n"
        );
        assert!(git(fixture.root(), &["log", "-1", "--format=%B"]).contains(&message));
        let reverted = fixture.records().await;
        fixture.close().await;
        assert!(
            !reverted.iter().any(|edit| edit.id == original.id),
            "an explicit Git revert left the original patch in the durable history"
        );
    });
}

#[test]
fn an_added_file_keeps_its_pending_record_only_until_deletion() {
    run(async {
        let mut fixture = History::start("patch-add").await;
        let original = fixture.assert_pending("one.txt", ChangeKind::Added).await;
        let file = fixture.root().join("one.txt");
        assert_eq!(fs::read(&file).unwrap(), b"recorded one\n");
        fs::remove_file(&file).unwrap();
        assert!(!file.exists());
        assert!(git(fixture.root(), &["status", "--porcelain", "--", "one.txt"]).is_empty());
        let removed = fixture.records().await;
        fixture.close().await;
        assert!(
            !removed.iter().any(|edit| edit.id == original.id),
            "the removed uncommitted addition still appears in the durable history"
        );
    });
}

#[test]
fn staged_patch_survives_working_reversal_and_disappears_only_after_unstaging() {
    run(async {
        let mut fixture = History::start("patch-history").await;
        let original = fixture
            .assert_pending("file.txt", ChangeKind::Modified)
            .await;
        git(fixture.root(), &["add", "--", "file.txt"]);
        fs::write(fixture.root().join("file.txt"), b"before\n").unwrap();
        assert_eq!(git(fixture.root(), &["show", ":file.txt"]), "after");
        assert_eq!(
            fs::read(fixture.root().join("file.txt")).unwrap(),
            b"before\n"
        );
        assert_eq!(
            fixture
                .assert_pending("file.txt", ChangeKind::Modified)
                .await,
            original
        );

        git(fixture.root(), &["restore", "--staged", "--", "file.txt"]);
        assert!(git(fixture.root(), &["status", "--porcelain", "--", "file.txt"]).is_empty());
        let unstaged = fixture.records().await;
        fixture.close().await;
        assert!(
            !unstaged.iter().any(|edit| edit.id == original.id),
            "the captured edit survived after both index and working copy returned to baseline"
        );
    });
}

#[test]
fn first_reconciliation_finds_the_matching_patch_on_another_local_branch() {
    run(async {
        let mut fixture = History::start("patch-add").await;
        let original = fixture.assert_pending("one.txt", ChangeKind::Added).await;
        git(fixture.root(), &["switch", "-c", "feature"]);
        let hash = fixture.commit_addition();
        git(fixture.root(), &["switch", "main"]);
        assert_ne!(git(fixture.root(), &["rev-parse", "HEAD"]), hash);
        assert_eq!(
            git(fixture.root(), &["rev-parse", "refs/heads/feature"]),
            hash
        );
        assert!(!fixture.root().join("one.txt").exists());
        let records = fixture.records().await;
        let returned = records.iter().find(|edit| edit.id == original.id).unwrap();
        fixture.close().await;
        assert_eq!(
            returned.commit().map(|commit| commit.id.as_str()),
            Some(hash.as_str()),
            "the first reconciliation must discover the exact matching patch on a retained local branch"
        );
    });
}

#[test]
fn rolled_back_patch_is_retained_until_its_last_branch_reference_disappears() {
    run(async {
        let mut fixture = History::start("patch-add").await;
        let original = fixture.assert_pending("one.txt", ChangeKind::Added).await;
        let base = git(fixture.root(), &["rev-parse", "HEAD"]);
        let hash = fixture.commit_addition();
        let credited = fixture.await_commit_attribution(original.id, &hash).await;

        // Move only the disposable fixture's main branch back to baseline.
        git(fixture.root(), &["branch", "keep-feature", &hash]);
        git(fixture.root(), &["switch", "--detach", &base]);
        git(
            fixture.root(),
            &["update-ref", "refs/heads/main", &base, &hash],
        );
        git(fixture.root(), &["switch", "main"]);
        assert_eq!(git(fixture.root(), &["rev-parse", "HEAD"]), base);
        assert!(!fixture.root().join("one.txt").exists());
        assert_eq!(fixture.records().await, credited);

        git(fixture.root(), &["branch", "-D", "keep-feature"]);
        assert!(
            git(
                fixture.root(),
                &["for-each-ref", "--contains", &hash, "refs/heads"]
            )
            .is_empty()
        );
        let unreachable = fixture.records().await;
        fixture.close().await;
        assert!(
            !unreachable.iter().any(|edit| edit.id == original.id),
            "the matching patch survived with no branch reaching its commit"
        );
    });
}

#[test]
fn a_clean_checkout_keeps_an_unattributed_edit_without_matching_commit_bytes() {
    run(async {
        let mut fixture = History::start_with_git("patch-add", false).await;
        assert!(!fixture.root().join(".git").exists());
        let original = fixture.assert_pending("one.txt", ChangeKind::Added).await;

        init_git(fixture.root());
        fs::write(fixture.root().join("one.txt"), b"different contents\n").unwrap();
        fixture.commit_addition();
        assert_eq!(
            git(fixture.root(), &["show", "HEAD:one.txt"]),
            "different contents"
        );
        assert!(git(fixture.root(), &["status", "--porcelain"]).is_empty());

        let records = fixture.records().await;
        fixture.close().await;
        assert_eq!(records, [original]);
    });
}

#[test]
fn a_capture_without_a_git_baseline_can_find_its_later_matching_commit() {
    run(async {
        let mut fixture = History::start_with_git("patch-add", false).await;
        assert!(!fixture.root().join(".git").exists());
        let original = fixture.assert_pending("one.txt", ChangeKind::Added).await;
        init_git(fixture.root());
        let hash = fixture.commit_addition();
        assert!(git(fixture.root(), &["status", "--porcelain"]).is_empty());
        let records = fixture.records().await;
        fixture.close().await;
        let retained = records.iter().find(|edit| edit.id == original.id).unwrap();
        assert_eq!(
            retained.commit().map(|commit| commit.id.as_str()),
            Some(hash.as_str()),
            "clean Git state did not recover the exact authored commit for a capture without a recorded baseline"
        );
    });
}

#[test]
fn a_matched_patch_remains_stable_until_the_working_preimage_is_restored() {
    run(async {
        let mut fixture = History::start("patch-add").await;
        let original = fixture.assert_pending("one.txt", ChangeKind::Added).await;
        let hash = fixture.commit_addition();
        let observed = fixture.await_commit_attribution(original.id, &hash).await;
        assert_eq!(fixture.records().await, observed);

        fs::remove_file(fixture.root().join("one.txt")).unwrap();
        assert_eq!(
            git(fixture.root(), &["status", "--porcelain", "--", "one.txt"]).trim(),
            "D one.txt"
        );
        let reversed = fixture.records().await;
        fixture.close().await;
        assert!(
            !reversed.iter().any(|edit| edit.id == original.id),
            "the previously matched patch survived restoration of the working copy's preimage"
        );
    });
}
