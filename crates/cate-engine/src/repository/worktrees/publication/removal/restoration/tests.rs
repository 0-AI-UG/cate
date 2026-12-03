use super::super::tests::managed;
use super::*;
use crate::repository::tests::git;
use crate::repository::worktrees::open_terminal_checkout;
use std::os::unix::fs::MetadataExt;

fn quarantine(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
    cancelled: &AtomicBool,
) -> Removal {
    let authorization = prepare_removal(
        repository,
        dest,
        storage,
        creation,
        &Document::default(),
        cancelled,
    )
    .unwrap();
    finish_removal(dest, storage, creation, &authorization, cancelled).unwrap();
    find_removal(storage, creation).unwrap().unwrap()
}

#[test]
fn restores_a_clean_native_git_worktree_and_retires_its_archive_generation() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let (_, old_admission) = open_terminal_checkout(&root, &storage, &target).unwrap();
    let removal = quarantine(&repository, &dest, &storage, &creation, &cancelled);
    let selected = archive::receipt(&repository, &dest, &creation, &removal);
    let previous = selected.observation.unwrap();
    let old_live = expected_live_observation(&creation, Some(&removal)).unwrap();
    assert!(!target.exists());

    let ready = restore_verified(
        &repository,
        &dest,
        &storage,
        &creation,
        &removal,
        &cancelled,
    )
    .unwrap();
    assert!(
        matches!(&ready.checkout, LinkedCheckout::Ready { path } if native(target.as_os_str()).as_ref() == Some(path))
    );
    assert_eq!(git(&target, &["rev-parse", "HEAD"]), creation.commit);
    assert!(git(&target, &["status", "--porcelain"]).is_empty());
    assert!(git(&root, &["worktree", "list", "--porcelain"]).contains(target.to_str().unwrap()));
    assert!(
        crate::repository::worktrees::list(&root, &storage)
            .unwrap()
            .archives
            .is_empty()
    );
    let complete = find_removal(&storage, &creation).unwrap().unwrap();
    assert!(complete.phase == RemovalPhase::Restored);
    assert_eq!(
        archive::observation(&creation, &complete).unwrap(),
        previous
    );
    assert_ne!(ready.observation.as_deref(), Some(old_live.as_str()));
    let (admitted, restored_admission) = open_terminal_checkout(&root, &storage, &target).unwrap();
    let metadata = admitted.metadata().unwrap();
    assert_eq!(
        (metadata.dev(), metadata.ino()),
        creation.prepared_checkout.unwrap()
    );
    assert_eq!(old_admission, old_live);
    assert_eq!(Some(&restored_admission), ready.observation.as_ref());
    assert_eq!(
        crate::repository::worktrees::list(&root, &storage)
            .unwrap()
            .linked
            .as_slice(),
        std::slice::from_ref(&ready),
    );
    assert_eq!(
        create(&root, &storage, "managed", &creation.commit, &cancelled, id).unwrap(),
        ready,
    );

    let again = quarantine(&repository, &dest, &storage, &creation, &cancelled);
    assert!(again.generation > removal.generation);
    assert_ne!(archive::observation(&creation, &again).unwrap(), previous);
    assert_eq!(
        expected_live_observation(&creation, Some(&again)).unwrap(),
        ready.observation.unwrap()
    );
}

#[test]
fn refuses_a_modified_archive_or_competing_original_directory() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let removal = quarantine(&repository, &dest, &storage, &creation, &cancelled);
    let tree = operation_tree(&dest, &creation).unwrap();
    let archived = root.join(STAGING_CHECKOUT_PARENT).join(&tree.archived);
    let attempt = || {
        restore_verified(
            &repository,
            &dest,
            &storage,
            &creation,
            &removal,
            &cancelled,
        )
    };

    fs::write(archived.join("note"), b"new archived bytes").unwrap();
    assert_eq!(attempt().unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(
        fs::read(archived.join("note")).unwrap(),
        b"new archived bytes"
    );
    assert!(!target.exists());
    fs::write(archived.join("note"), b"committed content\n").unwrap();

    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep"), b"independent checkout").unwrap();
    assert_eq!(attempt().unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(
        fs::read(target.join("keep")).unwrap(),
        b"independent checkout"
    );
    assert_eq!(
        fs::read(archived.join("note")).unwrap(),
        b"committed content\n"
    );
}

#[test]
fn startup_requarantines_interrupted_restore_and_preserves_new_bytes() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let removal = quarantine(&repository, &dest, &storage, &creation, &cancelled);
    for both in [false, true] {
        change_phase(
            &storage,
            &creation,
            removal.generation,
            RemovalPhase::Quarantined,
            RemovalPhase::Restoring,
        )
        .unwrap();
        let tree = operation_tree(&dest, &creation).unwrap();
        if both {
            restore_names(&tree).unwrap();
            assert!(matches!(
                crate::repository::inventory(&root)
                    .unwrap()
                    .linked
                    .as_slice(),
                [LinkedWorktree {
                    checkout: LinkedCheckout::Ready { .. },
                    ..
                }]
            ));
            assert!(open_terminal_checkout(&root, &storage, &target).is_none());
            fs::write(target.join("late"), b"worktree kept after restart").unwrap();
        } else {
            tree.registration
                .live
                .publish(
                    tree.active,
                    tree.registration.archive,
                    &tree.archived,
                    tree.registration.identity,
                )
                .unwrap();
        }
        recover_all(&root, &storage, id).unwrap();
        assert!(!target.exists());
        assert!(!root.join(".git/worktrees/managed").exists());
        assert!(
            find_removal(&storage, &creation).unwrap().unwrap().phase == RemovalPhase::Quarantined
        );
        let archive = root.join(STAGING_CHECKOUT_PARENT).join(tree.archived);
        assert!(archive.join("note").is_file());
        if both {
            assert_eq!(
                fs::read(archive.join("late")).unwrap(),
                b"worktree kept after restart"
            );
        }
    }
}

const RESTORE_INTERRUPTED: i32 = 79;

#[test]
#[ignore = "subprocess entry for interrupted restore recovery"]
fn exit_after_restoring_native_names() {
    let root = PathBuf::from(std::env::var_os("CATE_RESTORE_TEST_ROOT").unwrap());
    let storage = PathBuf::from(std::env::var_os("CATE_RESTORE_TEST_STORAGE").unwrap());
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let removal = find_removal(&storage, &creation).unwrap().unwrap();
    change_phase(
        &storage,
        &creation,
        removal.generation,
        RemovalPhase::Quarantined,
        RemovalPhase::Restoring,
    )
    .unwrap();
    restore_names(&operation_tree(&dest, &creation).unwrap()).unwrap();
    // Exit before the final verification and journal seal, without unwinding.
    std::process::exit(RESTORE_INTERRUPTED);
}

#[test]
fn interrupted_restore_preserves_both_native_trees_on_a_recovery_collision() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let (creation, observation, archived) = {
        let repository = repository(&root, id).unwrap();
        let dest = Destinations::open(&repository, id, false).unwrap();
        let creation = ready_creation(&storage, "managed").unwrap();
        let removal = quarantine(&repository, &dest, &storage, &creation, &cancelled);
        let observation = archive::observation(&creation, &removal).unwrap();
        let archived = operation_tree(&dest, &creation).unwrap().archived;
        (creation, observation, archived)
    };
    git(&root, &["pack-refs", "--all"]);
    let packed_refs = root.join(".git/packed-refs");
    let retained = fs::read(&packed_refs).unwrap();

    let (_, module) = module_path!().split_once("::").unwrap();
    let interruption = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            &format!("{module}::exit_after_restoring_native_names"),
        ])
        .env_clear()
        .env("CATE_RESTORE_TEST_ROOT", &root)
        .env("CATE_RESTORE_TEST_STORAGE", &storage)
        .output()
        .unwrap();
    assert_eq!(
        interruption.status.code(),
        Some(RESTORE_INTERRUPTED),
        "{interruption:?}"
    );

    let live_registration = root.join(".git/worktrees/managed");
    let archived_checkout = root.join(STAGING_CHECKOUT_PARENT).join(&archived);
    let archived_registration = root.join(".git").join(STAGING_ADMIN_PARENT).join(archived);
    let index = fs::read(live_registration.join("index")).unwrap();
    let journal = storage.join(REMOVAL_JOURNAL);
    let interrupted = fs::read(&journal).unwrap();
    fs::create_dir(&archived_registration).unwrap();
    fs::write(archived_registration.join("keep"), b"independent directory").unwrap();

    let restart = || super::super::super::recover(&root, &storage, id);
    assert_eq!(restart().unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(fs::read(&journal).unwrap(), interrupted);
    assert_eq!(
        directory_id(&target).unwrap(),
        creation.prepared_checkout.unwrap()
    );
    assert_eq!(
        directory_id(&live_registration).unwrap(),
        creation.prepared_registration.unwrap()
    );
    assert_eq!(fs::read(live_registration.join("index")).unwrap(), index);
    assert!(!archived_checkout.exists());
    assert_eq!(
        fs::read(archived_registration.join("keep")).unwrap(),
        b"independent directory"
    );
    assert_eq!(git(&target, &["rev-parse", "HEAD"]), creation.commit);
    assert!(git(&target, &["--no-optional-locks", "status", "--porcelain"]).is_empty());

    fs::rename(&archived_registration, storage.join("kept-collision")).unwrap();
    restart().unwrap();
    assert!(!target.exists());
    assert!(!live_registration.exists());
    assert_eq!(
        fs::read(archived_registration.join("index")).unwrap(),
        index
    );
    assert_eq!(fs::read(&packed_refs).unwrap(), retained);
    let requarantined = fs::read(&journal).unwrap();
    restart().unwrap();
    assert_eq!(fs::read(journal).unwrap(), requarantined);

    let verified = archive::verify_selected(
        &root,
        &storage,
        cate_protocol::repository_rpc::VerifyWorktreeArchiveRequest {
            registration: FilePath::Utf8("managed".into()),
            observation: observation.clone(),
        },
        &cancelled,
        id,
    )
    .unwrap();
    assert_eq!(verified.observation.as_deref(), Some(observation.as_str()));
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open_archive(&repository, id).unwrap();
    let removal = find_removal(&storage, &creation).unwrap().unwrap();
    restore_verified(
        &repository,
        &dest,
        &storage,
        &creation,
        &removal,
        &cancelled,
    )
    .unwrap();
    assert_eq!(git(&target, &["rev-parse", "HEAD"]), creation.commit);
    assert!(git(&target, &["--no-optional-locks", "status", "--porcelain"]).is_empty());
    assert_eq!(fs::read(live_registration.join("index")).unwrap(), index);
    assert_eq!(fs::read(packed_refs).unwrap(), retained);
    assert_eq!(
        fs::read(storage.join("kept-collision/keep")).unwrap(),
        b"independent directory"
    );
}

#[test]
fn complete_git_objects_are_required_before_any_archive_leaves_quarantine() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let removal = quarantine(&repository, &dest, &storage, &creation, &cancelled);
    let blob = git(&root, &["rev-parse", "HEAD:note"]);
    let loose = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    fs::rename(loose, storage.join("retained-fixture-blob")).unwrap();

    assert!(
        restore_verified(
            &repository,
            &dest,
            &storage,
            &creation,
            &removal,
            &cancelled
        )
        .is_err()
    );
    assert!(!target.exists());
    assert!(!root.join(".git/worktrees/managed").exists());
    let tree = operation_tree(&dest, &creation).unwrap();
    assert_eq!(
        fs::read(
            root.join(STAGING_CHECKOUT_PARENT)
                .join(&tree.archived)
                .join("note")
        )
        .unwrap(),
        b"committed content\n",
    );
    assert!(find_removal(&storage, &creation).unwrap().unwrap().phase == RemovalPhase::Quarantined);
}
