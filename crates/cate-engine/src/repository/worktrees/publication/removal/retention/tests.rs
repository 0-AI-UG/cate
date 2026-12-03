use super::super::tests::managed;
use super::*;
use crate::repository::tests::{fixture, git};
use cate_foundation::prepare_private_directory;
use cate_protocol::repository_rpc::VerifyWorktreeArchiveRequest;

#[test]
fn gc_keeps_an_archived_detached_commit_and_restore_reopens_real_git() {
    restore_after_gc(false);
}

#[test]
fn creating_after_gc_preserves_earlier_archive_restoration() {
    restore_after_gc(true);
}

fn restore_after_gc(create_next: bool) {
    let (_fixture, root) = fixture();
    let storage = root.parent().unwrap().join("private");
    prepare_private_directory(&storage).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), "base bytes\n").unwrap();
    git(&root, &["add", "--", "note"]);
    git(&root, &["commit", "-m", "base"]);
    let base = git(&root, &["rev-parse", "HEAD"]);
    let base_tree = git(&root, &["rev-parse", "HEAD^{tree}"]);
    fs::write(root.join("note"), "archive-only bytes\n").unwrap();
    git(&root, &["commit", "-am", "archive-only commit"]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    let unrelated = git(
        &root,
        &[
            "commit-tree",
            &base_tree,
            "-p",
            &base,
            "-m",
            "orphan control",
        ],
    );
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    create(&root, &storage, "managed", &commit, &cancelled, id).unwrap();
    git(&root, &["reset", "--hard", &base]);
    git(&root, &["update-ref", "-d", "ORIG_HEAD"]);
    assert!(git(&root, &["branch", "--contains", &commit]).is_empty());

    let source = repository(&root, id).unwrap();
    let dest = Destinations::open(&source, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let authorization = prepare_removal(
        &source,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    finish_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
    let removal = find_removal(&storage, &creation).unwrap().unwrap();
    let pin = removal.pin.as_ref().unwrap();
    let ref_name = pin.name();
    assert_eq!(git(&root, &["rev-parse", &ref_name]), commit);
    assert!(!root.join(MANAGED_ROOT).join("managed").exists());
    drop((authorization, source, dest));

    git(&root, &["reflog", "expire", "--expire=now", "--all"]);
    git(&root, &["pack-refs", "--all"]);
    assert!(!root.join(".git").join(&ref_name).exists());
    git(&root, &["gc", "--prune=now"]);
    assert!(!root.join(".git/worktrees").exists());
    let archived = archives(&root, &storage).unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].state, WorktreeArchiveState::Recoverable);
    let packed_refs = root.join(".git/packed-refs");
    let before = fs::read(&packed_refs).unwrap();
    assert_eq!(
        archive::verify_selected(
            &root,
            &storage,
            verification_request(&archived[0]),
            &cancelled,
            id,
        )
        .unwrap(),
        archived[0]
    );
    assert_eq!(fs::read(packed_refs).unwrap(), before);

    if create_next {
        create(&root, &storage, "next", &base, &cancelled, id).unwrap();
        let next = root.join(MANAGED_ROOT).join("next");
        assert_eq!(git(&next, &["rev-parse", "HEAD"]), base);
    } else {
        let competing = root.join(".git/worktrees");
        let replacement = root.join(".git/replacement");
        fs::create_dir(&replacement).unwrap();
        fs::write(replacement.join("keep"), b"unrelated registration data").unwrap();
        fs::rename(&replacement, &competing).unwrap();
        let live = repository(&root, id).unwrap();
        let dest = Destinations::open_archive(&live, id).unwrap();
        assert_eq!(
            super::super::restoration::restore_verified(
                &live, &dest, &storage, &creation, &removal, &cancelled,
            )
            .unwrap_err()
            .code,
            RpcErrorCode::Conflict
        );
        assert_eq!(
            fs::read(competing.join("keep")).unwrap(),
            b"unrelated registration data"
        );
        fs::rename(&competing, &replacement).unwrap();
    }

    let refreshed = repository(&root, id).unwrap();
    let dest = Destinations::open_archive(&refreshed, id).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let orphan = gix::ObjectId::from_hex(unrelated.as_bytes()).unwrap();
    assert!(
        refreshed.repo.try_find_object(orphan).unwrap().is_none(),
        "unreachable control was pruned"
    );
    verify(&refreshed, &creation, pin).unwrap();
    assert_eq!(
        git(&root, &["show", &format!("{commit}:note")]),
        "archive-only bytes"
    );
    super::super::restoration::restore_verified(
        &refreshed, &dest, &storage, &creation, &removal, &cancelled,
    )
    .unwrap();
    let target = root.join(MANAGED_ROOT).join("managed");
    assert_eq!(git(&target, &["rev-parse", "HEAD"]), commit);
    assert!(git(&target, &["status", "--porcelain"]).is_empty());
    assert_eq!(git(&root, &["rev-parse", &ref_name]), commit);
}

#[test]
fn a_competing_packed_ref_is_never_shadowed_by_a_loose_ref() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let source = repository(&root, id).unwrap();
    let dest = Destinations::open(&source, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let _intent = prepare_removal(
        &source,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    let (mut store, mut state) = load_removals(&storage).unwrap();
    // Model a process that stopped after reserving a name before ref
    // publication, and a native Git operation that occupied that name.
    let pin = state.entries[0].pin.as_mut().unwrap();
    pin.sealed = false;
    let name = pin.name();
    store.save(&state).unwrap();
    git(&root, &["commit", "--allow-empty", "-m", "competing ref"]);
    let competitor = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["update-ref", &name, &competitor]);
    git(&root, &["pack-refs", "--all"]);

    let source = repository(&root, id).unwrap();
    assert_eq!(
        seal(&source, &dest, &storage, &creation).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(git(&root, &["rev-parse", &name]), competitor);
    assert!(!root.join(".git").join(&name).exists());
    assert!(!root.join(".git").join(format!("{name}.lock")).exists());
    assert!(target.join("note").is_file());
    assert!(root.join(".git/worktrees/managed/index").is_file());
}

#[test]
fn startup_backfills_a_legacy_archive_and_never_recreates_a_missing_sealed_pin() {
    let (_fixture, root, storage, target) = managed();
    let id = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let source = repository(&root, id).unwrap();
    let dest = Destinations::open(&source, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let authorization = prepare_removal(
        &source,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    finish_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
    let (mut store, mut state) = load_removals(&storage).unwrap();
    let original = archive::receipt(&source, &dest, &creation, &state.entries[0]);
    let existing = state.entries[0].pin.take().unwrap().name();
    store.save(&state).unwrap();
    git(&root, &["update-ref", "-d", &existing]);
    let legacy = archive::receipt(&source, &dest, &creation, &state.entries[0]);

    recover_all(&root, &storage, id).unwrap();
    let upgraded = find_removal(&storage, &creation).unwrap().unwrap();
    let pin = upgraded.pin.as_ref().unwrap();
    assert!(pin.retained());
    assert_ne!(pin.name(), existing);
    assert_eq!(git(&root, &["rev-parse", &pin.name()]), creation.commit);
    let refreshed = repository(&root, id).unwrap();
    let current = archive::receipt(&refreshed, &dest, &creation, &upgraded);
    let verify = |candidate| {
        archive::verify_selected(
            &root,
            &storage,
            verification_request(candidate),
            &cancelled,
            id,
        )
    };
    assert_eq!(upgraded.generation, state.entries[0].generation);
    assert_eq!(verify(&original).unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(verify(&legacy).unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(verify(&current).unwrap(), current);

    git(&root, &["update-ref", "-d", &pin.name()]);
    recover_all(&root, &storage, id).unwrap();
    assert!(!root.join(".git").join(pin.name()).exists());
    let refreshed = repository(&root, id).unwrap();
    let archive = archive::receipt(&refreshed, &dest, &creation, &upgraded);
    assert_eq!(archive.state, WorktreeArchiveState::Unverified);
    assert!(archive.observation.is_none());
    assert!(!target.exists());
    let tree = operation_tree(&dest, &creation).unwrap();
    assert!(
        root.join(STAGING_CHECKOUT_PARENT)
            .join(&tree.archived)
            .join("note")
            .is_file()
    );
}

fn verification_request(archive: &WorktreeArchive) -> VerifyWorktreeArchiveRequest {
    VerifyWorktreeArchiveRequest {
        registration: archive.registration.clone(),
        observation: archive.observation.clone().unwrap(),
    }
}
