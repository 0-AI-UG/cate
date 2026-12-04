#![cfg(unix)]
use cate_foundation::{ConfinedFileWriter, FileContentVersion as V, FileReplacementState as S};
use cate_test_support::TestRun;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
fn root() -> (TestRun, std::path::PathBuf) {
    let run = TestRun::new().unwrap();
    let root = fs::canonicalize(run.root()).unwrap();
    (run, root)
}
#[test]
fn actual_exchange_retains_the_preimage_preserves_mode_and_cleans_idempotently() {
    let (_run, root) = root();
    fs::write(root.join("file"), b"old").unwrap();
    fs::set_permissions(root.join("file"), fs::Permissions::from_mode(0o750)).unwrap();
    let writer = ConfinedFileWriter::open(&root).unwrap();
    let plan = writer
        .prepare(Path::new("file"), V::of(b"old"), V::of(b"new text"))
        .unwrap();
    assert_eq!(writer.observe(&plan).unwrap(), S::Absent);
    writer.stage(&plan, b"new text").unwrap();
    assert_eq!(fs::read(root.join("file")).unwrap(), b"old");
    assert_eq!(writer.observe(&plan).unwrap(), S::Staged);
    assert!(matches!(
        writer.publish(&plan).unwrap(),
        S::Published { .. }
    ));
    assert_eq!(fs::read(root.join("file")).unwrap(), b"new text");
    assert_eq!(
        fs::read(root.join(plan.staging_path()).join("replacement")).unwrap(),
        b"old"
    );
    assert_eq!(
        fs::metadata(root.join("file"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
    assert!(writer.publish(&plan).is_err());
    assert_eq!(fs::read(root.join("file")).unwrap(), b"new text");
    writer.cleanup(&plan, true).unwrap();
    writer.cleanup(&plan, true).unwrap();
    assert!(!root.join(plan.staging_path()).exists());
}

#[test]
fn committed_binary_overwrite_replaces_the_whole_file_without_leaving_a_stage() {
    let (_run, root) = root();
    let file = Path::new("blob.bin");
    let original = b"long original content";
    let bytes = [0, 1, 2, 255, 254, 128];
    fs::write(root.join(file), original).unwrap();

    let writer = ConfinedFileWriter::open(&root).unwrap();
    let plan = writer
        .prepare(file, V::of(original), V::of(&bytes))
        .unwrap();
    writer.stage(&plan, &bytes).unwrap();
    assert!(matches!(
        writer.publish(&plan).unwrap(),
        S::Published { .. }
    ));
    writer.cleanup(&plan, true).unwrap();

    assert_eq!(fs::read(root.join(file)).unwrap(), bytes);
    let entries: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["blob.bin"]);
}

#[test]
fn changed_targets_and_symlinks_never_get_truncated_or_followed() {
    let (_run, root) = root();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(root.join("private"), b"private").unwrap();
    fs::write(workspace.join("file"), b"old").unwrap();
    let writer = ConfinedFileWriter::open(&workspace).unwrap();
    let plan = writer
        .prepare(Path::new("file"), V::of(b"old"), V::of(b"new"))
        .unwrap();
    writer.stage(&plan, b"new").unwrap();
    fs::write(workspace.join("file"), b"much longer external version").unwrap();
    assert!(writer.publish(&plan).is_err());
    assert_eq!(writer.observe(&plan).unwrap(), S::Staged);
    writer.cleanup(&plan, false).unwrap();
    assert_eq!(
        fs::read(workspace.join("file")).unwrap(),
        b"much longer external version"
    );
    fs::write(workspace.join("file"), b"old").unwrap();
    let plan = writer
        .prepare(Path::new("file"), V::of(b"old"), V::of(b"new"))
        .unwrap();
    writer.stage(&plan, b"new").unwrap();
    fs::remove_file(workspace.join("file")).unwrap();
    symlink("../private", workspace.join("file")).unwrap();
    assert!(writer.publish(&plan).is_err());
    writer.cleanup(&plan, false).unwrap();
    assert_eq!(fs::read(root.join("private")).unwrap(), b"private");
    assert!(
        writer
            .prepare(Path::new("../private"), V::of(b"private"), V::of(b"bad"))
            .is_err()
    );
    assert!(
        writer
            .prepare(Path::new("file"), V::of(b"private"), V::of(b"bad"))
            .is_err()
    );
}
#[test]
fn partial_cleanup_recovers_but_unknown_artifacts_and_relocated_parents_are_retained() {
    let (_run, root) = root();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/file"), b"old").unwrap();
    let writer = ConfinedFileWriter::open(&root).unwrap();
    let plan = writer
        .prepare(Path::new("sub/file"), V::of(b"old"), V::of(b"new"))
        .unwrap();
    writer.stage(&plan, b"new").unwrap();
    writer.publish(&plan).unwrap();
    fs::remove_file(root.join(plan.staging_path()).join("replacement")).unwrap();
    writer.cleanup(&plan, true).unwrap();
    assert!(!root.join(plan.staging_path()).exists());
    let plan = writer
        .prepare(Path::new("sub/file"), V::of(b"new"), V::of(b"next"))
        .unwrap();
    writer.stage(&plan, b"next").unwrap();
    fs::write(
        root.join(plan.staging_path()).join("replacement"),
        b"unknown data",
    )
    .unwrap();
    assert!(writer.cleanup(&plan, false).is_err());
    assert_eq!(
        fs::read(root.join(plan.staging_path()).join("replacement")).unwrap(),
        b"unknown data"
    );
    fs::rename(root.join("sub"), root.join("retired")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/file"), b"other").unwrap();
    assert!(writer.publish(&plan).is_err());
    assert!(writer.cleanup(&plan, false).is_err());
    assert_eq!(fs::read(root.join("sub/file")).unwrap(), b"other");
}
#[test]
fn fifo_targets_and_forged_plans_fail_without_waiting_for_a_writer() {
    let (_run, root) = root();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("fifo"))
            .status()
            .unwrap()
            .success()
    );
    let writer = ConfinedFileWriter::open(&root).unwrap();
    assert!(
        writer
            .prepare(Path::new("fifo"), V::of(b""), V::of(b"new"))
            .is_err()
    );
    fs::write(root.join("file"), b"old").unwrap();
    let mut plan = writer
        .prepare(Path::new("file"), V::of(b"old"), V::of(b"new"))
        .unwrap();
    plan.path = b"../outside".to_vec();
    assert!(writer.stage(&plan, b"new").is_err());
    assert_eq!(fs::read(root.join("file")).unwrap(), b"old");
}

#[test]
fn recreation_refuses_competing_entries_even_when_their_contents_match() {
    let (_run, root) = root();
    let writer = ConfinedFileWriter::open(&root).unwrap();
    let target = root.join("restored");
    let plan = writer
        .prepare_recreate(Path::new("restored"), V::of(b"past"), V::of(b"draft"))
        .unwrap();
    writer.stage(&plan, b"draft").unwrap();
    fs::write(&target, b"draft").unwrap();
    assert!(writer.publish(&plan).is_err());
    assert_eq!(writer.observe(&plan).unwrap(), S::Diverged);
    assert_eq!(fs::read(&target).unwrap(), b"draft");
    assert_eq!(
        fs::read(root.join(plan.staging_path()).join("replacement")).unwrap(),
        b"draft"
    );
    fs::remove_file(&target).unwrap();
    symlink("missing", &target).unwrap();
    assert!(writer.publish(&plan).is_err());
    assert!(
        writer
            .prepare_recreate(Path::new("restored"), V::of(b"past"), V::of(b"draft"))
            .is_err()
    );
    assert_eq!(fs::read_link(&target).unwrap(), Path::new("missing"));
}

#[test]
fn create_only_publication_uses_exact_parents_and_preserves_existing_entries() {
    let (_run, root) = root();
    let writer = ConfinedFileWriter::open(&root).unwrap();
    let bytes = b"\0immutable\xff";
    writer
        .publish_new_file(Path::new("copy"), bytes, false)
        .unwrap();
    assert_eq!(fs::read(root.join("copy")).unwrap(), bytes);
    assert_eq!(
        fs::metadata(root.join("copy"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(
        writer
            .publish_new_file(Path::new("copy"), b"other", false)
            .is_err()
    );
    assert_eq!(fs::read(root.join("copy")).unwrap(), bytes);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);

    let destination = Path::new(".cate/tmp/copy");
    assert_eq!(
        writer
            .publish_new_file(destination, bytes, false)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
    assert!(!root.join(".cate").exists());
    writer.publish_new_file(destination, bytes, true).unwrap();
    assert_eq!(fs::read(root.join(destination)).unwrap(), bytes);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    assert_eq!(fs::read_dir(root.join(".cate/tmp")).unwrap().count(), 1);

    symlink(".cate", root.join("alias")).unwrap();
    assert!(
        writer
            .publish_new_file(Path::new("alias/tmp/other"), bytes, true)
            .is_err()
    );
    assert!(!root.join(".cate/tmp/other").exists());
    assert!(
        writer
            .publish_new_file(Path::new("../outside"), bytes, true)
            .is_err()
    );
}
