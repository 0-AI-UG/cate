use super::*;
use crate::repository::tests::{fixture, git};
use cate_foundation::prepare_private_directory;
use cate_model::{Panel, PanelId, PanelKind, Worktree, WorktreeId, WorktreeStatus};
use cate_test_support::TestRun;

mod pull_request_fetch;

pub(super) fn managed() -> (TestRun, PathBuf, PathBuf, PathBuf) {
    let (fixture, root) = fixture();
    let storage = root.parent().unwrap().join("private");
    prepare_private_directory(&storage).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), "committed content\n").unwrap();
    git(&root, &["add", "--", "note"]);
    git(&root, &["commit", "-m", "initial"]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    create(
        &root,
        &storage,
        "managed",
        &commit,
        &AtomicBool::new(false),
        directory_id(&root).unwrap(),
    )
    .unwrap();
    let target = root.join(MANAGED_ROOT).join("managed");
    (fixture, root, storage, target)
}

#[test]
fn verified_pull_request_replays_native_generation() {
    let (fixture, root) = fixture();
    let storage = fixture.root().canonicalize().unwrap().join("private");
    prepare_private_directory(&storage).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), "committed pull request\n").unwrap();
    git(&root, &["add", "--", "note"]);
    git(&root, &["commit", "-m", "fixture pull request"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/project.git",
        ],
    );
    let commit = git(&root, &["rev-parse", "HEAD"]);
    let proof = crate::repository::pull_request::fixture_proof("owner/project", 47, &commit);
    let identity = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    prepare(
        &root,
        &storage,
        "pr-47",
        &commit,
        &cancelled,
        identity,
        Some(PullRequestCheckout {
            remote: PrRemote::Hosted {
                url: proof.git_remote(),
                credential: None,
            },
            proof: proof.clone(),
        }),
    )
    .unwrap();
    {
        let repository = repository(&root, identity).unwrap();
        let dest = Destinations::open(&repository, identity, false).unwrap();
        let (mut store, mut state) = load_creations(&storage).unwrap();
        prepare_copies(&mut store, &mut state, 0, &storage, &dest, &cancelled).unwrap();
        let intent = &state.intents[0];
        let branch = intent.pr_branch.as_ref().unwrap();
        let _lock = branch.lock(&repository, &intent.token).unwrap();
        publish_one(
            dest.registration().unwrap(),
            &dest.registration_staging,
            intent,
            intent.prepared_registration.unwrap(),
        )
        .unwrap();
        branch.publish(&repository, &intent.name, &commit).unwrap();
    }
    // Replay after the registration and ref are durable but before the journal advances.
    let (_, state) = load_creations(&storage).unwrap();
    assert!(matches!(state.intents[0].phase, Phase::Prepared));
    assert!(!root.join(MANAGED_ROOT).join("pr-47").exists());
    let (_, publication) = create_pull_request(
        &root,
        &storage,
        "pr-47",
        proof.clone(),
        &cancelled,
        identity,
    )
    .unwrap();
    let (id, record, archived) = publication
        .unwrap()
        .into_document_record(&cate_model::Document::default());
    assert!(!archived);
    assert_eq!(record.pr_number, Some(47));
    let checkout = Path::new(&record.path);
    let branch = "refs/heads/cate-pr-47";
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(checkout, &["symbolic-ref", "HEAD"]), branch);

    fs::write(checkout.join("note"), "local PR work\n").unwrap();
    git(checkout, &["add", "--", "note"]);
    git(checkout, &["commit", "-m", "edit inside PR checkout"]);
    let local_commit = git(checkout, &["rev-parse", "HEAD"]);
    assert_ne!(local_commit, commit);
    let (_, retry) = create_pull_request(
        &root,
        &storage,
        "pr-47",
        proof.clone(),
        &cancelled,
        identity,
    )
    .unwrap();
    assert_eq!(
        retry
            .unwrap()
            .into_document_record(&cate_model::Document::default()),
        (id.clone(), record.clone(), false)
    );
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), local_commit);
    assert_eq!(git(&root, &["rev-parse", "refs/heads/main"]), commit);
    assert_eq!(ready_creation(&storage, "pr-47").unwrap().commit, commit);
    assert!(create(&root, &storage, "pr-47", &commit, &cancelled, identity).is_err());
    git(
        &root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/replacement",
        ],
    );
    assert!(create_pull_request(&root, &storage, "pr-48", proof, &cancelled, identity).is_err());
    assert!(!root.join(MANAGED_ROOT).join("pr-48").exists());

    let mut replay =
        recover_document_publications(&root, &storage, identity, &Document::default()).unwrap();
    assert_eq!(
        replay
            .pop()
            .unwrap()
            .unwrap()
            .into_document_record(&cate_model::Document::default()),
        (id.clone(), record.clone(), false)
    );
    assert!(replay.is_empty());
    let repository = repository(&root, identity).unwrap();
    let dest = Destinations::open(&repository, identity, false).unwrap();
    let creation = ready_creation(&storage, "pr-47").unwrap();
    let mut document = Document::default();
    document.worktrees.insert(id.clone(), record.clone());
    assert!(
        prepare_removal(
            &repository,
            &dest,
            &storage,
            &creation,
            &document,
            &cancelled
        )
        .is_err()
    );
    assert_eq!(git(&root, &["rev-parse", branch]), local_commit);
    assert_eq!(fs::read(checkout.join("note")).unwrap(), b"local PR work\n");
    assert!(find_removal(&storage, &creation).unwrap().is_none());

    git(checkout, &["reset", "--hard", &commit]);
    let authorized = prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        &document,
        &cancelled,
    )
    .unwrap();
    finish_removal(&dest, &storage, &creation, &authorized, &cancelled).unwrap();
    drop(authorized);
    assert!(!checkout.exists());
    assert_eq!(git(&root, &["rev-parse", branch]), commit);
    let mut replay = recover_document_publications(&root, &storage, identity, &document).unwrap();
    assert_eq!(
        replay
            .pop()
            .unwrap()
            .unwrap()
            .into_document_record(&cate_model::Document::default()),
        (id.clone(), record.clone(), true)
    );
    let archived = find_removal(&storage, &creation).unwrap().unwrap();
    git(&root, &["update-ref", branch, &local_commit, &commit]);
    assert!(
        restoration::restore_verified(
            &repository,
            &dest,
            &storage,
            &creation,
            &archived,
            &cancelled,
        )
        .is_err()
    );
    assert_eq!(git(&root, &["rev-parse", branch]), local_commit);
    assert!(!checkout.exists());
    git(&root, &["update-ref", branch, &commit, &local_commit]);

    let occupied = storage.parent().unwrap().join("other-checkout");
    git(
        &root,
        &["worktree", "add", occupied.to_str().unwrap(), "cate-pr-47"],
    );
    assert!(
        restoration::restore_verified(
            &repository,
            &dest,
            &storage,
            &creation,
            &archived,
            &cancelled,
        )
        .is_err()
    );
    assert_eq!(git(&occupied, &["symbolic-ref", "HEAD"]), branch);
    assert!(!checkout.exists());
    git(&occupied, &["switch", "--detach", &commit]);

    let ready = restoration::restore_verified(
        &repository,
        &dest,
        &storage,
        &creation,
        &archived,
        &cancelled,
    )
    .unwrap();
    assert_eq!(git(checkout, &["symbolic-ref", "HEAD"]), branch);
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(&occupied, &["rev-parse", "HEAD"]), commit);
    assert_eq!(
        document_publication(&storage, &ready)
            .unwrap()
            .unwrap()
            .into_document_record(&cate_model::Document::default()),
        (id, record, false)
    );
}

#[test]
fn clean_managed_reciprocal_checkout_is_quarantined_and_kept_intact() {
    let (_fixture, root, storage, target) = managed();
    let cancelled = AtomicBool::new(false);
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let authorization = prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    finish_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
    drop(authorization);
    recover_removal(&dest, &storage, &creation).unwrap();
    assert!(!target.exists());
    assert!(!root.join(".git/worktrees/managed").exists());
    assert!(!git(&root, &["worktree", "list", "--porcelain"]).contains(target.to_str().unwrap()));
    let token = format!("removed-{}", creation.token);
    assert_eq!(
        fs::read_to_string(root.join(STAGING_CHECKOUT_PARENT).join(&token).join("note")).unwrap(),
        "committed content\n"
    );
    assert!(
        root.join(".git")
            .join(STAGING_ADMIN_PARENT)
            .join(token)
            .join("index")
            .is_file()
    );
    let (_, ledger) = load_removals(&storage).unwrap();
    assert!(ledger.entries[0].phase == RemovalPhase::Quarantined);
}

#[tokio::test]
async fn denied_checkout_inspection_preserves_ready_worktree_and_files() {
    use cate_protocol::{repository_rpc::CreateWorktreeRequest, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), b"tracked contents\n").unwrap();
    git(&root, &["add", "--", "note"]);
    git(&root, &["commit", "-m", "initial"]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    let endpoint_fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
    let config = crate::EngineConfig::new(&root, &endpoint_fixture.root().join("d")).unwrap();
    let endpoint = config.acquire_local_endpoint().unwrap();
    let guard = Arc::new(crate::PanelDocumentGuard::stateless().unwrap());
    let document = endpoint.start_document(guard).await.unwrap();
    let trust_owner = document
        .endpoint
        .clone()
        .open_trust(crate::workspace::SettingsView::defaults())
        .await
        .unwrap();
    let trust = trust_owner.handle();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let linked = trust
        .create_worktree(
            &document.handle,
            CreateWorktreeRequest {
                name: "managed".into(),
                commit,
            },
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .unwrap();
    let ready = document.handle.snapshot().await.unwrap();
    assert_eq!(ready.document.worktrees.len(), 1);
    assert_eq!(
        ready.document.worktrees.values().next().unwrap().status,
        WorktreeStatus::Ready
    );

    let storage = document.endpoint.paths().directory();
    let target = root.join(MANAGED_ROOT).join("managed");
    let admin = root.join(".git/worktrees/managed");
    let checkout_identity = directory_id(&target).unwrap();
    let admin_identity = directory_id(&admin).unwrap();
    let head = fs::read(admin.join("HEAD")).unwrap();
    let index = fs::read(admin.join("index")).unwrap();
    let refs = git(&root, &["show-ref"]);
    let creation = fs::read(storage.join(CREATION_JOURNAL)).unwrap();

    let gitfile = target.join(".git");
    let gitfile_contents = fs::read(&gitfile).unwrap();
    let old_permissions = fs::metadata(&gitfile).unwrap().permissions();
    fs::set_permissions(&gitfile, fs::Permissions::from_mode(0o000)).unwrap();
    let probe = fs::read(&gitfile);
    let removal = trust
        .remove_worktree(
            &document.handle,
            RemoveWorktreeRequest {
                registration: linked.registration,
                observation: linked.observation.unwrap(),
            },
            Arc::new(AtomicBool::new(false)),
        )
        .await;
    fs::set_permissions(&gitfile, old_permissions).unwrap();
    assert_eq!(probe.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(removal.unwrap_err().code, RpcErrorCode::Unauthorized);

    let retained = document.handle.snapshot().await.unwrap();
    assert_eq!(retained.sequence, ready.sequence);
    assert_eq!(retained.document.worktrees, ready.document.worktrees);
    assert_eq!(retained.durable_through, ready.durable_through);
    assert_eq!(directory_id(&target).unwrap(), checkout_identity);
    assert_eq!(directory_id(&admin).unwrap(), admin_identity);
    assert_eq!(fs::read(&gitfile).unwrap(), gitfile_contents);
    assert_eq!(
        fs::read(target.join("note")).unwrap(),
        b"tracked contents\n"
    );
    assert_eq!(fs::read(admin.join("HEAD")).unwrap(), head);
    assert_eq!(fs::read(admin.join("index")).unwrap(), index);
    assert_eq!(git(&root, &["show-ref"]), refs);
    assert_eq!(fs::read(storage.join(CREATION_JOURNAL)).unwrap(), creation);
    assert!(load_removals(storage).unwrap().1.entries.is_empty());

    document.handle.shutdown().await.unwrap();
    document.task.await.unwrap().unwrap();
    trust_owner.shutdown().await.unwrap();
}

#[test]
fn refuses_ignored_files_staged_changes_active_panels_and_unowned_checkouts() {
    let (_fixture, root, storage, target) = managed();
    let cancelled = AtomicBool::new(false);
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let refusal = |document: &Document| match prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        document,
        &cancelled,
    ) {
        Ok(_) => panic!("unsafe removal accepted"),
        Err(error) => error,
    };

    fs::write(root.join(".git/info/exclude"), "ignored.cache\n").unwrap();
    fs::write(target.join("ignored.cache"), "user cache").unwrap();
    assert!(git(&target, &["status", "--porcelain"]).is_empty());
    assert_eq!(refusal(&Document::default()).message, dirty().message);
    assert_eq!(
        fs::read_to_string(target.join("ignored.cache")).unwrap(),
        "user cache"
    );
    fs::remove_file(target.join("ignored.cache")).unwrap();

    fs::write(target.join("note"), "staged bytes\n").unwrap();
    git(&target, &["add", "--", "note"]);
    fs::write(target.join("note"), "committed content\n").unwrap();
    assert_eq!(refusal(&Document::default()).message, dirty().message);
    git(&target, &["reset", "--hard", "HEAD"]);

    let mut document = Document::default();
    let worktree = WorktreeId::new("worktree").unwrap();
    document.worktrees.insert(
        worktree.clone(),
        Worktree {
            path: target.to_str().unwrap().into(),
            color: "blue".into(),
            label: None,
            pr_number: None,
            status: WorktreeStatus::Ready,
        },
    );
    assert_eq!(
        require_no_document_record(&document, &target, directory_id(&target).unwrap(), None)
            .unwrap_err()
            .message,
        model_owned().message
    );
    document.panels.insert(
        PanelId::new("terminal").unwrap(),
        Panel {
            kind: PanelKind::Terminal,
            title: "active".into(),
            canvas: None,
            worktree: Some(worktree),
            fields: Default::default(),
        },
    );
    assert_eq!(refusal(&document).message, in_use().message);

    let external = root.parent().unwrap().join("external");
    git(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            external.to_str().unwrap(),
            "HEAD",
        ],
    );
    assert!(
        matches!(ready_creation(&storage, "external"), Err(error) if error.code == RpcErrorCode::Gone)
    );
    assert!(external.join("note").is_file());
    assert!(target.join("note").is_file());

    let registration = root.join(".git/worktrees/managed");
    fs::rename(&registration, root.join(".git/displaced-managed")).unwrap();
    assert_eq!(refusal(&Document::default()).code, RpcErrorCode::Conflict);
    assert!(target.join("note").is_file());
    assert!(load_removals(&storage).unwrap().1.entries.is_empty());
}

#[test]
fn interrupted_checkout_archive_restores_edits_or_preserves_both_on_collision() {
    let (_fixture, root, storage, target) = managed();
    let cancelled = AtomicBool::new(false);
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let document = Document::default();
    for collision in [false, true] {
        let authorized = prepare_removal(
            &repository,
            &dest,
            &storage,
            &creation,
            &document,
            &cancelled,
        )
        .unwrap();
        let tree = operation_tree(&dest, &creation).unwrap();
        tree.checkout.archive(&tree).unwrap();
        drop(authorized);
        let saved = root.join(STAGING_CHECKOUT_PARENT).join(&tree.archived);
        fs::write(saved.join("new-edit"), "late user edit").unwrap();

        if collision {
            fs::create_dir(&target).unwrap();
            fs::write(target.join("occupied"), "user destination").unwrap();
            assert_eq!(
                recover_removal(&dest, &storage, &creation)
                    .unwrap_err()
                    .code,
                RpcErrorCode::Conflict
            );
            assert_eq!(
                fs::read_to_string(target.join("occupied")).unwrap(),
                "user destination"
            );
            assert_eq!(
                fs::read_to_string(saved.join("new-edit")).unwrap(),
                "late user edit"
            );
        } else {
            recover_removal(&dest, &storage, &creation).unwrap();
            assert_eq!(
                fs::read_to_string(target.join("new-edit")).unwrap(),
                "late user edit"
            );
            assert!(!saved.exists());
            assert!(load_removals(&storage).unwrap().1.entries[0].phase == RemovalPhase::Restored);
            fs::remove_file(target.join("new-edit")).unwrap();
        }
        assert!(root.join(".git/worktrees/managed/index").is_file());
    }
}

#[test]
fn recovery_restores_unattested_pair_and_seals_durably_attested_pair() {
    let (_fixture, root, storage, target) = managed();
    let cancelled = AtomicBool::new(false);
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let authorization = prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    let tree = operation_tree(&dest, &creation).unwrap();
    tree.checkout.archive(&tree).unwrap();
    tree.registration.archive(&tree).unwrap();
    drop(authorization);
    recover_removal(&dest, &storage, &creation).unwrap();
    assert!(load_removals(&storage).unwrap().1.entries[0].phase == RemovalPhase::Restored);
    assert!(target.join("note").is_file());
    assert!(root.join(".git/worktrees/managed/index").is_file());

    let authorization = prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    attest_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
    drop(authorization);
    assert!(load_removals(&storage).unwrap().1.entries[0].phase == RemovalPhase::Attested);
    recover_removal(&dest, &storage, &creation).unwrap();
    assert!(load_removals(&storage).unwrap().1.entries[0].phase == RemovalPhase::Quarantined);
    assert!(!target.exists());
    assert!(
        root.join(STAGING_CHECKOUT_PARENT)
            .join(&tree.archived)
            .join("note")
            .is_file()
    );
}

#[test]
fn startup_recovers_interrupted_archive_after_git_prunes_the_registration_parent() {
    for pending in [
        RemovalPhase::Prepared,
        RemovalPhase::Attested,
        RemovalPhase::Restoring,
    ] {
        let (_fixture, root, storage, target) = managed();
        let id = directory_id(&root).unwrap();
        let cancelled = AtomicBool::new(false);
        let (original, archived_checkout, archived_registration) = {
            let repository = repository(&root, id).unwrap();
            let dest = Destinations::open(&repository, id, false).unwrap();
            let creation = ready_creation(&storage, "managed").unwrap();
            let authorization = prepare_removal(
                &repository,
                &dest,
                &storage,
                &creation,
                &Document::default(),
                &cancelled,
            )
            .unwrap();
            let tree = operation_tree(&dest, &creation).unwrap();
            match pending {
                RemovalPhase::Prepared => {
                    tree.checkout.archive(&tree).unwrap();
                    tree.registration.archive(&tree).unwrap();
                }
                RemovalPhase::Attested => {
                    attest_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
                }
                RemovalPhase::Restoring => {
                    finish_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
                    let (mut store, mut ledger) = load_removals(&storage).unwrap();
                    ledger.entries[0].phase = RemovalPhase::Restoring;
                    store.save(&ledger).unwrap();
                }
                _ => unreachable!(),
            }
            let archived_checkout = root.join(STAGING_CHECKOUT_PARENT).join(&tree.archived);
            let archived_registration = root
                .join(".git")
                .join(STAGING_ADMIN_PARENT)
                .join(&tree.archived);
            (creation, archived_checkout, archived_registration)
        };
        assert!(find_removal(&storage, &original).unwrap().unwrap().phase == pending);
        let index = fs::read(archived_registration.join("index")).unwrap();
        git(&root, &["worktree", "prune"]);
        let parent = root.join(".git/worktrees");
        assert!(!parent.exists(), "Git must prune the empty parent");
        let restart = || super::super::recover(&root, &storage, id);

        if pending == RemovalPhase::Prepared {
            fs::write(archived_checkout.join("late"), b"keep the interrupted edit").unwrap();
            fs::create_dir(&target).unwrap();
            fs::write(target.join("keep"), b"competing checkout").unwrap();
            let journal = fs::read(storage.join(REMOVAL_JOURNAL)).unwrap();
            let scope = fs::read(storage.join(CREATION_JOURNAL)).unwrap();
            assert_eq!(restart().unwrap_err().code, RpcErrorCode::Conflict);
            assert!(!parent.exists());
            assert_eq!(fs::read(storage.join(REMOVAL_JOURNAL)).unwrap(), journal);
            assert_eq!(fs::read(storage.join(CREATION_JOURNAL)).unwrap(), scope);
            assert_eq!(
                fs::read(target.join("keep")).unwrap(),
                b"competing checkout"
            );
            assert_eq!(
                fs::read(archived_registration.join("index")).unwrap(),
                index
            );
            fs::rename(&target, storage.join("kept-checkout")).unwrap();

            let saved_registration = storage.join("original-registration");
            fs::rename(&archived_registration, &saved_registration).unwrap();
            fs::create_dir(&archived_registration).unwrap();
            fs::write(archived_registration.join("keep"), b"foreign registration").unwrap();
            assert_eq!(restart().unwrap_err().code, RpcErrorCode::Conflict);
            assert!(!parent.exists());
            assert_eq!(fs::read(storage.join(REMOVAL_JOURNAL)).unwrap(), journal);
            assert_eq!(fs::read(storage.join(CREATION_JOURNAL)).unwrap(), scope);
            assert_eq!(
                fs::read(archived_registration.join("keep")).unwrap(),
                b"foreign registration"
            );
            fs::rename(&archived_registration, storage.join("kept-registration")).unwrap();
            fs::rename(saved_registration, &archived_registration).unwrap();
        }

        restart().unwrap();
        let rebound = ready_creation(&storage, "managed").unwrap();
        assert_ne!(
            rebound.scope.registration_parent,
            original.scope.registration_parent
        );
        assert_eq!(
            rebound.scope.registration_parent,
            directory_id(&parent).unwrap()
        );
        let complete = find_removal(&storage, &rebound).unwrap().unwrap();
        if pending == RemovalPhase::Prepared {
            assert!(complete.phase == RemovalPhase::Restored);
            assert_eq!(git(&target, &["rev-parse", "HEAD"]), original.commit);
            assert_eq!(
                fs::read(target.join("late")).unwrap(),
                b"keep the interrupted edit"
            );
            assert_eq!(fs::read(parent.join("managed/index")).unwrap(), index);
            assert_eq!(
                fs::read(storage.join("kept-checkout/keep")).unwrap(),
                b"competing checkout"
            );
            assert!(!archived_checkout.exists());
            assert!(!archived_registration.exists());
        } else {
            assert!(complete.phase == RemovalPhase::Quarantined);
            assert!(!target.exists());
            assert!(!parent.join("managed").exists());
            assert_eq!(
                fs::read(archived_registration.join("index")).unwrap(),
                index
            );
            assert!(archived_checkout.join("note").is_file());
        }
        let journal = fs::read(storage.join(REMOVAL_JOURNAL)).unwrap();
        restart().unwrap();
        assert_eq!(fs::read(storage.join(REMOVAL_JOURNAL)).unwrap(), journal);
    }
}

#[test]
fn document_owner_reservation_excludes_new_bindings_through_native_quarantine() {
    use crate::{DocumentGuard, EngineConfig};
    use cate_model::{
        Batch, Change, ClientId, DockId, DocumentError, Operation, PlacementTarget, WindowId,
    };
    use cate_protocol::{DocumentCommandError, DocumentMutation, OperationKey};
    use std::{
        sync::{Arc, mpsc},
        time::Duration,
    };

    struct FixtureGuard;
    impl DocumentGuard for FixtureGuard {
        fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
            Ok(())
        }
    }

    let (_fixture, root, storage, target) = managed();
    let endpoint_fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let owner = EngineConfig::new(&root, &endpoint_fixture.root().join("d"))
            .unwrap()
            .acquire_local_endpoint()
            .unwrap()
            .start_document(Arc::new(FixtureGuard))
            .await
            .unwrap();
        let handle = &owner.handle;
        let epoch = owner.endpoint.epoch().clone();
        let panel = PanelId::new("terminal").unwrap();
        let worktree = WorktreeId::new("managed").unwrap();
        let mutate = |counter, base_sequence, operations| DocumentMutation {
            epoch: epoch.clone(),
            base_sequence,
            key: OperationKey { client: ClientId::new("removal-fixture").unwrap(), counter },
            batch: Batch { operations, discard: Default::default() },
        };
        handle.apply(mutate(1, 0, vec![
            Operation::SetWorktree {
                id: worktree.clone(),
                worktree: Worktree {
                    path: target.to_str().unwrap().into(),
                    color: String::new(),
                    label: None,
                    pr_number: None,
                    status: WorktreeStatus::Ready,
                },
            },
            Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "unbound".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("fixture").unwrap(),
                },
            },
        ])).await.unwrap();

        let reservation = handle.reserve_worktree_bindings().await.unwrap();
        let (prepared, notice) = tokio::sync::oneshot::channel();
        let (continue_quarantine, resume) = mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let identity = directory_id(&root).unwrap();
            let repository = repository(&root, identity).unwrap();
            let dest = Destinations::open(&repository, identity, false).unwrap();
            let creation = ready_creation(&storage, "managed").unwrap();
            let cancelled = AtomicBool::new(false);
            let authorization = prepare_removal(
                &repository, &dest, &storage, &creation, reservation.document(), &cancelled,
            ).unwrap();
            prepared.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(10)).unwrap();
            finish_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
            drop(reservation);
        });
        tokio::time::timeout(Duration::from_secs(20), notice).await.unwrap().unwrap();
        assert!(target.join("note").is_file());
        assert!(matches!(
            handle.apply(mutate(2, 1, vec![Operation::SetPanelWorktree {
                id: panel.clone(),
                worktree: Some(worktree),
            }])).await,
            Err(DocumentCommandError::InvalidBatch(message)) if message == "worktree bindings are reserved",
        ));
        handle.apply(mutate(2, 1, vec![Operation::SetTitle {
            id: panel,
            title: "still editable".into(),
        }])).await.unwrap();
        continue_quarantine.send(()).unwrap();
        worker.await.unwrap();
        assert!(!target.exists());
        drop(handle.reserve_worktree_bindings().await.unwrap());
        owner.handle.shutdown().await.unwrap();
        owner.task.await.unwrap().unwrap();
    });
}
