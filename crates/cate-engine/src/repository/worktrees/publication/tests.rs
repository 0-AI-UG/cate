use super::super::super::tests::{fixture, git};
use super::*;
use cate_foundation::prepare_private_directory;
use cate_test_support::TestRun;
use std::os::unix::fs::{PermissionsExt, symlink};

mod contract_inventory;

fn repo() -> (TestRun, PathBuf, PathBuf, String) {
    let (fixture, root) = fixture();
    let storage = root.parent().unwrap().join("private");
    prepare_private_directory(&storage).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), "selected content\n").unwrap();
    fs::write(root.join("run"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(root.join("run"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("note", root.join("link")).unwrap();
    git(&root, &["add", "--", "note", "run", "link"]);
    git(&root, &["commit", "-m", "initial"]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    (fixture, root, storage, commit)
}

fn assert_ready(root: &Path, name: &str, result: LinkedWorktree) -> PathBuf {
    let target = root.join(MANAGED_ROOT).join(name);
    assert_eq!(result.registration, FilePath::Utf8(name.into()));
    assert_eq!(
        result.checkout,
        LinkedCheckout::Ready {
            path: native(target.as_os_str()).unwrap()
        }
    );
    target
}

#[test]
fn publishes_worktree_and_git_registration_and_retains_exact_ready_receipt() {
    let (_fixture, root, storage, commit) = repo();
    let identity = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    prepare(
        &root,
        &storage,
        "checkout-a",
        &commit,
        &cancelled,
        identity,
        None,
    )
    .unwrap();
    let (_, records) = load_creations(&storage).unwrap();
    let staging = stage_path(&storage, &records.intents[0]);
    let result = reconcile(&root, &storage, "checkout-a", &cancelled, identity).unwrap();
    let target = assert_ready(&root, "checkout-a", result);
    assert_eq!(git(&target, &["rev-parse", "HEAD"]), commit);
    assert!(git(&target, &["status", "--porcelain"]).is_empty());
    assert!(git(&root, &["worktree", "list", "--porcelain"]).contains(target.to_str().unwrap()));
    assert_ne!(
        fs::metadata(target.join("run"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    assert_eq!(
        fs::read_link(target.join("link")).unwrap(),
        Path::new("note")
    );
    assert!(!staging.exists());

    fs::write(target.join("note"), "user edit\n").unwrap();
    let retry = create(&root, &storage, "checkout-a", &commit, &cancelled, identity).unwrap();
    assert_ready(&root, "checkout-a", retry);
    assert_eq!(
        fs::read_to_string(target.join("note")).unwrap(),
        "user edit\n"
    );
    let (_, records) = load_creations(&storage).unwrap();
    assert!(records.intents[0].phase == Phase::Ready);
}

#[test]
fn startup_recovers_copies_and_renames_that_preceded_their_journal_receipts() {
    let (_fixture, root, storage, commit) = repo();
    let identity = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    for name in ["copy-only", "registration-only", "both"] {
        prepare(&root, &storage, name, &commit, &cancelled, identity, None).unwrap();
        let (mut store, mut records) = load_creations(&storage).unwrap();
        let index = records
            .intents
            .iter()
            .position(|entry| entry.name == name)
            .unwrap();
        let repository = repository(&root, identity).unwrap();
        let dest = Destinations::open(&repository, identity, false).unwrap();
        if name == "copy-only" {
            let intent = &records.intents[index];
            prepare_copy(
                intent,
                &storage,
                Path::new(STAGED_ADMIN_PARENT),
                intent.source_registration,
                &dest.registration_staging,
                &cancelled,
            )
            .unwrap();
        } else {
            prepare_copies(&mut store, &mut records, index, &storage, &dest, &cancelled).unwrap();
            let intent = &records.intents[index];
            publish_one(
                dest.registration().unwrap(),
                &dest.registration_staging,
                intent,
                intent.prepared_registration.unwrap(),
            )
            .unwrap();
            if name == "both" {
                records.intents[index].phase = Phase::RegistrationPublished;
                store.save(&records).unwrap();
                let intent = &records.intents[index];
                publish_one(
                    &dest.checkout,
                    &dest.checkout_staging,
                    intent,
                    intent.prepared_checkout.unwrap(),
                )
                .unwrap();
            }
        }
        drop((store, records, dest, repository));

        recover(&root, &storage, identity).unwrap();
        let target = root.join(MANAGED_ROOT).join(name);
        assert_eq!(git(&target, &["rev-parse", "HEAD"]), commit);
        assert!(git(&target, &["status", "--porcelain"]).is_empty());
        let (_, records) = load_creations(&storage).unwrap();
        assert!(records.intents[index].phase == Phase::Ready);
    }
}

#[test]
fn recovery_preserves_competing_worktree_and_refuses_rebound_anchors() {
    let (_fixture, root, storage, commit) = repo();
    let identity = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    prepare(
        &root,
        &storage,
        "collision",
        &commit,
        &cancelled,
        identity,
        None,
    )
    .unwrap();
    let target = root.join(MANAGED_ROOT).join("collision");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep"), "user-owned file").unwrap();
    assert_eq!(
        reconcile(&root, &storage, "collision", &cancelled, identity)
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        fs::read_to_string(target.join("keep")).unwrap(),
        "user-owned file"
    );
    assert!(!root.join(".git/worktrees/collision").exists());

    let parent = target.parent().unwrap();
    let displaced = parent.with_file_name("original-worktrees");
    fs::rename(parent, &displaced).unwrap();
    fs::create_dir(parent).unwrap();
    assert_eq!(
        recover(&root, &storage, identity).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert!(fs::read_dir(parent).unwrap().next().is_none());
    assert_eq!(
        fs::read_to_string(displaced.join("collision/keep")).unwrap(),
        "user-owned file"
    );
}

#[test]
#[ignore = "requires CATE_TEST_WORKTREE_OTHER_FS on a distinct mounted scratch filesystem"]
fn publishes_and_recovers_across_distinct_filesystems() {
    let (_fixture, root, _, commit) = repo();
    let other = std::env::var_os("CATE_TEST_WORKTREE_OTHER_FS")
        .map(PathBuf::from)
        .expect("supply the path to a distinct scratch mount");
    let other = other
        .canonicalize()
        .expect("scratch mount must be accessible");
    let isolated = TestRun::new_in(&other).unwrap();
    let storage = isolated.root().canonicalize().unwrap().join("private");
    prepare_private_directory(&storage).unwrap();
    let identity = directory_id(&root).unwrap();
    let storage_identity = directory_id(&storage).unwrap();
    assert_ne!(
        identity.0, storage_identity.0,
        "scratch storage must be on a different device"
    );
    let cancelled = AtomicBool::new(false);
    prepare(
        &root,
        &storage,
        "cross-device",
        &commit,
        &cancelled,
        identity,
        None,
    )
    .unwrap();
    let (mut store, mut records) = load_creations(&storage).unwrap();
    let repository = repository(&root, identity).unwrap();
    let dest = Destinations::open(&repository, identity, false).unwrap();
    assert_eq!(records.intents[0].source_registration.0, storage_identity.0);
    assert_eq!(records.intents[0].source_checkout.0, storage_identity.0);
    prepare_copies(&mut store, &mut records, 0, &storage, &dest, &cancelled).unwrap();
    let intent = &records.intents[0];
    assert_eq!(intent.prepared_checkout.unwrap().0, identity.0);
    assert_eq!(intent.prepared_registration.unwrap().0, identity.0);
    publish_one(
        dest.registration().unwrap(),
        &dest.registration_staging,
        intent,
        intent.prepared_registration.unwrap(),
    )
    .unwrap();
    drop((store, records, dest, repository));

    recover(&root, &storage, identity).unwrap();
    let result = create(
        &root,
        &storage,
        "cross-device",
        &commit,
        &cancelled,
        identity,
    )
    .unwrap();
    let target = assert_ready(&root, "cross-device", result);
    assert_eq!(git(&target, &["rev-parse", "HEAD"]), commit);
    assert!(git(&target, &["status", "--porcelain"]).is_empty());
    assert_eq!(
        fs::read_link(target.join("link")).unwrap(),
        Path::new("note")
    );
}
