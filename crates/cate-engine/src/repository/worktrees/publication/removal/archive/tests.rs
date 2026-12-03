use super::super::tests::managed;
use super::*;
use crate::repository::tests::git;
use std::os::unix::fs::PermissionsExt;

fn only(inventory: Vec<WorktreeArchive>, expected: ArchiveState) {
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].registration, FilePath::Utf8("managed".into()));
    assert_eq!(inventory[0].state, expected);
}

#[test]
fn classifies_durable_archive_and_preserves_it_when_the_original_is_occupied() {
    let (_fixture, root, storage, target) = managed();
    let cancelled = AtomicBool::new(false);
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    let read = || retained_archives(&repository, &dest, &storage).unwrap();

    assert_eq!(read().len(), 0);
    let authorization = prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    only(read(), ArchiveState::Pending);
    attest_removal(&dest, &storage, &creation, &authorization, &cancelled).unwrap();
    only(read(), ArchiveState::Pending);
    recover_removal(&dest, &storage, &creation).unwrap();
    only(read(), ArchiveState::Recoverable);
    let visible = crate::repository::worktrees::list(&root, &storage).unwrap();
    assert!(visible.linked.is_empty());
    assert!(visible.records.is_empty());
    only(visible.archives, ArchiveState::Recoverable);

    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep"), "competing checkout").unwrap();
    only(read(), ArchiveState::RestoreBlocked);
    assert_eq!(
        fs::read_to_string(target.join("keep")).unwrap(),
        "competing checkout"
    );

    let displaced = target.with_file_name("displaced-competitor");
    fs::rename(&target, &displaced).unwrap();
    git(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            target.to_str().unwrap(),
            "HEAD",
        ],
    );
    let visible = crate::repository::worktrees::list(&root, &storage).unwrap();
    assert_eq!(visible.linked.len(), 1);
    assert_eq!(
        visible.linked[0].registration,
        FilePath::Utf8("managed".into())
    );
    assert!(visible.records.is_empty());
    only(visible.archives, ArchiveState::RestoreBlocked);

    let archived = operation_tree(&dest, &creation).unwrap().archived;
    let quarantine = root.join(STAGING_CHECKOUT_PARENT);
    fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o755)).unwrap();
    only(read(), ArchiveState::Unverified);
    fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o700)).unwrap();
    let admin = root.join(".git").join(STAGING_ADMIN_PARENT).join(&archived);
    let original_index = fs::read(admin.join("index")).unwrap();
    fs::write(admin.join("index"), b"changed index").unwrap();
    only(read(), ArchiveState::Unverified);
    fs::write(admin.join("index"), original_index).unwrap();
    fs::write(admin.join("gitdir"), b"changed after quarantine\n").unwrap();
    only(read(), ArchiveState::Unverified);
    assert_eq!(
        fs::read_to_string(quarantine.join(archived).join("note")).unwrap(),
        "committed content\n"
    );
    assert_eq!(
        fs::read(admin.join("gitdir")).unwrap(),
        b"changed after quarantine\n"
    );
}

#[test]
fn restored_slots_release_only_after_exact_placement_and_malformed_journal_stays_intact() {
    let (_fixture, root, storage, target) = managed();
    let cancelled = AtomicBool::new(false);
    let id = directory_id(&root).unwrap();
    let repository = repository(&root, id).unwrap();
    let dest = Destinations::open(&repository, id, false).unwrap();
    let creation = ready_creation(&storage, "managed").unwrap();
    prepare_removal(
        &repository,
        &dest,
        &storage,
        &creation,
        &Document::default(),
        &cancelled,
    )
    .unwrap();
    recover_removal(&dest, &storage, &creation).unwrap();
    assert_eq!(
        retained_archives(&repository, &dest, &storage)
            .unwrap()
            .len(),
        0
    );
    assert!(target.join("note").is_file());

    fs::rename(&target, target.with_file_name("displaced")).unwrap();
    only(
        retained_archives(&repository, &dest, &storage).unwrap(),
        ArchiveState::Unverified,
    );

    let path = storage.join(REMOVAL_JOURNAL);
    fs::write(&path, b"corrupt journal").unwrap();
    assert!(
        matches!(retained_archives(&repository, &dest, &storage), Err(error) if error.code == RpcErrorCode::Conflict)
    );
    assert_eq!(fs::read(path).unwrap(), b"corrupt journal");
}

#[test]
fn verifies_the_exact_archive_against_its_git_tree_without_modifying_it() {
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
    drop(authorization);
    let row = find_removal(&storage, &creation).unwrap().unwrap();
    let listed = receipt(&source, &dest, &creation, &row);
    let request = VerifyWorktreeArchiveRequest {
        registration: listed.registration.clone(),
        observation: listed.observation.clone().unwrap(),
    };
    let tree = operation_tree(&dest, &creation).unwrap();
    let archived = root.join(STAGING_CHECKOUT_PARENT).join(&tree.archived);
    let pin = format!(
        "refs/cate/worktree-archive/{}",
        row.pin.as_ref().unwrap().token()
    );
    let check = || verify_selected(&root, &storage, request.clone(), &cancelled, id);
    let journal = storage.join(REMOVAL_JOURNAL);
    let original_journal = fs::read(&journal).unwrap();
    git(&root, &["pack-refs", "--all"]);
    let packed = fs::read(root.join(".git/packed-refs")).unwrap();

    assert_eq!(check().unwrap(), listed);
    assert_eq!(
        fs::read_dir(&storage)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with("worktree-stage-"))
            .count(),
        0,
    );
    assert!(!target.exists());
    assert_eq!(fs::read(&journal).unwrap(), original_journal);
    assert_eq!(fs::read(root.join(".git/packed-refs")).unwrap(), packed);

    let note = archived.join("note");
    let original = fs::read(&note).unwrap();
    let changed = b"tampered content!\n";
    assert_eq!(changed.len(), original.len());
    fs::write(&note, changed).unwrap();
    assert_eq!(check().unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(fs::read(&note).unwrap(), changed);
    fs::write(&note, original).unwrap();
    assert_eq!(check().unwrap(), listed);

    let blob = git(&root, &["rev-parse", "HEAD:note"]);
    let loose = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    let displaced = storage.join("displaced-blob");
    fs::rename(&loose, &displaced).unwrap();
    assert!(check().is_err());
    fs::rename(&displaced, &loose).unwrap();
    git(&root, &["update-ref", "-d", &pin]);
    assert_eq!(check().unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(fs::read(journal).unwrap(), original_journal);
    assert!(!target.exists());
}
