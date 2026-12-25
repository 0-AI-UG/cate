use super::{fixture, git, request, text};
use crate::repository::{RepositoryRead, branch_mutation, branches, combined, comparison, status};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        ChangeArea, ChangeKind, ChangedFile, Comparison, DiffHunk, DiffSide, FileStatus,
    },
};
use std::{
    fs,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

#[test]
fn repository_reads_work_when_the_mutation_executable_is_unavailable() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    assert!(!status::read(&root, &cancelled).unwrap().repository_present);

    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note.txt"), "working\n").unwrap();
    let read = RepositoryRead::open(&root).unwrap().unwrap();
    let absent = branch_mutation::configure_git_mutation_command(
        &read,
        Command::new(root.join("absent-git")),
    );
    let unavailable = branch_mutation::run_git_mutation_command(
        absent,
        Instant::now() + Duration::from_secs(2),
        &cancelled,
        "Git refused the fixture operation",
    )
    .unwrap_err();
    assert_eq!(unavailable.code, RpcErrorCode::Gone);
    assert_eq!(unavailable.message, "Git executable is unavailable");

    let observed = status::read(&root, &cancelled).unwrap();
    assert!(observed.repository_present);
    assert_eq!(
        observed.changes,
        [FileStatus {
            path: FilePath::Utf8("note.txt".into()),
            previous_path: None,
            area: ChangeArea::Working,
            kind: ChangeKind::Untracked,
        }]
    );
}

#[test]
fn ignored_only_changes_leave_status_clean_and_mixed_changes_report_the_source_path() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join(".gitignore"), "dist/\n").unwrap();
    git(&root, &["add", "--", ".gitignore"]);
    git(&root, &["commit", "-m", "Ignore build output"]);

    fs::create_dir(root.join("dist")).unwrap();
    fs::write(root.join("dist/a.js"), "first output").unwrap();
    fs::write(root.join("dist/b.js"), "second output").unwrap();
    assert!(status::read(&root, &cancelled).unwrap().changes.is_empty());

    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/main.ts"), "source\n").unwrap();
    let changed = status::read(&root, &cancelled).unwrap().changes;
    assert_eq!(
        changed,
        [FileStatus {
            path: FilePath::Utf8("src/main.ts".into()),
            previous_path: None,
            area: ChangeArea::Working,
            kind: ChangeKind::Untracked,
        }]
    );
}

#[test]
#[ignore = "gap: repository-review-nested-workspace"]
fn committed_review_from_a_nested_workspace_uses_repository_root_paths() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    let nested = root.join("build");
    fs::create_dir(&nested).unwrap();
    let deleted = ".agents/docs/deleted.md";
    fs::create_dir_all(root.join(".agents/docs")).unwrap();
    fs::write(root.join(deleted), "first\nsecond\n").unwrap();
    git(&root, &["add", "--", deleted]);
    git(&root, &["commit", "-m", "Add root documentation"]);
    git(&root, &["rm", "--", deleted]);
    git(&root, &["commit", "-m", "Delete root documentation"]);
    let commit = Comparison::Commit {
        id: git(&root, &["rev-parse", "HEAD"]),
    };
    let expected = [ChangedFile {
        path: FilePath::Utf8(deleted.into()),
        previous_path: None,
        kind: ChangeKind::Deleted,
    }];
    let cancelled = AtomicBool::new(false);
    assert_eq!(
        status::changed_files(&root, commit.clone(), &cancelled).unwrap(),
        expected
    );
    let root_diff = comparison::read(&root, request(commit.clone(), deleted)).unwrap();
    assert_eq!(root_diff.old, text("first\nsecond\n"));
    assert_eq!(root_diff.new, DiffSide::Missing);

    assert_eq!(
        status::changed_files(&nested, commit.clone(), &cancelled).expect(
            "committed Review should resolve the enclosing checkout from a nested workspace"
        ),
        expected
    );
    assert_eq!(
        comparison::read(&nested, request(commit, deleted)).unwrap(),
        root_diff
    );
}

#[test]
fn repository_status_selects_the_authorized_root_only() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    for name in ["docs", "assets", "nested"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    assert!(!status::read(&root, &cancelled).unwrap().repository_present);

    git(&root.join("nested"), &["init", "-b", "main"]);
    fs::write(root.join("nested/child.txt"), "child").unwrap();
    assert!(!status::read(&root, &cancelled).unwrap().repository_present);

    git(&root, &["init", "-b", "main"]);
    fs::write(root.join(".gitignore"), "nested/\n").unwrap();
    git(&root, &["add", "--", ".gitignore"]);
    git(&root, &["commit", "-m", "Ignore nested checkout"]);
    fs::write(root.join("parent.txt"), "parent").unwrap();
    let parent = status::read(&root, &cancelled).unwrap();
    assert!(parent.repository_present);
    assert_eq!(
        parent.changes,
        [FileStatus {
            path: FilePath::Utf8("parent.txt".into()),
            previous_path: None,
            area: ChangeArea::Working,
            kind: ChangeKind::Untracked,
        }]
    );
    let child = status::read(&root.join("nested"), &cancelled).unwrap();
    assert!(child.repository_present);
    assert_eq!(
        child.changes,
        [FileStatus {
            path: FilePath::Utf8("child.txt".into()),
            previous_path: None,
            area: ChangeArea::Working,
            kind: ChangeKind::Untracked,
        }]
    );
}

#[test]
fn staged_unicode_rename_retains_both_exact_paths_and_file_content() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("tracked.txt"), "rename unchanged\n").unwrap();
    git(&root, &["add", "--", "tracked.txt"]);
    git(&root, &["commit", "-m", "Original path"]);
    fs::create_dir(root.join("folder")).unwrap();
    let destination = "folder/naïve file.txt";
    git(&root, &["mv", "--", "tracked.txt", destination]);

    let changes = status::read(&root, &AtomicBool::new(false))
        .unwrap()
        .changes;
    assert_eq!(
        changes,
        [FileStatus {
            path: FilePath::Utf8(destination.into()),
            previous_path: Some(FilePath::Utf8("tracked.txt".into())),
            area: ChangeArea::Staged,
            kind: ChangeKind::Renamed,
        }]
    );
    let renamed = &changes[0];
    let diff = comparison::read(
        &root,
        cate_protocol::repository_rpc::DiffRequest {
            comparison: Comparison::Staged,
            path: renamed.path.clone(),
            previous_path: renamed.previous_path.clone(),
        },
    )
    .unwrap();
    assert_eq!(diff.old, text("rename unchanged\n"));
    assert_eq!(diff.new, diff.old);
}

#[test]
fn diff_ranges_do_not_count_a_missing_newline_as_an_extra_line() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note.txt"), "old\n").unwrap();
    git(&root, &["add", "--", "note.txt"]);
    fs::write(root.join("note.txt"), "new").unwrap();

    let diff = comparison::read(&root, request(Comparison::Working, "note.txt")).unwrap();
    assert_eq!(diff.old, text("old\n"));
    assert_eq!(diff.new, text("new"));
    assert_eq!(
        diff.hunks,
        Some(vec![DiffHunk {
            old_start: 0,
            old_end: 1,
            new_start: 0,
            new_end: 1,
        }])
    );
}

#[test]
fn detached_head_preserves_commit_identity_and_filters_whitespace_only_changes() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note.txt"), "base\n").unwrap();
    git(&root, &["add", "--", "note.txt"]);
    git(&root, &["commit", "-m", "Initial"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "--detach", &head]);
    fs::write(root.join("note.txt"), "base   \n").unwrap();

    let raw = combined::read_primary_status(&root, None, false, None, &cancelled).unwrap();
    assert_eq!(raw.head.as_deref(), Some(head.as_str()));
    assert_eq!(raw.rows.len(), 1);
    assert!(
        combined::read_primary_status(&root, None, true, None, &cancelled)
            .unwrap()
            .rows
            .is_empty()
    );
    let inventory = branches::read(&root, &cancelled).unwrap();
    assert!(inventory.current.is_none());
}
