use super::{branches, combined, comparison, history, status, status::MAX_CHANGES};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        Branch, BranchComparisonRequest, BranchComparisonSelection, ChangeArea, ChangeKind,
        ChangedFile, Comparison, DiffHunk, DiffLineCounts, DiffRequest, DiffSide, HistoryRequest,
        MAX_BRANCHES, MAX_DIFF_SIDE_BYTES, MAX_HISTORY_PAGE, StatusCursor,
    },
};
use cate_test_support::TestRun;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

#[path = "tests/legacy_repository_runtime.rs"]
mod legacy_repository_runtime;

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub(super) fn fixture() -> (TestRun, PathBuf) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap().join("repo");
    fs::create_dir(&root).unwrap();
    (fixture, root)
}

fn request(comparison: Comparison, path: &str) -> DiffRequest {
    DiffRequest {
        comparison,
        path: FilePath::Utf8(path.into()),
        previous_path: None,
    }
}

fn text(content: &str) -> DiffSide {
    DiffSide::Text {
        text: content.into(),
    }
}

#[test]
fn monitor_fingerprint_tracks_working_bytes_and_staged_objects_with_the_same_status() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    let path = root.join("note.txt");
    fs::write(&path, b"initial content\n").unwrap();
    git(&root, &["add", "--", "note.txt"]);
    git(&root, &["commit", "-m", "initial"]);

    fs::write(&path, b"one!\n").unwrap();
    let first = status::observe(&root, None, &cancelled).unwrap();
    fs::write(&path, b"two!\n").unwrap();
    let second = status::observe(&root, None, &cancelled).unwrap();
    assert_eq!(first.status, second.status);
    assert_ne!(first.content, second.content);

    git(&root, &["add", "--", "note.txt"]);
    let first = status::observe(&root, None, &cancelled).unwrap();
    fs::write(&path, b"new!\n").unwrap();
    git(&root, &["add", "--", "note.txt"]);
    let second = status::observe(&root, None, &cancelled).unwrap();
    assert_eq!(first.status, second.status);
    assert_ne!(first.content, second.content);
    assert_eq!(
        second.content,
        status::observe(&root, None, &cancelled).unwrap().content
    );
}

#[test]
fn changed_files_list_immutable_comparisons_and_select_lazy_renamed_diffs() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    fs::create_dir(root.join("docs")).unwrap();
    for (path, content) in [
        ("docs/old-note", "moved without editing\n"),
        ("edited", "before\n"),
        ("removed", "removed\n"),
        ("type", "regular\n"),
    ] {
        fs::write(root.join(path), content).unwrap();
    }
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "initial"]);
    let old = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["mv", "docs/old-note", "docs/new-note"]);
    fs::write(root.join("edited"), "after\n").unwrap();
    fs::write(root.join("added"), "new\n").unwrap();
    fs::remove_file(root.join("removed")).unwrap();
    fs::remove_file(root.join("type")).unwrap();
    symlink("added", root.join("type")).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "changed files"]);
    let new = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("working-only"), "outside the commits\n").unwrap();
    let root_commit = Comparison::Commit { id: old.clone() };
    let direct = Comparison::Commit { id: new.clone() };
    let pair = Comparison::Commits { old, new };
    let row = |path: &str, previous: Option<&str>, kind| ChangedFile {
        path: FilePath::Utf8(path.into()),
        previous_path: previous.map(|path| FilePath::Utf8(path.into())),
        kind,
    };
    let files = status::changed_files(&root, pair.clone(), &cancelled).unwrap();
    assert_eq!(
        status::changed_files(&root, direct, &cancelled).unwrap(),
        files
    );
    assert_eq!(
        status::changed_files(&root, root_commit.clone(), &cancelled).unwrap(),
        [
            row("docs/old-note", None, ChangeKind::Added),
            row("edited", None, ChangeKind::Added),
            row("removed", None, ChangeKind::Added),
            row("type", None, ChangeKind::Added),
        ]
    );
    let initial_diff = comparison::read(
        &root,
        DiffRequest {
            comparison: root_commit.clone(),
            path: FilePath::Utf8("edited".into()),
            previous_path: None,
        },
    )
    .unwrap();
    assert_eq!(initial_diff.old, DiffSide::Missing);
    assert_eq!(
        initial_diff.new,
        DiffSide::Text {
            text: "before\n".into()
        }
    );
    assert_eq!(
        files,
        [
            row("added", None, ChangeKind::Added),
            row("docs/new-note", Some("docs/old-note"), ChangeKind::Renamed),
            row("edited", None, ChangeKind::Modified),
            row("removed", None, ChangeKind::Deleted),
            row("type", None, ChangeKind::TypeChanged),
        ]
    );

    let counts = |comparison| {
        status::changed_files_with(&root, None, comparison, &cancelled)
            .unwrap()
            .counts
            .into_iter()
            .map(|counts| counts.map(|counts| (counts.additions, counts.deletions)))
            .collect::<Vec<_>>()
    };
    // A link has no text.
    let expected = [Some((1, 0)), Some((0, 0)), Some((1, 1)), Some((0, 1)), None];
    assert_eq!(counts(pair.clone()), expected);
    assert_eq!(counts(root_commit.clone()), [Some((1, 0)); 4]);

    let renamed = &files[1];
    let diff = comparison::read(
        &root,
        DiffRequest {
            comparison: pair.clone(),
            path: renamed.path.clone(),
            previous_path: renamed.previous_path.clone(),
        },
    )
    .unwrap();
    assert_eq!(diff.old, text("moved without editing\n"));
    assert_eq!(diff.new, diff.old);
    assert_eq!(
        status::changed_files(&root, pair, &AtomicBool::new(true))
            .unwrap_err()
            .code,
        RpcErrorCode::Gone
    );
}

#[test]
fn changed_files_apply_independent_limits_to_each_comparison() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "initial"]);
    let old = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("staged"), "staged version\n").unwrap();
    git(&root, &["add", "staged"]);
    fs::write(root.join("staged"), "working version\n").unwrap();
    let staged = status::changed_files(&root, Comparison::Staged, &cancelled).unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].kind, ChangeKind::Added);
    let working = status::changed_files(&root, Comparison::Working, &cancelled).unwrap();
    assert_eq!(working.len(), 1);
    assert_eq!(working[0].kind, ChangeKind::Modified);
    assert_eq!(working[0].path, staged[0].path);

    for index in 0..MAX_CHANGES {
        fs::write(root.join(format!("extra-{index}")), "").unwrap();
    }
    let list =
        status::changed_files_with(&root, None, Comparison::Working, &AtomicBool::new(false))
            .unwrap();
    assert!(list.truncated);
    assert_eq!(list.files.len(), MAX_CHANGES);
    assert_eq!(
        status::changed_files(&root, Comparison::Staged, &cancelled).unwrap(),
        staged
    );
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "too many paths"]);
    let new = git(&root, &["rev-parse", "HEAD"]);
    let list =
        status::changed_files_with(&root, None, Comparison::Commits { old, new }, &cancelled)
            .unwrap();
    assert!(list.truncated);
    assert_eq!(list.files.len(), MAX_CHANGES);
}

#[test]
fn branch_inventory_captures_packed_tips_and_checkout_identity() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    assert!(
        !branches::read(&root, &cancelled)
            .unwrap()
            .repository_present
    );
    git(&root, &["init", "-b", "main"]);
    let main = FilePath::Utf8("refs/heads/main".into());
    let unborn = branches::read(&root, &cancelled).unwrap();
    assert_eq!(unborn.current, Some(main.clone()));
    assert_eq!(unborn.head, None);
    assert!(unborn.branches.is_empty());

    git(&root, &["commit", "--allow-empty", "-m", "initial"]);
    let initial = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["branch", "topic"]);
    git(&root, &["commit", "--allow-empty", "-m", "main moved"]);
    let main_tip = git(&root, &["rev-parse", "HEAD"]);
    git(
        &root,
        &["update-ref", "refs/remotes/origin/topic", &initial],
    );
    git(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/topic",
        ],
    );
    git(&root, &["tag", "tag"]);
    git(&root, &["pack-refs", "--all"]);
    let inventory = branches::read(&root, &cancelled).unwrap();
    assert_eq!(inventory.current, Some(main.clone()));
    assert_eq!(inventory.head, Some(main_tip.clone()));
    assert_eq!(
        inventory.branches,
        [
            Branch {
                name: main,
                commit: main_tip,
                remote: false
            },
            Branch {
                name: FilePath::Utf8("refs/heads/topic".into()),
                commit: initial.clone(),
                remote: false
            },
            Branch {
                name: FilePath::Utf8("refs/remotes/origin/topic".into()),
                commit: initial.clone(),
                remote: true
            }
        ],
    );
    git(&root, &["checkout", "--detach", &initial]);
    let detached = branches::read(&root, &cancelled).unwrap();
    assert_eq!(detached.current, None);
    assert_eq!(detached.head, Some(initial));
    assert_eq!(detached.branches, inventory.branches);
}

#[test]
fn branch_comparisons_use_immutable_tips_and_bound_visible_ancestry() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("note"), "root content\n").unwrap();
    git(&root, &["add", "note"]);
    git(&root, &["commit", "-m", "initial"]);
    let initial = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["branch", "topic"]);
    fs::write(root.join("note"), "main content\n").unwrap();
    git(&root, &["commit", "-am", "main"]);
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "topic"]);
    fs::write(root.join("note"), "topic content\n").unwrap();
    git(&root, &["commit", "-am", "topic"]);
    let target = git(&root, &["rev-parse", "HEAD"]);
    let selection = BranchComparisonRequest {
        base: base.clone(),
        target: target.clone(),
    };
    git(
        &root,
        &["commit", "--allow-empty", "-m", "topic moved again"],
    );

    let resolved = branches::compare(&root, selection.clone(), &cancelled).unwrap();
    assert_eq!(
        resolved,
        BranchComparisonSelection {
            old: initial,
            new: target.clone()
        }
    );
    let diff = comparison::read(
        &root,
        request(
            Comparison::Commits {
                old: resolved.old,
                new: resolved.new,
            },
            "note",
        ),
    )
    .unwrap();
    assert_eq!(diff.old, text("root content\n"));
    assert_eq!(diff.new, text("topic content\n"));

    assert_eq!(
        branches::compare(
            &root,
            BranchComparisonRequest {
                base: target.clone(),
                target: target.clone()
            },
            &cancelled
        )
        .unwrap(),
        BranchComparisonSelection {
            old: target.clone(),
            new: target
        },
    );
    let invalid = branches::compare(
        &root,
        BranchComparisonRequest {
            base: "main".into(),
            ..selection.clone()
        },
        &cancelled,
    )
    .unwrap_err();
    assert_eq!(invalid.code, RpcErrorCode::InvalidRequest);
    let interrupted =
        branches::compare(&root, selection.clone(), &AtomicBool::new(true)).unwrap_err();
    assert_eq!(interrupted.code, RpcErrorCode::Cancelled);

    fs::write(root.join(".git/shallow"), format!("{base}\n")).unwrap();
    let shallow = branches::compare(&root, selection, &cancelled).unwrap_err();
    assert_eq!(shallow.code, RpcErrorCode::Gone);
}

#[test]
fn branch_inventory_rejects_excessive_loose_ref_sizes() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "initial"]);
    let heads = root.join(".git/refs/heads");
    let oversized = heads.join("oversized");
    fs::write(&oversized, "0".repeat(4097)).unwrap();
    assert_eq!(
        branches::read(&root, &cancelled).unwrap_err().code,
        RpcErrorCode::ResourceExhausted,
    );
    fs::remove_file(oversized).unwrap();
}

#[test]
fn the_newest_branches_come_first_and_a_large_repository_loses_only_the_oldest() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    let commit = |day: u32| {
        let tree = git(&root, &["mktree"]);
        let date = format!("2026-01-{day:02}T00:00:00Z");
        let output = Command::new("/usr/bin/git")
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs([
                ("GIT_AUTHOR_NAME", "Fixture"),
                ("GIT_AUTHOR_EMAIL", "fixture@example.invalid"),
                ("GIT_COMMITTER_NAME", "Fixture"),
                ("GIT_COMMITTER_EMAIL", "fixture@example.invalid"),
            ])
            .env("GIT_AUTHOR_DATE", "2026-02-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", &date)
            .args(["commit-tree", &tree, "-m", &date])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let [old, middle, new] = [1, 2, 3].map(commit);
    git(&root, &["update-ref", "refs/heads/main", &old]);
    git(&root, &["update-ref", "refs/heads/a-middle", &middle]);
    git(&root, &["update-ref", "refs/heads/z-new", &new]);
    git(&root, &["update-ref", "refs/remotes/origin/new", &new]);
    let names = || {
        let inventory = branches::read(&root, &cancelled).unwrap();
        inventory
            .branches
            .into_iter()
            .map(|branch| match branch.name {
                FilePath::Utf8(name) => name,
                name => panic!("{name:?}"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(),
        [
            "refs/heads/z-new",
            "refs/remotes/origin/new",
            "refs/heads/a-middle",
            "refs/heads/main",
        ]
    );
    let mut packed = String::from("# pack-refs with: peeled fully-peeled sorted \n");
    for index in 0..MAX_BRANCHES {
        packed += &format!("{middle} refs/heads/fixture-{index:05}\n");
    }
    fs::write(root.join(".git/packed-refs"), packed).unwrap();
    let names = names();
    assert_eq!(names.len(), MAX_BRANCHES);
    assert_eq!(names[0], "refs/heads/z-new");
    assert!(names.contains(&"refs/heads/fixture-00600".into()));
    assert_eq!(names.last().unwrap(), "refs/heads/main", "the current one");
}

#[test]
fn history_pages_checkout_merges_and_rejects_stale_cursors() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    let request = HistoryRequest {
        limit: 1,
        cursor: None,
    };
    let absent = history::read(&root, request.clone(), &cancelled).unwrap();
    assert!(!absent.repository_present);
    assert_eq!(absent.head, None);

    git(&root, &["init", "-b", "main"]);
    let unborn = history::read(&root, request.clone(), &cancelled).unwrap();
    assert!(unborn.repository_present);
    assert!(unborn.commits.is_empty());
    git(&root, &["commit", "--allow-empty", "-m", "base"]);
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-b", "topic"]);
    git(&root, &["commit", "--allow-empty", "-m", "topic"]);
    let topic = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "main"]);
    let main = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["merge", "--no-ff", "-m", "merge topic", "topic"]);

    let page = history::read(&root, request.clone(), &cancelled).unwrap();
    let merge = &page.commits[0];
    assert_eq!(page.head.as_ref(), Some(&merge.hash));
    assert_eq!(merge.hash, git(&root, &["rev-parse", "HEAD"]));
    assert_eq!(merge.title, "merge topic");
    assert_eq!(merge.parents, [main.clone(), topic.clone()]);
    assert_eq!(merge.author_name, "Cate Fixture");
    assert_eq!(merge.author_email, "fixture@example.invalid");
    assert!(!merge.shallow);
    assert!(!page.truncated);
    let cursor = page.next.unwrap();
    let second = HistoryRequest {
        limit: MAX_HISTORY_PAGE,
        cursor: Some(cursor),
    };
    let rest = history::read(&root, second.clone(), &cancelled).unwrap();
    let hashes: std::collections::BTreeSet<_> =
        rest.commits.into_iter().map(|commit| commit.hash).collect();
    assert_eq!(hashes, [main, topic, base].into_iter().collect());
    assert!(rest.next.is_none());

    git(&root, &["commit", "--allow-empty", "-m", "new head"]);
    assert_eq!(
        history::read(&root, second, &cancelled).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        history::read(&root, request.clone(), &AtomicBool::new(true))
            .unwrap_err()
            .code,
        RpcErrorCode::Cancelled
    );
    assert_eq!(
        history::read(
            &root,
            HistoryRequest {
                limit: MAX_HISTORY_PAGE + 1,
                ..request
            },
            &cancelled,
        )
        .unwrap_err()
        .code,
        RpcErrorCode::InvalidRequest
    );
}

#[test]
fn history_stops_at_shallow_commits_and_rejects_boundary_changes() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "unavailable"]);
    let old = git(&root, &["rev-parse", "HEAD"]);
    git(
        &root,
        &["commit", "--allow-empty", "-m", "shallow boundary"],
    );
    let shallow = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["commit", "--allow-empty", "-m", &"界".repeat(400)]);

    let first = HistoryRequest {
        limit: 1,
        cursor: None,
    };
    let page = history::read(&root, first.clone(), &cancelled).unwrap();
    assert_eq!(page.commits[0].title, "界".repeat(256));
    let continuation = HistoryRequest {
        limit: MAX_HISTORY_PAGE,
        cursor: page.next,
    };

    fs::write(root.join(".git/shallow"), format!("{shallow}\n")).unwrap();
    assert_eq!(
        history::read(&root, continuation, &cancelled)
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );
    let page = history::read(
        &root,
        HistoryRequest {
            limit: MAX_HISTORY_PAGE,
            ..first.clone()
        },
        &cancelled,
    )
    .unwrap();
    assert_eq!(page.commits.len(), 2);
    assert_eq!(page.commits[1].hash, shallow);
    assert_eq!(page.commits[1].parents, [old]);
    assert!(page.commits[1].shallow);
    assert!(page.next.is_none());

    // A symlink in Git metadata must not expose an outside shallow file.
    fs::rename(root.join(".git/shallow"), root.join("external-boundary")).unwrap();
    symlink(root.join("external-boundary"), root.join(".git/shallow")).unwrap();
    assert_eq!(
        history::read(&root, first, &cancelled).unwrap_err().code,
        RpcErrorCode::Conflict
    );
}

#[test]
fn status_separates_staged_working_untracked_and_exact_moves() {
    let (_fixture, root) = fixture();
    assert!(
        !status::read(&root, &AtomicBool::new(false))
            .unwrap()
            .repository_present
    );
    git(&root, &["init", "-b", "main"]);
    let unborn = status::read(&root, &AtomicBool::new(false)).unwrap();
    assert!(unborn.repository_present);
    assert_eq!(unborn.head, None);
    fs::write(root.join("tracked.txt"), "old\n").unwrap();
    fs::write(root.join("move.txt"), "rename me\n").unwrap();
    fs::write(root.join(".gitignore"), "hidden\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "first"]);
    git(&root, &["mv", "move.txt", "moved.txt"]);
    fs::write(root.join("tracked.txt"), "staged\n").unwrap();
    git(&root, &["add", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), "edited\n").unwrap();
    fs::write(root.join("untracked"), "").unwrap();
    fs::write(root.join("hidden"), "").unwrap();
    // If the status read had used repository-defined clean filters, this
    // deliberately failing required filter would make the operation fail.
    fs::write(root.join(".gitattributes"), "tracked.txt filter=test\n").unwrap();
    git(&root, &["config", "filter.test.clean", "false"]);
    git(&root, &["config", "filter.test.required", "true"]);
    let snapshot = status::read(&root, &AtomicBool::new(false)).unwrap();
    assert_eq!(snapshot.head, Some(git(&root, &["rev-parse", "HEAD"])));
    let has = |path: &str, area, kind| {
        snapshot.changes.iter().any(|row| {
            row.path == FilePath::Utf8(path.into()) && row.area == area && row.kind == kind
        })
    };
    assert!(has("tracked.txt", ChangeArea::Staged, ChangeKind::Modified));
    assert!(has(
        "tracked.txt",
        ChangeArea::Working,
        ChangeKind::Modified
    ));
    assert!(has("untracked", ChangeArea::Working, ChangeKind::Untracked));
    assert!(
        !snapshot
            .changes
            .iter()
            .any(|row| row.path == FilePath::Utf8("hidden".into()))
    );
    let renamed = snapshot
        .changes
        .iter()
        .find(|row| row.kind == ChangeKind::Renamed)
        .unwrap();
    assert_eq!(renamed.path, FilePath::Utf8("moved.txt".into()));
    assert_eq!(
        renamed.previous_path,
        Some(FilePath::Utf8("move.txt".into()))
    );
}

#[test]
fn diff_uses_the_requested_index_working_and_commit_sides() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("tracked"), "first\nkeep\n").unwrap();
    git(&root, &["add", "tracked"]);
    assert_eq!(
        comparison::read(&root, request(Comparison::Staged, "tracked"))
            .unwrap()
            .old,
        DiffSide::Missing
    );
    git(&root, &["commit", "-m", "first"]);
    let old = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("tracked"), "second\nkeep\n").unwrap();
    git(&root, &["add", "tracked"]);
    fs::write(root.join("tracked"), "second\nchange\n").unwrap();
    let staged = comparison::read(&root, request(Comparison::Staged, "tracked")).unwrap();
    assert_eq!(staged.old, text("first\nkeep\n"));
    assert_eq!(staged.new, text("second\nkeep\n"));
    assert_eq!(
        staged.hunks,
        Some(vec![DiffHunk {
            old_start: 0,
            old_end: 1,
            new_start: 0,
            new_end: 1
        }])
    );
    let working = comparison::read(&root, request(Comparison::Working, "tracked")).unwrap();
    assert_eq!(working.old, staged.new);
    assert_eq!(working.new, text("second\nchange\n"));

    git(&root, &["mv", "tracked", "renamed"]);
    git(&root, &["commit", "-m", "second"]);
    let new = git(&root, &["rev-parse", "HEAD"]);
    let committed = comparison::read(
        &root,
        DiffRequest {
            previous_path: Some(FilePath::Utf8("tracked".into())),
            ..request(Comparison::Commits { old, new }, "renamed")
        },
    )
    .unwrap();
    assert_eq!(committed, staged);
    let bad_commit = request(
        Comparison::Commits {
            old: "HEAD~1".into(),
            new: "HEAD".into(),
        },
        "renamed",
    );
    assert_eq!(
        comparison::read(&root, bad_commit).unwrap_err().code,
        RpcErrorCode::InvalidRequest
    );
}

#[test]
fn reads_preserve_bounds_types_and_confined_paths() {
    let (fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("binary"), b"a\0b").unwrap();
    fs::write(root.join("large"), vec![b'a'; MAX_DIFF_SIDE_BYTES + 1]).unwrap();
    git(&root, &["add", "."]);
    assert_eq!(
        comparison::read(&root, request(Comparison::Staged, "binary"))
            .unwrap()
            .new,
        DiffSide::Binary
    );
    assert_eq!(
        comparison::read(&root, request(Comparison::Staged, "large"))
            .unwrap()
            .new,
        DiffSide::TooLarge
    );
    assert_eq!(
        comparison::read(&root, request(Comparison::Working, "large"))
            .unwrap()
            .new,
        DiffSide::TooLarge
    );
    fs::write(fixture.root().join("outside"), "secret").unwrap();
    symlink(fixture.root().join("outside"), root.join("link")).unwrap();
    let link = comparison::read(&root, request(Comparison::Working, "link")).unwrap();
    assert_eq!(link.new, DiffSide::Unsupported);
    assert_eq!(link.hunks, None);
    for path in ["../outside", ".git/HEAD", "dir//file", "dir/./file"] {
        assert_eq!(
            comparison::read(&root, request(Comparison::Working, path))
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidRequest
        );
    }
    for n in 0..=MAX_CHANGES {
        fs::write(root.join(format!("untracked-{n}")), "").unwrap();
    }
    let listed = status::read(&root, &AtomicBool::new(false)).unwrap();
    assert!(listed.truncated);
    assert_eq!(listed.changes.len(), MAX_CHANGES);
}

#[test]
fn the_changes_list_comes_in_pages_of_one_unchanged_list() {
    let (_fixture, root) = fixture();
    let cancelled = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("large"), "line\n".repeat(20_000)).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "initial"]);
    fs::write(root.join("large"), "line\n".repeat(20_001)).unwrap();
    for index in 10..29 {
        fs::write(root.join(format!("new-{index}")), "one\ntwo\n").unwrap();
    }
    let page = |after: Option<&StatusCursor>| {
        combined::read_primary_status(&root, None, false, after, &cancelled)
    };

    let first = page(None).unwrap();
    assert!(first.valid());
    let branch = first.position.clone().unwrap().branch;
    assert_eq!(branch, Some(FilePath::Utf8("refs/heads/main".into())));
    let mut rows = first.rows;
    let mut next = first.next;
    let cursor = next.clone();
    while let Some(after) = next {
        let following = page(Some(&after)).unwrap();
        assert!(following.valid());
        assert_eq!(following.position, None);
        rows.extend(following.rows);
        next = following.next;
    }
    let paths: Vec<_> = rows.iter().map(|row| row.index_path.clone()).collect();
    let expected: Vec<_> = std::iter::once("large".to_owned())
        .chain((10..29).map(|index| format!("new-{index}")))
        .map(FilePath::Utf8)
        .collect();
    assert_eq!(paths, expected);
    // Also files that are too large for an ordinary diff have their counts.
    for (row, additions) in rows
        .iter()
        .zip(std::iter::once(1).chain(std::iter::repeat(2)))
    {
        assert_eq!(
            row.net,
            Some(DiffLineCounts {
                additions,
                deletions: 0
            })
        );
    }

    fs::write(root.join("another"), "").unwrap();
    assert_eq!(
        page(cursor.as_ref()).unwrap_err().code,
        RpcErrorCode::Conflict
    );
}

fn tracked(
    path: &str,
    blocks: &super::patch::Blocks,
    captured: &super::patch_history::Captured,
) -> super::patch_history::Tracked {
    super::patch_history::Tracked {
        key: (1, 0),
        path: path.into(),
        old_path: None,
        checkout: captured.checkout.clone(),
        blocks: std::sync::Arc::new(blocks.clone()),
        created_at: Some(0),
        base: captured.base.clone(),
        commit: None,
    }
}

#[test]
fn matching_commit_accepts_a_workspace_opened_at_a_linked_checkout() {
    use super::{patch::Patch, patch_history};
    use cate_foundation::ConfinedDirectory;

    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "Baseline"]);
    let linked = root.parent().unwrap().join("linked");
    git(
        &root,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    let contents = "captured content\n";
    fs::write(linked.join("new.txt"), contents).unwrap();
    let identity = ConfinedDirectory::open(&linked)
        .unwrap()
        .durable_identity()
        .unwrap()
        .0;
    let blocks = Patch::whole("", contents).blocks();
    let captured =
        patch_history::capture(&linked, identity, &[(Path::new("new.txt"), None, &blocks)]);
    let edit = [tracked("new.txt", &blocks, &captured[0])];
    let history = patch_history::PatchHistory::default();
    let pending = history.reconcile(&linked, identity, &edit);
    assert!(pending[&(1, 0)].uncommitted && pending[&(1, 0)].commit.is_none());
    git(&linked, &["add", "new.txt"]);
    git(&linked, &["commit", "-m", "Linked addition"]);
    let found = &history.reconcile(&linked, identity, &edit)[&(1, 0)];
    let commit = found.commit.as_ref().unwrap();
    assert_eq!(commit.id, git(&linked, &["rev-parse", "HEAD"]));
    assert_eq!(commit.message.as_deref(), Some("Linked addition"));
    assert!(commit.date.is_some() && !found.uncommitted && !found.reverted);
}

/// A renamed and changed file is found under both names, and an edit whose
/// worktree is gone is not taken for one that was taken back.
#[test]
fn recorded_edits_follow_renames_and_outlive_their_worktree() {
    use super::{patch::Patch, patch_history};
    use cate_foundation::ConfinedDirectory;

    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    let old = "one\ntwo\nthree\nfour\n";
    let new = old.replace("two", "2");
    fs::write(root.join("old.txt"), old).unwrap();
    git(&root, &["add", "old.txt"]);
    git(&root, &["commit", "-m", "Baseline"]);
    git(&root, &["worktree", "add", "-b", "side", "side"]);
    let identity = ConfinedDirectory::open(&root)
        .unwrap()
        .durable_identity()
        .unwrap()
        .0;
    let rename = |directory: &Path| {
        fs::remove_file(directory.join("old.txt")).unwrap();
        fs::write(directory.join("new.txt"), &new).unwrap();
    };
    rename(&root);
    rename(&root.join("side"));
    let blocks = Patch::fragment("two", "2").blocks();
    let files = [("old.txt", "new.txt"), ("side/old.txt", "side/new.txt")];
    let asked: Vec<_> = files
        .iter()
        .map(|(old, new)| (Path::new(new), Some(Path::new(old)), &blocks))
        .collect();
    let captured = patch_history::capture(&root, identity, &asked);
    assert!(captured.iter().all(|file| file.base.is_some()));
    let edits: Vec<_> = files
        .iter()
        .zip(&captured)
        .enumerate()
        .map(|(index, ((old, new), captured))| patch_history::Tracked {
            key: (1, index),
            old_path: Some(old.into()),
            ..tracked(new, &blocks, captured)
        })
        .collect();
    git(&root, &["add", "-A", "old.txt", "new.txt"]);
    git(&root, &["commit", "-m", "Rename"]);
    git(&root, &["worktree", "remove", "--force", "side"]);
    let found = patch_history::PatchHistory::default().reconcile(&root, identity, &edits);
    let commit = found[&(1, 0)].commit.as_ref().unwrap();
    assert_eq!(commit.message.as_deref(), Some("Rename"));
    assert!(!found.contains_key(&(1, 1)));
}

#[test]
fn rejects_external_git_storage_and_accepts_reciprocal_linked_worktrees() {
    let (fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("tracked"), "old\n").unwrap();
    git(&root, &["add", "tracked"]);
    git(&root, &["commit", "-m", "first"]);
    let linked = root.parent().unwrap().join("linked");
    git(
        &root,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    fs::write(linked.join("tracked"), "changed\n").unwrap();
    let linked_status = status::read(&linked, &AtomicBool::new(false)).unwrap();
    assert!(linked_status.repository_present);
    assert_eq!(linked_status.changes[0].kind, ChangeKind::Modified);
    assert_eq!(
        comparison::read(&linked, request(Comparison::Working, "tracked"))
            .unwrap()
            .new,
        text("changed\n")
    );

    let detached = root.parent().unwrap().join("detached");
    fs::create_dir(&detached).unwrap();
    fs::write(
        detached.join(".git"),
        format!("gitdir: {}\n", root.join(".git").display()),
    )
    .unwrap();
    assert_eq!(
        status::read(&detached, &AtomicBool::new(false))
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );

    let objects = root.join(".git/objects");
    let foreign = fixture.root().join("foreign");
    fs::create_dir(&foreign).unwrap();
    let alternates = objects.join("info/alternates");
    fs::write(&alternates, format!("{}\n", foreign.display())).unwrap();
    assert_eq!(
        status::read(&root, &AtomicBool::new(false))
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );
    fs::remove_file(alternates).unwrap();

    for alias in [
        objects.join("pack/outside.pack"),
        root.join(".git/refs/heads/outside"),
    ] {
        symlink(&foreign, &alias).unwrap();
        assert_eq!(
            comparison::read(&root, request(Comparison::Staged, "tracked"))
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict
        );
        fs::remove_file(alias).unwrap();
    }
}

#[test]
fn a_checkout_recorded_through_a_linked_folder_gets_no_second_record() {
    use super::worktrees::{adopt, adoption_record, unrecorded};
    use cate_model::{Document, Worktree, WorktreeId, WorktreeStatus};

    let (fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "first"]);
    let folder = root.parent().unwrap().join("made-outside");
    git(&root, &["worktree", "add", folder.to_str().unwrap()]);
    let storage = root.parent().unwrap().join("storage");
    fs::DirBuilder::new().mode(0o700).create(&storage).unwrap();
    let link = fixture.root().join("link");
    symlink(root.parent().unwrap(), &link).unwrap();

    let mut document = Document::default();
    let [found] = unrecorded(&root, &storage, &document)
        .unwrap()
        .try_into()
        .unwrap();
    let linked = adopt(&root, &storage, found).unwrap();
    assert!(
        adoption_record(&storage, &linked, &document)
            .unwrap()
            .is_some()
    );
    document.worktrees.insert(
        WorktreeId::new("through-the-link").unwrap(),
        Worktree {
            path: link.join("made-outside").to_str().unwrap().into(),
            color: "green".into(),
            label: None,
            pr_number: Some(42),
            status: WorktreeStatus::Ready,
        },
    );
    assert!(
        adoption_record(&storage, &linked, &document)
            .unwrap()
            .is_none()
    );
    assert!(unrecorded(&root, &storage, &document).unwrap().is_empty());
}
