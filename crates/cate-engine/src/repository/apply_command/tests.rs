use super::*;
use crate::repository::tests::{fixture, git};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
};

fn lines(range: std::ops::RangeInclusive<u32>) -> String {
    range.map(|line| format!("line {line}\n")).collect()
}

fn executable(path: &Path, on: bool) {
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if on { 0o755 } else { 0o644 }),
    )
    .unwrap();
}

/// A repository whose own path needs shell quoting, with one commit.
fn repository(root: &Path) -> PathBuf {
    let root = root.join("it's $HOME");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    for (name, content) in [
        ("edited", lines(1..=40)),
        ("unterminated", "kept\nlast".into()),
        ("removed", "gone\n".into()),
        ("old name", lines(1..=20)),
        ("script", "#!/bin/sh\n".into()),
        ("spaces", "a b\n".into()),
    ] {
        fs::write(root.join(name), content).unwrap();
    }
    fs::write(root.join("image"), noise(5000)).unwrap();
    fs::write(root.join("old image"), [0, 1, 2]).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "before"]);
    root
}

/// Bytes that no compression makes shorter.
fn noise(length: usize) -> Vec<u8> {
    let mut state = 1_u32;
    let next = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as u8
    });
    [0].into_iter().chain(next).take(length).collect()
}

fn edit(root: &Path) {
    fs::write(root.join("image"), noise(7001)).unwrap();
    fs::remove_file(root.join("old image")).unwrap();
    fs::write(root.join("new image"), [0; 60]).unwrap();
    fs::write(
        root.join("edited"),
        lines(1..=40)
            .replace("line 1\n", "first\n")
            .replace("line 6\n", "")
            .replace("line 30\n", "line 30\ninserted `$(false)` $HOME\n"),
    )
    .unwrap();
    fs::write(root.join("unterminated"), "kept\nlast edited").unwrap();
    fs::remove_file(root.join("removed")).unwrap();
    fs::rename(root.join("old name"), root.join("new näme \"q\"")).unwrap();
    fs::write(
        root.join("new näme \"q\""),
        lines(1..=20).replace("line 9\n", "line nine\n"),
    )
    .unwrap();
    executable(&root.join("script"), true);
    fs::write(root.join("with space"), "CATE_DIFF_PATCH\n").unwrap();
    fs::write(root.join("empty"), "").unwrap();
    fs::write(root.join("tool"), "#!/bin/sh\n").unwrap();
    executable(&root.join("tool"), true);
}

/// Runs the copied command in a shell, as a person pasting it does.
fn paste(command: &str) {
    let output = Command::new("/bin/sh")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", command])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{command}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn tree(root: &Path) -> String {
    git(root, &["add", "-A"]);
    git(root, &["write-tree"])
}

/// The command names the compared checkout, so the checkout itself is put
/// back to the old side before the paste.
fn round_trip(root: &Path, comparison: Option<Comparison>, before: &str, after: &str) {
    let command = read_primary(
        root,
        None,
        comparison.as_ref(),
        false,
        &AtomicBool::new(false),
    )
    .unwrap();
    git(root, &["reset", "--hard", before]);
    git(root, &["clean", "-fd"]);
    paste(&command);
    assert_eq!(tree(root), after, "{comparison:?}\n{command}");
}

#[test]
fn the_pasted_command_reproduces_every_comparison() {
    let (_fixture, root) = fixture();
    let root = repository(&root);
    let before = git(&root, &["rev-parse", "HEAD"]);
    edit(&root);
    git(&root, &["add", "-A"]);
    let after = git(&root, &["write-tree"]);
    git(&root, &["commit", "-m", "after"]);
    let new = git(&root, &["rev-parse", "HEAD"]);
    for comparison in [
        Comparison::Commit { id: new.clone() },
        Comparison::Commits {
            old: before.clone(),
            new,
        },
    ] {
        round_trip(&root, Some(comparison), &before, &after);
    }

    git(&root, &["reset", "--hard", &before]);
    edit(&root);
    git(&root, &["add", "-A"]);
    round_trip(&root, Some(Comparison::Staged), &before, &after);

    git(&root, &["reset", "--hard", &before]);
    edit(&root);
    round_trip(&root, Some(Comparison::Working), &before, &after);

    // Staged and unstaged edits together, with untracked files.
    git(&root, &["reset", "--hard", &before]);
    git(&root, &["clean", "-fd"]);
    fs::write(root.join("edited"), "staged only\n").unwrap();
    git(&root, &["add", "edited"]);
    edit(&root);
    round_trip(&root, None, &before, &after);
}

#[test]
fn a_root_commit_creates_its_files() {
    let (_fixture, root) = fixture();
    let root = repository(&root);
    let id = git(&root, &["rev-parse", "HEAD"]);
    let after = git(&root, &["rev-parse", "HEAD^{tree}"]);
    let command = read_primary(
        &root,
        None,
        Some(&Comparison::Commit { id }),
        false,
        &AtomicBool::new(false),
    )
    .unwrap();
    git(&root, &["rm", "-r", "-f", "--quiet", "."]);
    fs::create_dir_all(&root).unwrap();
    paste(&command);
    assert_eq!(tree(&root), after);
}

#[test]
fn a_file_without_a_complete_patch_refuses_the_command() {
    let (_fixture, root) = fixture();
    let root = repository(&root);
    let copy = || read_primary(&root, None, None, false, &AtomicBool::new(false));
    assert_eq!(
        copy().unwrap_err().message,
        "The comparison has no changes to copy"
    );
    symlink("edited", root.join("link")).unwrap();
    assert_eq!(
        copy().unwrap_err().message,
        "A complete patch cannot be exported for link"
    );
    fs::remove_file(root.join("link")).unwrap();
    // A file beyond what a diff view loads still exports.
    fs::write(root.join("large"), "0123456789abcde\n".repeat(8 * 1024)).unwrap();
    assert!(copy().unwrap().contains("@@ -0,0 +1,8192 @@\n"));
    // A small change of a very large file.
    let large = "0123456789abcde\n".repeat(200 * 1024);
    fs::write(root.join("huge"), &large).unwrap();
    git(&root, &["add", "huge"]);
    git(&root, &["commit", "-m", "huge"]);
    fs::write(root.join("huge"), format!("{large}end\n")).unwrap();
    assert!(copy().unwrap().contains("\n+end\n"));
    for part in 0..16 {
        fs::write(
            root.join(format!("large-{part}")),
            "0123456789abcde\n".repeat(8 * 1024),
        )
        .unwrap();
    }
    assert_eq!(
        copy().unwrap_err().message,
        "The comparison is too large to copy. Export it with git diff instead."
    );
}

#[test]
fn ignoring_whitespace_leaves_out_files_that_differ_only_in_it() {
    let (_fixture, root) = fixture();
    let root = repository(&root);
    fs::write(root.join("spaces"), "a    b\n").unwrap();
    fs::write(root.join("removed"), "edited\n").unwrap();
    for comparison in [None, Some(Comparison::Working)] {
        let copy = |ignore| {
            read_primary(
                &root,
                None,
                comparison.as_ref(),
                ignore,
                &AtomicBool::new(false),
            )
            .unwrap()
        };
        assert!(copy(false).contains("diff --git a/spaces b/spaces\n"));
        assert!(!copy(true).contains("a/spaces"));
        assert!(copy(true).contains("diff --git a/removed b/removed\n"));
    }
}

#[test]
fn a_long_command_arrives_whole_in_parts() {
    let command = format!("{}ä\u{1b}\"\n", "0123456789abcdé\n".repeat(80 * 1024));
    let (mut whole, mut after, mut parts) = (String::new(), None, 0);
    loop {
        let part = part(&command, after.as_ref()).unwrap();
        assert!(serde_json::to_vec(&part).unwrap().len() < MAX_CONTROL_BYTES - 1024);
        whole.push_str(&part.text);
        parts += 1;
        after = part.next;
        if after.is_none() {
            break;
        }
        let changed = super::part(&whole, after.as_ref()).unwrap_err();
        assert_eq!(changed.code, RpcErrorCode::Conflict);
    }
    assert!(parts > 1);
    assert_eq!(whole, command);
}
