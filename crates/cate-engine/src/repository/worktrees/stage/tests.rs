use super::super::super::tests::{fixture, git as fixture_git};
use super::{stage as stage_repository, *};
use std::os::unix::fs::{PermissionsExt, symlink};

fn stage(
    root: &Path,
    storage: &Path,
    commit: &str,
    cancelled: &AtomicBool,
) -> Result<Stage, RpcError> {
    let source = RepositoryRead::open(root)?.ok_or_else(unverifiable)?;
    stage_repository(&source, storage, commit, cancelled)
}

#[test]
fn stages_sha1_and_sha256_checkouts_without_source_configuration_or_history() {
    for format in ["sha1", "sha256"] {
        let (_fixture, root) = fixture();
        let storage = root.parent().unwrap().join("private");
        prepare_private_directory(&storage).unwrap();
        fixture_git(
            &root,
            &["init", "-b", "main", &format!("--object-format={format}")],
        );
        fs::write(root.join(".gitattributes"), "*.txt filter=cate-fixture\n").unwrap();
        fs::write(root.join("note.txt"), "initial bytes\n").unwrap();
        fixture_git(&root, &["add", "--", ".gitattributes", "note.txt"]);
        fixture_git(&root, &["commit", "-m", "initial"]);
        let parent = fixture_git(&root, &["rev-parse", "HEAD"]);
        fs::write(root.join("note.txt"), "selected bytes\n").unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("nested/run"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(root.join("nested/run"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("note.txt", root.join("link")).unwrap();
        fixture_git(&root, &["add", "--", "note.txt", "nested/run", "link"]);
        fixture_git(&root, &["commit", "-m", "selected"]);
        let commit = fixture_git(&root, &["rev-parse", "HEAD"]);

        // The source worktree has a required filter that would fail a native
        // checkout under its configuration. The private Git child sees none.
        fixture_git(&root, &["config", "filter.cate-fixture.required", "true"]);
        fixture_git(&root, &["config", "filter.cate-fixture.smudge", "false"]);
        fixture_git(&root, &["gc", "--prune=now"]);
        fs::write(root.join("note.txt"), "uncommitted source bytes\n").unwrap();
        let source_config = fs::read(root.join(".git/config")).unwrap();

        let staged = stage(&root, &storage, &commit, &AtomicBool::new(false)).unwrap();
        let checkout = staged.checkout();
        assert_eq!(fixture_git(&checkout, &["rev-parse", "HEAD"]), commit);
        assert_eq!(
            fixture_git(&checkout, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "HEAD"
        );
        assert!(fixture_git(&checkout, &["status", "--porcelain"]).is_empty());
        assert_eq!(
            fs::read_to_string(checkout.join("note.txt")).unwrap(),
            "selected bytes\n"
        );
        assert_eq!(
            fs::read_link(checkout.join("link")).unwrap(),
            Path::new("note.txt")
        );
        assert_ne!(
            fs::metadata(checkout.join("nested/run"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert!(
            !staged
                .repository()
                .join("objects")
                .join(&parent[..2])
                .join(&parent[2..])
                .exists()
        );
        assert_eq!(
            fs::read_to_string(root.join("note.txt")).unwrap(),
            "uncommitted source bytes\n"
        );
        assert_eq!(fs::read(root.join(".git/config")).unwrap(), source_config);
        assert!(!root.join(".git/worktrees").exists());

        let staged_directory = staged.directory.clone();
        drop(staged);
        assert!(!staged_directory.exists());
    }
}

#[test]
fn cancelled_or_invalid_staging_does_not_leave_an_attempt_directory() {
    let (_fixture, root) = fixture();
    let storage = root.parent().unwrap().join("private");
    prepare_private_directory(&storage).unwrap();
    fixture_git(&root, &["init", "-b", "main"]);
    fixture_git(&root, &["commit", "--allow-empty", "-m", "initial"]);
    let commit = fixture_git(&root, &["rev-parse", "HEAD"]);

    fn failed(result: Result<Stage, RpcError>) -> RpcErrorCode {
        match result {
            Ok(_) => panic!("unexpected successful staging"),
            Err(error) => error.code,
        }
    }

    assert_eq!(
        failed(stage(&root, &storage, &commit, &AtomicBool::new(true))),
        RpcErrorCode::Gone,
    );
    assert_eq!(
        failed(stage(&root, &storage, "HEAD", &AtomicBool::new(false))),
        RpcErrorCode::InvalidRequest,
    );
    assert_eq!(
        failed(stage(&root, &root, &commit, &AtomicBool::new(false))),
        RpcErrorCode::Conflict,
    );

    let empty = stage(&root, &storage, &commit, &AtomicBool::new(false)).unwrap();
    assert!(fixture_git(&empty.checkout(), &["status", "--porcelain"]).is_empty());
    drop(empty);
    assert_eq!(fs::read_dir(storage).unwrap().count(), 0);
}

#[test]
fn startup_reclaims_an_owned_stage_after_a_pre_checkout_process_exit() {
    use crate::repository::worktrees::publication;
    use std::io::Write;

    const CHILD_STORAGE: &str = "CATE_TEST_PRE_CHECKOUT_CHILD_STORAGE";
    const TEST: &str = "repository::worktrees::stage::tests::startup_reclaims_an_owned_stage_after_a_pre_checkout_process_exit";
    const EXIT_AFTER_INIT: i32 = 73;

    if let Some(storage) = std::env::var_os(CHILD_STORAGE) {
        let stage = Stage::new(Path::new(&storage)).unwrap();
        git(
            &stage,
            GitStep::Init(gix::hash::Kind::Sha1),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(stage.repository().join("HEAD").is_file());
        assert!(!stage.checkout().exists());
        println!("worktree-stage-token {}", stage.token);
        std::io::stdout().flush().unwrap();
        std::process::exit(EXIT_AFTER_INIT);
    }

    let (_fixture, root) = fixture();
    let storage = root.with_file_name("private");
    prepare_private_directory(&storage).unwrap();
    fixture_git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), b"tracked data").unwrap();
    fixture_git(&root, &["add", "--", "note"]);
    fixture_git(&root, &["commit", "-m", "initial"]);
    let external = root.with_file_name("external");
    fixture_git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "existing",
            external.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(external.join("keep"), b"user data").unwrap();
    let refs = fixture_git(&root, &["show-ref"]);
    let worktrees = fixture_git(&root, &["worktree", "list", "--porcelain"]);

    let pre_checkout_exit = || {
        let output = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(CHILD_STORAGE, &storage)
            .args(["--exact", TEST, "--nocapture"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(EXIT_AFTER_INIT), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let token = stdout
            .lines()
            .find_map(|line| line.strip_prefix("worktree-stage-token "))
            .unwrap();
        let path = ownership::path(&storage, token);
        assert!(path.join("bare/HEAD").is_file());
        assert!(path.with_extension("owner").is_file());
        assert!(!path.join("checkout").exists());
        path
    };
    let abandoned = pre_checkout_exit();
    let replaced = pre_checkout_exit();
    let displaced = storage.join("moved-pre-checkout-stage");
    fs::rename(&replaced, &displaced).unwrap();
    fs::create_dir(&replaced).unwrap();
    fs::write(replaced.join("keep"), b"replacement data").unwrap();
    let unowned = ownership::path(&storage, &"f".repeat(32));
    fs::create_dir(&unowned).unwrap();
    fs::write(unowned.join("keep"), b"receipt-less data").unwrap();

    let identity = real_directory(&root).unwrap().unwrap();
    publication::recover(&root, &storage, identity).unwrap();
    publication::recover(&root, &storage, identity).unwrap();

    assert!(!abandoned.exists());
    assert!(!abandoned.with_extension("owner").exists());
    assert_eq!(
        fs::read(replaced.join("keep")).unwrap(),
        b"replacement data"
    );
    assert!(replaced.with_extension("owner").is_file());
    assert_eq!(
        fs::read(unowned.join("keep")).unwrap(),
        b"receipt-less data"
    );
    assert!(displaced.join("bare/HEAD").is_file());
    assert!(!storage.join("worktree-creation.json").exists());
    assert!(!root.join(".cate/worktrees").exists());
    assert_eq!(fs::read(external.join("keep")).unwrap(), b"user data");
    assert_eq!(fixture_git(&root, &["show-ref"]), refs);
    assert_eq!(
        fixture_git(&root, &["worktree", "list", "--porcelain"]),
        worktrees
    );
}
