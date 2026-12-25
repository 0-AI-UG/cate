use super::super::tests::{fixture, git};
use super::*;
use cate_foundation::prepare_private_directory;
use cate_test_support::TestRun;
use std::{fs, path::PathBuf};

mod legacy_repository_contract;

fn repo() -> (TestRun, PathBuf, PathBuf, PathBuf) {
    let (fixture, root) = fixture();
    let storage = root.parent().unwrap().join("state");
    let path = root.parent().unwrap().join("external");
    prepare_private_directory(&storage).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note.txt"), "workspace fixture\n").unwrap();
    git(&root, &["add", "--", "note.txt"]);
    git(&root, &["commit", "-m", "initial"]);
    git(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            path.to_str().unwrap(),
            "HEAD",
        ],
    );
    (fixture, root, storage, path)
}

fn request(root: &Path) -> AdoptWorktreeRequest {
    let linked = inventory(root).unwrap().linked.remove(0);
    AdoptWorktreeRequest {
        registration: linked.registration,
        observation: linked.observation.unwrap(),
    }
}

#[test]
fn selected_repository_read_rechecks_checkout_identity_before_reply() {
    let (_fixture, root, storage, path) = repo();
    let adoption = request(&root);
    let selection = WorktreeRepositorySelection {
        registration: adoption.registration.clone(),
        observation: adoption.observation.clone(),
    };
    adopt(&root, &storage, adoption).unwrap();
    let parked = path.with_file_name("parked");
    let transient = read_selected(&root, &storage, &selection, |repository, _| {
        assert_eq!(repository.root, path);
        fs::rename(&path, &parked).unwrap();
        fs::rename(&parked, &path).unwrap();
        Ok("discard this result after transient movement")
    });
    assert_eq!(transient.unwrap_err().code, RpcErrorCode::Conflict);
    let result = read_selected(&root, &storage, &selection, |repository, _| {
        assert_eq!(repository.root, path);
        fs::rename(&path, &parked).unwrap();
        fs::create_dir(&path).unwrap();
        fs::copy(parked.join(".git"), path.join(".git")).unwrap();
        Ok("discard this result")
    });
    assert_eq!(result.unwrap_err().code, RpcErrorCode::Conflict);
    assert_eq!(
        fs::read_to_string(parked.join("note.txt")).unwrap(),
        "workspace fixture\n"
    );
}

/// Every `git add` makes an `index.lock` beside the index, and any program
/// may add a file while Cate reads.
#[test]
fn a_read_of_a_linked_checkout_survives_git_and_others_writing_there() {
    let (_fixture, root, storage, path) = repo();
    let adoption = request(&root);
    let selection = WorktreeRepositorySelection {
        registration: adoption.registration.clone(),
        observation: adoption.observation.clone(),
    };
    adopt(&root, &storage, adoption).unwrap();
    let read = read_selected(&root, &storage, &selection, |repository, _| {
        for folder in [&repository.layout.admin, &repository.layout.common] {
            fs::write(folder.join("index.lock"), "").unwrap();
            fs::remove_file(folder.join("index.lock")).unwrap();
        }
        Ok("staged meanwhile")
    });
    assert_eq!(read.unwrap(), "staged meanwhile");
    let read = read_selected(&root, &storage, &selection, |_, _| {
        fs::write(path.join("new.txt"), "").unwrap();
        Ok("a new file")
    });
    assert_eq!(read.unwrap(), "a new file");
}

#[test]
fn selected_index_checkout_keeps_its_identity_through_git_index_writes() {
    let (_fixture, root, storage, path) = repo();
    let adoption = request(&root);
    let selection = WorktreeRepositorySelection {
        registration: adoption.registration.clone(),
        observation: adoption.observation.clone(),
    };
    assert_eq!(
        SelectedIndexCheckout::open(&root, &storage, &selection)
            .err()
            .expect("unowned worktree refused")
            .code,
        RpcErrorCode::Unauthorized
    );
    adopt(&root, &storage, adoption).unwrap();
    let selected = SelectedIndexCheckout::open(&root, &storage, &selection).unwrap();
    assert_eq!(selected.repository().unwrap().root, path);
    let lock = selected.layout.admin.join("index.lock");
    fs::write(&lock, b"prepared index fixture").unwrap();
    selected.verify().unwrap();
    fs::remove_file(lock).unwrap();
    fs::write(path.join("note.txt"), "selected working change\n").unwrap();
    git(&path, &["add", "--", "note.txt"]);
    selected.verify().unwrap();

    let parked = path.with_file_name("parked");
    fs::rename(&path, &parked).unwrap();
    fs::rename(&parked, &path).unwrap();
    assert_eq!(selected.verify().unwrap_err().code, RpcErrorCode::Conflict);
}

#[test]
fn selected_index_checkout_binds_the_durable_adoption_generation() {
    let (_fixture, root, storage, _path) = repo();
    let adoption = request(&root);
    let selection = WorktreeRepositorySelection {
        registration: adoption.registration.clone(),
        observation: adoption.observation.clone(),
    };
    adopt(&root, &storage, adoption).unwrap();
    let original = SelectedIndexCheckout::open(&root, &storage, &selection).unwrap();
    let (mut store, mut state) = load(&storage).unwrap();
    state.adopted[0].provenance.as_mut().unwrap().generation[0] ^= 1;
    store.save(&state).unwrap();

    assert_eq!(original.verify().unwrap_err().code, RpcErrorCode::Conflict);
    let renewed = SelectedIndexCheckout::open(&root, &storage, &selection).unwrap();
    assert_ne!(original.fingerprint(), renewed.fingerprint());
}

fn forget_request(root: &Path, storage: &Path) -> ForgetWorktreeRequest {
    let inventory = list(root, storage).unwrap();
    let [
        WorktreeRecord::StaleAdoption {
            registration,
            observation,
        },
    ] = inventory.records.as_slice()
    else {
        panic!(
            "expected a recoverable stale adoption: {:?}",
            inventory.records
        );
    };
    ForgetWorktreeRequest {
        registration: registration.clone(),
        observation: observation.clone(),
    }
}

#[test]
fn adoption_is_explicit_and_rechecks_the_live_reciprocal_checkout() {
    let (_fixture, root, storage, path) = repo();
    let request = request(&root);
    let discovered = list(&root, &storage).unwrap();
    assert_eq!(discovered.linked.len(), 1);
    assert!(discovered.records.is_empty());
    let gitfile = fs::read(path.join(".git")).unwrap();
    let adopted = adopt(&root, &storage, request.clone()).unwrap();
    assert_eq!(adopted, discovered.linked[0]);
    let recorded = recorded(&storage, &adopted.registration).unwrap().unwrap();
    assert!(recorded.as_str().starts_with("adopted-"), "{recorded:?}");
    assert_eq!(adopted, adopt(&root, &storage, request.clone()).unwrap());
    assert_eq!(
        list(&root, &storage).unwrap().records,
        [WorktreeRecord::Adopted {
            registration: adopted.registration,
        }]
    );
    assert_eq!(fs::read(path.join(".git")).unwrap(), gitfile);
    fs::write(path.join(".git"), "gitdir: invalid\n").unwrap();
    assert_eq!(
        adopt(&root, &storage, request.clone()).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        list(&root, &storage).unwrap().records,
        [WorktreeRecord::Stale {
            registration: request.registration,
        }]
    );
    assert_eq!(
        fs::read_to_string(path.join("note.txt")).unwrap(),
        "workspace fixture\n"
    );
}

#[test]
fn replacement_git_registration_does_not_take_over_adopted_identity() {
    let (_fixture, root, storage, path) = repo();
    let request = request(&root);
    adopt(&root, &storage, request.clone()).unwrap();
    // Preserve the old directory identities while a new Git checkout and
    // registration take the original names.
    let original_path = path.with_file_name("original-checkout");
    fs::rename(&path, &original_path).unwrap();
    let admin = root.join(".git/worktrees/external");
    let original_admin = admin.with_file_name("original-registration");
    fs::rename(&admin, &original_admin).unwrap();
    fs::write(
        original_admin.join("gitdir"),
        format!("{}/.git\n", original_path.display()),
    )
    .unwrap();
    fs::write(
        original_path.join(".git"),
        format!("gitdir: {}\n", original_admin.display()),
    )
    .unwrap();
    git(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            path.to_str().unwrap(),
            "HEAD",
        ],
    );
    assert!(admin.is_dir());
    let fresh_storage = storage.with_file_name("fresh-state");
    prepare_private_directory(&fresh_storage).unwrap();
    assert_eq!(
        adopt(&root, &fresh_storage, request.clone())
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );
    assert!(list(&root, &fresh_storage).unwrap().records.is_empty());
    assert_eq!(
        adopt(&root, &storage, request.clone()).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        list(&root, &storage).unwrap().records,
        [WorktreeRecord::Stale {
            registration: request.registration,
        }]
    );
}

#[test]
fn forgetting_an_unregistered_adoption_preserves_the_replacement_folder_and_branch() {
    let (_fixture, root, storage, path) = repo();
    git(&path, &["switch", "-c", "external-branch"]);
    let refs = git(&root, &["show-ref"]);
    let main_file = fs::read(root.join("note.txt")).unwrap();
    adopt(&root, &storage, request(&root)).unwrap();

    git(&root, &["worktree", "remove", path.to_str().unwrap()]);
    assert!(!root.join(".git/worktrees/external").exists());
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep.txt"), b"unrelated files").unwrap();
    let replacement = real_directory(&path).unwrap().unwrap();

    forget(&root, &storage, forget_request(&root, &storage)).unwrap();

    let reopened = list(&root, &storage).unwrap();
    assert!(reopened.records.is_empty());
    assert!(reopened.linked.is_empty());
    assert_eq!(real_directory(&path).unwrap(), Some(replacement));
    assert_eq!(fs::read(path.join("keep.txt")).unwrap(), b"unrelated files");
    assert_eq!(fs::read(root.join("note.txt")).unwrap(), main_file);
    assert_eq!(git(&root, &["show-ref"]), refs);
    assert!(!root.join(".git/worktrees/external").exists());
}

#[test]
fn replaced_checkout_observation_binds_the_exact_directory_and_retains_git_metadata() {
    let (_fixture, root, storage, path) = repo();
    git(&path, &["switch", "-c", "external-branch"]);
    let refs = git(&root, &["show-ref"]);
    let admin = root.join(".git/worktrees/external");
    let admin_identity = real_directory(&admin).unwrap();
    let gitdir = fs::read(admin.join("gitdir")).unwrap();
    let head = fs::read(admin.join("HEAD")).unwrap();
    adopt(&root, &storage, request(&root)).unwrap();

    let original = path.with_file_name("original-checkout");
    fs::rename(&path, &original).unwrap();
    let missing = forget_request(&root, &storage);

    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep.txt"), b"first directory").unwrap();
    let first = forget_request(&root, &storage);
    assert_ne!(first, missing);
    assert_eq!(
        forget(&root, &storage, missing).unwrap_err().code,
        RpcErrorCode::Conflict
    );

    let displaced = path.with_file_name("displaced-replacement");
    fs::rename(&path, &displaced).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep.txt"), b"second directory").unwrap();
    let replacement = real_directory(&path).unwrap();
    let second = forget_request(&root, &storage);
    assert_ne!(second, first);
    assert_eq!(
        forget(&root, &storage, first).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    forget(&root, &storage, second).unwrap();

    assert!(list(&root, &storage).unwrap().records.is_empty());
    assert_eq!(real_directory(&path).unwrap(), replacement);
    assert_eq!(
        fs::read(path.join("keep.txt")).unwrap(),
        b"second directory"
    );
    assert_eq!(
        fs::read(displaced.join("keep.txt")).unwrap(),
        b"first directory"
    );
    assert_eq!(
        fs::read(original.join("note.txt")).unwrap(),
        b"workspace fixture\n"
    );
    assert_eq!(real_directory(&admin).unwrap(), admin_identity);
    assert_eq!(fs::read(admin.join("gitdir")).unwrap(), gitdir);
    assert_eq!(fs::read(admin.join("HEAD")).unwrap(), head);
    assert_eq!(git(&root, &["show-ref"]), refs);
}

#[test]
fn malformed_adoption_records_block_reads_and_writes_without_repair() {
    use std::os::unix::fs::PermissionsExt;

    let (_fixture, root, storage, _) = repo();
    let journal = storage.join(JOURNAL);
    fs::write(&journal, b"invalid").unwrap();
    fs::set_permissions(&journal, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        list(&root, &storage).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        adopt(&root, &storage, request(&root)).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(fs::read(journal).unwrap(), b"invalid");
}

#[test]
fn terminal_links_into_an_adopted_worktree_name_its_checkout() {
    let (_fixture, root, storage, path) = repo();
    let file = path.join("note.txt").canonicalize().unwrap();
    // An unowned linked checkout is not a link target.
    assert!(linked_checkout_file(&root, &storage, &file).is_none());
    let adoption = request(&root);
    adopt(&root, &storage, adoption.clone()).unwrap();
    let (selection, relative) = linked_checkout_file(&root, &storage, &file).unwrap();
    assert_eq!(selection.registration, adoption.registration);
    assert_eq!(selection.observation, adoption.observation);
    assert_eq!(relative, FilePath::Utf8("note.txt".into()));
    // The workspace's own files stay outside every linked checkout.
    let own = root.join("note.txt").canonicalize().unwrap();
    assert!(linked_checkout_file(&root, &storage, &own).is_none());
}
