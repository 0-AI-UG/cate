#![cfg(unix)]

#[path = "phase2_desktop_parallel_work/removal_guards.rs"]
mod removal_guards;
#[path = "phase2_desktop_parallel_work/worktree_statuses.rs"]
mod worktree_statuses;

use cate_client::{DocumentConnectionIssue, DocumentConnectionState};
use cate_desktop::{DocumentTransportError, LocalDocumentSession, LocalReconnectSession};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::ClientId;
use cate_protocol::{
    ClientDeclaration, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        AdoptWorktreeRequest, ChangeArea, ChangeKind, CreateWorktreeRequest, ForgetWorktreeRequest,
        LinkedCheckout, LinkedWorktree, RemoveWorktreeRequest, RestoreWorktreeRequest,
        WorktreeArchiveState, WorktreeRecord, WorktreeRepositorySelection,
    },
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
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

struct Repository {
    fixture: TestRun,
    root: PathBuf,
    client: LocalReconnectSession,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Repository {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("note.txt"), b"baseline\n").unwrap();
        git(&root, &["add", "--", "note.txt"]);
        git(
            &root,
            &["commit", "--no-gpg-sign", "-m", "Fixture", "--", "note.txt"],
        );
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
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
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("parallel-work-fixture").unwrap()),
            config.runtime.socket(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![93; 32],
                name: "Parallel Work fixture".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        timeout(Duration::from_secs(8), async {
            while client.session().core().state() != DocumentConnectionState::Live
                || !client.session().workspace_ready()
            {
                client.step().await.unwrap();
            }
        })
        .await
        .unwrap();
        Self {
            fixture,
            root,
            client,
            stop,
            task,
        }
    }

    async fn create(&mut self, name: &str) -> LinkedWorktree {
        let commit = self.client.repository_status().await.unwrap().head.unwrap();
        self.client
            .repository_create_worktree(&CreateWorktreeRequest {
                name: name.into(),
                commit,
            })
            .await
            .unwrap()
    }

    async fn finish(self) {
        drop(self.client);
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(8), self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

fn path(linked: &LinkedWorktree) -> &Path {
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &linked.checkout
    else {
        panic!("expected a verified UTF-8 checkout: {linked:?}");
    };
    Path::new(path)
}

fn selection(linked: &LinkedWorktree) -> WorktreeRepositorySelection {
    WorktreeRepositorySelection {
        registration: linked.registration.clone(),
        observation: linked.observation.clone().unwrap(),
    }
}

fn removal(linked: &LinkedWorktree) -> RemoveWorktreeRequest {
    let WorktreeRepositorySelection {
        registration,
        observation,
    } = selection(linked);
    RemoveWorktreeRequest {
        registration,
        observation,
    }
}

fn assert_conflict(err: DocumentTransportError, message: &str) {
    let DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)) = err else {
        panic!("expected runtime conflict: {err}");
    };
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert_eq!(error.message, message);
    println!("runtime conflict: {message}");
}

#[tokio::test]
async fn newly_dirty_checkout_is_preserved_and_a_separate_clean_checkout_can_archive() {
    let mut repo = Repository::start().await;
    let dirty = repo.create("dirty-later").await;
    let clean = repo.create("clean-sibling").await;
    let another_clean = repo.create("clean-final").await;
    let selected = selection(&dirty);
    assert!(
        repo.client
            .repository_worktree_status(&selected)
            .await
            .unwrap()
            .changes
            .is_empty()
    );

    fs::write(path(&dirty).join("note.txt"), b"edited after review\n").unwrap();
    let status = repo
        .client
        .repository_worktree_status(&selected)
        .await
        .unwrap();
    let [change] = status.changes.as_slice() else {
        panic!("expected the freshly modified file, got {status:?}");
    };
    assert_eq!(change.path, FilePath::Utf8("note.txt".into()));
    assert_eq!(change.area, ChangeArea::Working);
    assert_eq!(change.kind, ChangeKind::Modified);
    let error = repo
        .client
        .repository_remove_worktree(&removal(&dirty))
        .await
        .unwrap_err();
    assert_conflict(
        error,
        "Git worktree contains changes or its clean contents could not be verified",
    );
    assert_eq!(
        fs::read(path(&dirty).join("note.txt")).unwrap(),
        b"edited after review\n"
    );

    let tip = git(path(&clean), &["rev-parse", "HEAD"]);
    let archive = repo
        .client
        .repository_remove_worktree(&removal(&clean))
        .await
        .unwrap();
    assert_eq!(archive.registration, clean.registration);
    assert_eq!(archive.state, WorktreeArchiveState::Recoverable);
    assert!(archive.observation.is_some());
    assert!(!path(&clean).exists());
    let second_archive = repo
        .client
        .repository_remove_worktree(&removal(&another_clean))
        .await
        .unwrap();
    assert_eq!(second_archive.registration, another_clean.registration);
    assert_eq!(second_archive.state, WorktreeArchiveState::Recoverable);
    assert!(!path(&another_clean).exists());
    let inventory = repo.client.repository_worktrees().await.unwrap();
    assert_eq!(inventory.linked, [dirty]);
    assert_eq!(inventory.archives.len(), 2);
    assert!(inventory.archives.contains(&archive) && inventory.archives.contains(&second_archive));
    assert_eq!(fs::read(repo.root.join("note.txt")).unwrap(), b"baseline\n");
    let restored = repo
        .client
        .repository_restore_worktree(&RestoreWorktreeRequest {
            registration: archive.registration,
            observation: archive.observation.unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(path(&restored), path(&clean));
    assert_eq!(git(path(&restored), &["rev-parse", "HEAD"]), tip);
    println!("both clean siblings archived independently and one restored at its original commit");
    repo.finish().await;
}

#[tokio::test]
async fn a_disappeared_managed_checkout_keeps_its_record_and_rejects_the_stale_archive_consent() {
    let mut repo = Repository::start().await;
    let tree = repo.create("disappears").await;
    let original = path(&tree);
    let parked = repo.fixture.root().join("parked");
    fs::rename(original, &parked).unwrap();
    let missing = repo.client.repository_worktrees().await.unwrap();
    let missing_tree = missing
        .linked
        .iter()
        .find(|row| row.registration == tree.registration)
        .unwrap();
    assert_eq!(
        missing_tree.checkout,
        LinkedCheckout::Missing {
            path: FilePath::Utf8(original.to_str().unwrap().into())
        }
    );
    assert!(missing_tree.observation.is_none());
    let error = repo
        .client
        .repository_remove_worktree(&removal(&tree))
        .await
        .unwrap_err();
    assert_conflict(error, "Git worktree destination changed or already exists");

    fs::create_dir(original).unwrap();
    fs::write(original.join("keep.txt"), b"replacement data\n").unwrap();
    let unverified = repo.client.repository_worktrees().await.unwrap();
    let replacement = unverified
        .linked
        .iter()
        .find(|row| row.registration == tree.registration)
        .unwrap();
    assert_eq!(replacement.checkout, LinkedCheckout::Unverified);
    assert!(replacement.observation.is_none());
    let error = repo
        .client
        .repository_remove_worktree(&removal(&tree))
        .await
        .unwrap_err();
    assert_conflict(error, "Git worktree destination changed or already exists");
    let status = repo
        .client
        .repository_worktree_status(&selection(&tree))
        .await
        .unwrap_err();
    assert_conflict(status, "Git repository data could not be verified");
    assert_eq!(
        fs::read(original.join("keep.txt")).unwrap(),
        b"replacement data\n"
    );
    assert_eq!(fs::read(parked.join("note.txt")).unwrap(), b"baseline\n");
    let retained = repo.client.repository_worktrees().await.unwrap();
    assert!(
        retained
            .records
            .iter()
            .any(|entry| entry.registration() == &tree.registration)
    );
    assert!(retained.archives.is_empty());
    repo.finish().await;
}

#[tokio::test]
async fn forgetting_a_stale_adoption_retires_its_record_and_preserves_unregistered_files() {
    let mut repo = Repository::start().await;
    let checkout = repo.fixture.root().canonicalize().unwrap().join("external");
    let location = checkout.to_str().unwrap();
    git(
        &repo.root,
        &["worktree", "add", "-b", "external-branch", location],
    );
    let tip = git(&checkout, &["rev-parse", "HEAD"]);
    let inventory = repo.client.repository_worktrees().await.unwrap();
    let [linked] = inventory.linked.as_slice() else {
        panic!("{inventory:?}")
    };
    assert_eq!(path(linked), checkout);
    let selected = selection(linked);
    repo.client
        .repository_adopt_worktree(&AdoptWorktreeRequest {
            registration: selected.registration.clone(),
            observation: selected.observation,
        })
        .await
        .unwrap();

    git(&repo.root, &["worktree", "remove", location]);
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("keep.txt"), b"locally retained file\n").unwrap();
    let stale = repo.client.repository_worktrees().await.unwrap();
    assert!(stale.linked.is_empty());
    let [
        WorktreeRecord::StaleAdoption {
            registration,
            observation,
        },
    ] = stale.records.as_slice()
    else {
        panic!("fresh stale-adoption observation required: {stale:?}");
    };
    assert_eq!(*registration, selected.registration);
    repo.client
        .repository_forget_worktree(&ForgetWorktreeRequest {
            registration: registration.clone(),
            observation: observation.clone(),
        })
        .await
        .unwrap();
    let after = repo.client.repository_worktrees().await.unwrap();
    assert!(after.records.is_empty());
    assert!(after.linked.is_empty());
    assert!(after.archives.is_empty());
    assert_eq!(
        fs::read(checkout.join("keep.txt")).unwrap(),
        b"locally retained file\n"
    );
    assert_eq!(
        git(&repo.root, &["rev-parse", "refs/heads/external-branch"]),
        tip
    );
    println!("stale adoption forgotten with the replacement directory and branch preserved");
    repo.finish().await;
}
