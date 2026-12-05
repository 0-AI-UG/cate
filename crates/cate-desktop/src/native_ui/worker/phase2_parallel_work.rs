use super::*;
use crate::native_ui::repository::worktrees::WorktreeView;
use cate_protocol::repository_rpc::{LinkedCheckout, LinkedWorktree, WorktreeArchiveState};
use std::future::Future;

#[path = "phase2_worktree_merge_review.rs"]
mod phase2_worktree_merge_review;

struct RepositoryWorker {
    project: PathBuf,
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
}

impl RepositoryWorker {
    async fn act(&self, action: RepositoryAction) {
        self.requests
            .send(Request::Repository {
                folder: DesktopWorkspace::Local(self.project.clone()),
                intent: RepositoryIntent::Action(action),
            })
            .await
            .unwrap();
    }

    async fn worktrees(
        &mut self,
        stage: &str,
        ready: impl Fn(&WorktreeView) -> bool,
    ) -> WorktreeView {
        let snapshot = tokio::time::timeout(
            Duration::from_secs(8),
            self.snapshots.wait_for(|state| {
                matches!(review(state).and_then(|view| view.sources.as_ref()),
                Some(RepositorySources::Worktrees(view)) if !view.busy && ready(view))
            }),
        )
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {stage}"))
        .unwrap();
        let Some(RepositorySources::Worktrees(view)) =
            review(&snapshot).and_then(|view| view.sources.as_ref())
        else {
            unreachable!();
        };
        view.clone()
    }

    async fn create(&mut self, name: &str) -> LinkedWorktree {
        self.act(RepositoryAction::PrepareWorktreeCreation).await;
        let head = self
            .worktrees("worktree creation HEAD", |view| {
                view.captured_head.is_some()
            })
            .await
            .captured_head
            .unwrap();
        self.act(RepositoryAction::CreateWorktree(CreateWorktreeRequest {
            name: name.into(),
            commit: head,
        }))
        .await;
        let registration = FilePath::Utf8(name.into());
        let observed = self
            .worktrees("ready managed checkout", |view| {
                view.inventory.as_ref().is_some_and(|inventory| {
                    inventory.linked.iter().any(|entry| {
                        entry.registration == registration
                            && entry.locked
                            && entry.observation.is_some()
                    })
                })
            })
            .await;
        observed
            .inventory
            .unwrap()
            .linked
            .iter()
            .find(|row| row.registration == registration)
            .unwrap()
            .clone()
    }
}

async fn with_repository<F, Fut, T>(check: F) -> T
where
    F: FnOnce(RepositoryWorker) -> Fut + Send + 'static,
    Fut: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let run =
        async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("work");
            fs::create_dir(&project).unwrap();
            let project = project.canonicalize().unwrap();
            fs::write(project.join("note.txt"), b"initial commit\n").unwrap();
            git(&project, &["init", "-b", "main"]);
            git(&project, &["add", "--", "note.txt"]);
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
                    "Fixture",
                ],
            );
            let mut device = fixture_device(fixture.root(), fixture.root().join("data")).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_presence, presence_input) = watch::channel(None);
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input,
                drafts,
                editor_generation: 0,
                ssh_launcher: fixture.root().join("unused-ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompt_root: fixture.root().to_owned(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions =
                tokio::spawn(async move {
                    let folder = DesktopWorkspace::Local(project.clone());
                    requests.send(Request::Open(project.clone())).await.unwrap();
                    let prompt = snapshots
                        .wait_for(|state| matches!(&state.screen, Screen::Trust { .. }))
                        .await
                        .unwrap()
                        .screen
                        .clone();
                    let Screen::Trust { request, .. } = prompt else {
                        unreachable!()
                    };
                    requests
                        .send(Request::AnswerTrust {
                            request,
                            trusted: true,
                        })
                        .await
                        .unwrap();
                    snapshots.wait_for(|state| {
                matches!(&state.screen, Screen::Workspace { document: Some(document), .. }
                    if document.layout.is_some())
            }).await.unwrap();
                    requests
                        .send(Request::Repository {
                            folder,
                            intent: RepositoryIntent::Open,
                        })
                        .await
                        .unwrap();
                    snapshots
                        .wait_for(|state| review(state).is_some_and(|view| view.inventory_ready))
                        .await
                        .unwrap();
                    let mut worker = RepositoryWorker {
                        project,
                        requests,
                        snapshots,
                    };
                    worker.act(RepositoryAction::Worktrees).await;
                    worker
                        .worktrees("initial repository inventory", |view| {
                            view.inventory
                                .as_ref()
                                .is_some_and(|inventory| inventory.repository_present)
                        })
                        .await;
                    let outcome = check(worker).await;
                    shutdown.send_replace(true);
                    outcome
                });
            let outcome = Box::pin(owner.drive(device.workspaces())).await;
            drop(owner);
            let result = actions.await;
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
            outcome.unwrap();
            result.unwrap()
        };
    tokio::time::timeout(Duration::from_secs(35), Box::pin(run))
        .await
        .expect("native Parallel Work check did not settle")
}

fn path(linked: &LinkedWorktree) -> PathBuf {
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &linked.checkout
    else {
        panic!("expected a real ready checkout");
    };
    PathBuf::from(path)
}

#[tokio::test]
async fn cancelled_and_newly_dirty_worktrees_are_preserved_while_the_clean_sibling_archives() {
    with_repository(|mut worker| async move {
        let dirty = worker.create("dirty-later").await;
        let clean = worker.create("clean-sibling").await;
        let dirty_path = path(&dirty);
        let clean_path = path(&clean);
        let clean_tip = git(&clean_path, &["rev-parse", "HEAD"]);
        assert!(git(&clean_path, &["branch", "--show-current"]).is_empty());
        worker
            .act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
                dirty.clone(),
            )))
            .await;
        worker
            .worktrees("initial removal consent", |view| {
                view.removal_target.as_deref() == Some(&dirty)
            })
            .await;
        worker.act(RepositoryAction::CancelWorktreeRemoval).await;
        worker
            .worktrees("dismissed confirmation", |view| {
                view.removal_target.is_none()
            })
            .await;
        worker
            .act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
                dirty.clone(),
            )))
            .await;
        worker
            .act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
                dirty.clone(),
            )))
            .await;
        let confirmation = worker
            .worktrees("fresh confirmation after cancellation", |view| {
                view.removal_target.as_deref() == Some(&dirty)
            })
            .await;
        assert!(confirmation.inventory.unwrap().archives.is_empty());
        assert_eq!(
            fs::read(dirty_path.join("note.txt")).unwrap(),
            b"initial commit\n"
        );

        fs::write(
            dirty_path.join("note.txt"),
            b"edited after confirmation opened\n",
        )
        .unwrap();
        worker
            .act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
                dirty.clone(),
            )))
            .await;
        let refused = worker
            .worktrees("live dirty-checkout refusal", |view| {
                view.status.as_ref().is_some_and(|status| {
                    status.contains(
                        "Git worktree contains changes or its clean contents could not be verified",
                    )
                })
            })
            .await;
        assert!(refused.inventory.unwrap().archives.is_empty());
        assert_eq!(
            fs::read(dirty_path.join("note.txt")).unwrap(),
            b"edited after confirmation opened\n"
        );

        worker
            .act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
                clean.clone(),
            )))
            .await;
        worker
            .worktrees("independent clean confirmation", |view| {
                view.removal_target.as_deref() == Some(&clean)
            })
            .await;
        worker
            .act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
                clean.clone(),
            )))
            .await;
        let settled = worker
            .worktrees("clean checkout archive receipt", |view| {
                view.inventory.as_ref().is_some_and(|inventory| {
                    inventory.archives.iter().any(|archive| {
                        archive.registration == clean.registration
                            && archive.state == WorktreeArchiveState::Recoverable
                    })
                })
            })
            .await;
        let inventory = settled.inventory.unwrap();
        assert_eq!(inventory.archives.len(), 1);
        assert!(
            inventory
                .linked
                .iter()
                .any(|row| row.registration == dirty.registration)
        );
        assert!(
            !inventory
                .linked
                .iter()
                .any(|row| row.registration == clean.registration)
        );
        assert!(!clean_path.exists());
        let archive = inventory.archives[0].clone();
        worker
            .act(RepositoryAction::PrepareWorktreeRestore(Box::new(
                archive.clone(),
            )))
            .await;
        worker
            .worktrees("restore confirmation", |view| {
                view.restore_target.as_deref() == Some(&archive)
            })
            .await;
        worker
            .act(RepositoryAction::ConfirmWorktreeRestore(Box::new(archive)))
            .await;
        worker
            .worktrees("restored clean checkout", |view| {
                view.inventory.as_ref().is_some_and(|inventory| {
                    inventory.linked.iter().any(|row| {
                        row.registration == clean.registration && row.observation.is_some()
                    })
                })
            })
            .await;
        assert_eq!(git(&clean_path, &["rev-parse", "HEAD"]), clean_tip);
        assert_eq!(
            git(&worker.project, &["symbolic-ref", "--short", "HEAD"]),
            b"main\n"
        );
        assert_eq!(
            fs::read(worker.project.join("note.txt")).unwrap(),
            b"initial commit\n"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "gap: desktop-parallel-work-unverified-removal-warning"]
async fn a_worktree_with_unavailable_status_offers_removal_confirmation_without_touching_files() {
    let confirmation = with_repository(|mut worker| async move {
        let original = worker.create("unknown-status").await;
        let checkout = path(&original);
        let parked = worker.project.parent().unwrap().join("parked");
        fs::rename(&checkout, &parked).unwrap();
        worker.act(RepositoryAction::Worktrees).await;
        worker
            .worktrees("explicit missing checkout", |view| {
                view.inventory.as_ref().is_some_and(|inventory| {
                    inventory.linked.iter().any(|row| {
                        row.registration == original.registration
                            && matches!(row.checkout, LinkedCheckout::Missing { .. })
                    })
                })
            })
            .await;
        fs::create_dir(&checkout).unwrap();
        fs::write(checkout.join("preserve.txt"), b"unregistered bytes\n").unwrap();
        worker.act(RepositoryAction::Worktrees).await;
        let observed = worker
            .worktrees("unverified replacement checkout", |view| {
                view.inventory.as_ref().is_some_and(|inventory| {
                    inventory.linked.iter().any(|row| {
                        row.registration == original.registration
                            && row.checkout == LinkedCheckout::Unverified
                    })
                })
            })
            .await;
        let row = observed
            .inventory
            .unwrap()
            .linked
            .iter()
            .find(|row| row.registration == original.registration)
            .unwrap()
            .clone();
        assert!(row.observation.is_none());
        let snapping = worker.snapshots.borrow().canvas_snapping;
        worker
            .act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
                row.clone(),
            )))
            .await;
        // Observe an acknowledged later request, so no confirmation cannot mean
        // that the removal preparation is still waiting in the input queue.
        worker
            .requests
            .send(Request::ToggleCanvasSnapping)
            .await
            .unwrap();
        let settled = worker
            .snapshots
            .wait_for(|state| state.canvas_snapping != snapping)
            .await
            .unwrap();
        let Some(RepositorySources::Worktrees(view)) =
            review(&settled).and_then(|view| view.sources.as_ref())
        else {
            unreachable!()
        };
        assert!(view.inventory.as_ref().unwrap().archives.is_empty());
        assert_eq!(
            fs::read(checkout.join("preserve.txt")).unwrap(),
            b"unregistered bytes\n"
        );
        assert_eq!(
            fs::read(parked.join("note.txt")).unwrap(),
            b"initial commit\n"
        );
        view.removal_target.as_deref() == Some(&row)
    })
    .await;
    assert!(
        confirmation,
        "the native Worktrees controller reports an unverified checkout but offers no removal warning or confirmation"
    );
}
