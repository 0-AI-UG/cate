use super::*;
use crate::repository::tests::{fixture, git};
use cate_test_support::TestRun;
use std::{os::unix::fs::PermissionsExt, process::Command, thread::sleep};

const INDEX_TICK: Duration = Duration::from_millis(20);

/// A checkout with one commit, whose snapshots are kept beside it.
struct Checkout {
    _fixture: TestRun,
    root: PathBuf,
    state: PathBuf,
    git: UserGit,
}

impl Checkout {
    fn new() -> Self {
        let (fixture, root) = fixture();
        git(&root, &["init", "-q", "-b", "main"]);
        let state = root.parent().unwrap().join("state");
        let git = system_git(root.parent().unwrap(), Limits::default());
        let checkout = Self {
            _fixture: fixture,
            root,
            state,
            git,
        };
        checkout.write("file.txt", "before\n");
        checkout.commit("Initial");
        checkout
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.root.join(name)).unwrap();
    }

    fn run(&self, arguments: &[&str]) -> String {
        git(&self.root, arguments)
    }

    /// Like `run`, for a command that is meant to stop.
    fn attempt(&self, arguments: &[&str]) {
        let status = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&self.root)
            .args(["-c", "user.name=Cate Fixture"])
            .args(["-c", "user.email=fixture@example.invalid"])
            .args(arguments)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success());
    }

    fn commit(&self, message: &str) {
        self.run(&["add", "."]);
        self.run(&["commit", "-q", "-m", message]);
    }

    fn try_snapshot(&self) -> Result<Vec<Change>, RpcError> {
        snapshot(&self.git, &self.root, &self.state)
    }

    fn snapshot(&self) -> Vec<Change> {
        self.try_snapshot().unwrap()
    }

    fn names(&self) -> Vec<String> {
        names_of(&self.snapshot())
    }

    /// What `work` changed.
    fn during(&self, work: impl FnOnce()) -> Vec<String> {
        self.snapshot();
        work();
        self.names()
    }

    /// A branch `other` that changes `theirs.txt`, removes `gone.txt` and adds
    /// `added.txt`. The checkout ends on `main`.
    fn with_other() -> Self {
        let checkout = Self::new();
        checkout.write("theirs.txt", "base\n");
        checkout.write("gone.txt", "base\n");
        checkout.commit("Base");
        checkout.run(&["switch", "-q", "-c", "other"]);
        checkout.write("theirs.txt", "theirs\n");
        checkout.write("added.txt", "theirs\n");
        checkout.remove("gone.txt");
        checkout.commit("Theirs");
        checkout.run(&["switch", "-q", "main"]);
        checkout
    }

    fn commit_edit(&self, name: &str) {
        self.write(name, "mine\n");
        self.commit("Mine");
    }
}

fn names_of(changes: &[Change]) -> Vec<String> {
    changes
        .iter()
        .map(|change| change.path.to_str().unwrap().to_owned())
        .collect()
}

fn lines(change: &Change) -> Vec<&str> {
    let patch = change.patch.as_deref().unwrap();
    patch
        .lines()
        .filter(|line| line.starts_with(['+', '-']))
        .collect()
}

/// Every file below `root` with its content, mode and time.
fn everything(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u32, i64, i64)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let content = if metadata.is_dir() {
                folders.push(path.clone());
                Vec::new()
            } else {
                fs::read(&path).unwrap_or_default()
            };
            let (seconds, nanos) = (metadata.mtime(), metadata.mtime_nsec());
            found.insert(path, (content, metadata.mode(), seconds, nanos));
        }
    }
    found
}

#[test]
fn a_snapshot_has_every_change_since_the_last_one() {
    let checkout = Checkout::new();
    checkout.write("dirty.txt", "before the baseline\n");
    assert_eq!(checkout.snapshot(), []);
    checkout.write("file.txt", "after\n");
    checkout.write(".github/ci.yml", "on: push\n");
    checkout.write("odd\nname \"é\".txt", "odd\n");
    checkout.remove("dirty.txt");
    let changes = checkout.snapshot();
    assert_eq!(
        changes
            .iter()
            .map(|change| (change.path.to_str().unwrap(), change.kind, lines(change)))
            .collect::<Vec<_>>(),
        [
            (".github/ci.yml", ChangeKind::Added, vec!["+on: push"]),
            (
                "dirty.txt",
                ChangeKind::Deleted,
                vec!["-before the baseline"]
            ),
            ("file.txt", ChangeKind::Modified, vec!["-before", "+after"]),
            ("odd\nname \"é\".txt", ChangeKind::Added, vec!["+odd"]),
        ]
    );
    assert_eq!(checkout.snapshot(), []);
    assert_eq!(checkout.run(&["count-objects"]), "3 objects, 12 kilobytes");
}

#[test]
fn a_repository_is_only_read_and_nothing_it_configures_runs() {
    let checkout = Checkout::new();
    let folder = checkout.root.parent().unwrap();
    let ran = folder.join("ran");
    let program = folder.join("program");
    fs::write(
        &program,
        format!("#!/bin/sh\necho \"$0 $*\" >> {}\ncat\n", ran.display()),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    // Set up with the filters off, so that nothing ran before the snapshots.
    checkout.write("filtered.lock", "before\n");
    checkout.write("process.bin", "before\n");
    checkout.write("staged.txt", "before\n");
    checkout.write("stashed.txt", "before\n");
    checkout.commit("Files");
    checkout.write("stashed.txt", "put aside\n");
    checkout.run(&["stash", "-q"]);
    checkout.write("staged.txt", "staged\n");
    checkout.run(&["add", "staged.txt"]);
    checkout.write(
        ".gitattributes",
        "*.lock filter=marker\n*.bin filter=process\n*.txt diff=marker\n",
    );
    let hooks = checkout.root.join(".git/hooks");
    for hook in ["pre-commit", "post-index-change", "reference-transaction"] {
        fs::create_dir_all(&hooks).unwrap();
        fs::copy(&program, hooks.join(hook)).unwrap();
    }
    let program = program.to_str().unwrap();
    for (key, value) in [
        ("core.fsmonitor", program),
        ("filter.marker.clean", program),
        ("filter.marker.smudge", program),
        ("filter.marker.required", "true"),
        ("filter.process.process", program),
        ("diff.marker.textconv", program),
        ("diff.marker.command", program),
        ("diff.external", program),
        ("core.pager", program),
    ] {
        let config = checkout.root.join(".git/config");
        let config = config.to_str().unwrap();
        checkout.run(&["config", "--file", config, key, value]);
    }
    let _ = fs::remove_file(&ran);
    sleep(INDEX_TICK);
    let own = everything(&checkout.root.join(".git"));

    assert_eq!(checkout.snapshot(), []);
    checkout.write("file.txt", "after\n");
    checkout.write("filtered.lock", "after\n");
    checkout.write("process.bin", "after\n");
    checkout.remove("staged.txt");
    let changes = checkout.snapshot();
    assert_eq!(
        names_of(&changes),
        ["file.txt", "filtered.lock", "process.bin", "staged.txt"]
    );
    // What a filter makes of a file is not known without running it.
    assert_eq!(
        changes
            .iter()
            .map(|change| change.patch.is_some())
            .collect::<Vec<_>>(),
        [true, false, false, true]
    );
    assert_eq!(checkout.snapshot(), []);

    assert_eq!(everything(&checkout.root.join(".git")), own);
    assert!(!ran.exists());
    // The person's own Git does run them.
    checkout.run(&["add", "filtered.lock"]);
    assert!(ran.exists());
}

#[test]
fn there_is_nothing_to_snapshot_outside_a_checkout() {
    let (_fixture, root) = fixture();
    let state = root.parent().unwrap().join("state");
    let git = system_git(root.parent().unwrap(), Limits::default());
    fs::write(root.join("file.txt"), "text\n").unwrap();
    assert_eq!(snapshot(&git, &root, &state).unwrap(), []);
    assert!(!state.exists());
}

#[test]
fn a_failed_snapshot_leaves_its_changes_to_the_next() {
    let mut checkout = Checkout::new();
    checkout.run(&["config", "diff.noprefix", "true"]);
    checkout.snapshot();
    checkout.write("b/z.txt", "z\n");
    checkout.write("big.txt", &"x".repeat(3 * 1024 * 1024));
    let broken = checkout.root.parent().unwrap().join("git");
    fs::write(
        &broken,
        "#!/bin/sh\ncase \"$*\" in *diff-tree*) exit 1;; esac\nexec /usr/bin/git \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&broken, fs::Permissions::from_mode(0o755)).unwrap();
    checkout.git.executable = broken;
    checkout.try_snapshot().unwrap_err();
    checkout.git.executable = "/usr/bin/git".into();
    let changes = checkout.snapshot();
    assert_eq!(names_of(&changes), ["b/z.txt", "big.txt"]);
    assert_eq!(lines(&changes[0]), ["+z"]);
    checkout.write("big.txt", &"y".repeat(3 * 1024 * 1024));
    assert_eq!(checkout.names(), ["big.txt"]);
}

#[test]
fn broken_private_files_start_over() {
    let checkout = Checkout::new();
    checkout.snapshot();
    fs::write(checkout.state.join("index.lock"), "").unwrap();
    checkout.write("file.txt", "after\n");
    assert_eq!(checkout.names(), ["file.txt"]);
    checkout.write("file.txt", "lost\n");
    fs::write(checkout.state.join("index"), "broken").unwrap();
    checkout.try_snapshot().unwrap_err();
    assert_eq!(checkout.snapshot(), []);
    checkout.write("file.txt", "again\n");
    assert_eq!(checkout.names(), ["file.txt"]);
    fs::write(checkout.state.join(STATE), "broken").unwrap();
    assert_eq!(checkout.snapshot(), []);
}

#[test]
fn a_large_file_is_listed_without_its_lines() {
    let checkout = Checkout::new();
    checkout.snapshot();
    checkout.write("big.txt", &"x".repeat(3 * 1024 * 1024));
    checkout.write("file.txt", "after\n");
    let changes = checkout.snapshot();
    assert_eq!(names_of(&changes), ["big.txt", "file.txt"]);
    assert_eq!(changes[0].patch, None);
    assert_eq!(lines(&changes[1]), ["-before", "+after"]);
    assert_eq!(checkout.snapshot(), []);
    checkout.write("big.txt", &"y".repeat(3 * 1024 * 1024));
    assert_eq!(checkout.names(), ["big.txt"]);
    // Its old lines are not known, so neither is what changed.
    checkout.write("big.txt", "small\n");
    let changes = checkout.snapshot();
    assert_eq!(
        (names_of(&changes), &changes[0].patch),
        (vec!["big.txt".into()], &None)
    );
    checkout.write("big.txt", "smaller\n");
    assert_eq!(lines(&checkout.snapshot()[0]), ["-small", "+smaller"]);
    checkout.remove("big.txt");
    assert_eq!(lines(&checkout.snapshot()[0]), ["-smaller"]);
}

#[test]
fn a_difference_too_large_as_a_whole_names_its_files() {
    let checkout = Checkout::new();
    checkout.snapshot();
    let content = "a line of text\n".repeat(130_000);
    for number in 0..36 {
        checkout.write(&format!("{number:02}.txt"), &content);
    }
    let changes = checkout.snapshot();
    assert_eq!(changes.len(), 36);
    assert!(changes.iter().all(|change| change.patch.is_none()));
}

#[test]
fn far_too_many_files_at_once_are_where_the_next_snapshot_starts() {
    let checkout = Checkout::new();
    checkout.snapshot();
    for number in 0..=MAX_FILES {
        checkout.write(&format!("{number}.txt"), "x\n");
    }
    let refused = checkout.try_snapshot().unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ResourceExhausted);
    assert_eq!(checkout.snapshot(), []);
    checkout.write("1.txt", "y\n");
    assert_eq!(checkout.names(), ["1.txt"]);
}

#[test]
fn files_git_cannot_read_do_not_hide_the_others() {
    let checkout = Checkout::new();
    checkout.snapshot();
    checkout.write("secret.txt", "x\n");
    fs::set_permissions(
        checkout.root.join("secret.txt"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    checkout.write("nested/x.txt", "x\n");
    git(&checkout.root.join("nested"), &["init", "-q"]);
    checkout.write("ignored.log", "x\n");
    checkout.write(".git/info/exclude", "*.log\n");
    checkout.write("file.txt", "after\n");
    assert_eq!(checkout.names(), ["file.txt"]);
}

#[test]
fn undoing_an_edit_is_no_change_and_a_commit_keeps_it() {
    let checkout = Checkout::new();
    assert_eq!(
        checkout.during(|| checkout.commit_edit("file.txt")),
        ["file.txt"]
    );
    checkout.write("file.txt", "undone\n");
    let undone = checkout.during(|| {
        checkout.run(&["checkout", "--", "file.txt"]);
    });
    assert!(undone.is_empty());
}

#[test]
fn what_git_puts_into_the_checkout_is_no_edit() {
    for moved in [
        &["switch", "-q", "other"][..],
        &["pull", "-q", "--ff-only", ".", "other"],
        &["reset", "-q", "--hard", "other"],
    ] {
        let checkout = Checkout::with_other();
        let changes = checkout.during(|| {
            checkout.run(moved);
        });
        assert!(changes.is_empty(), "{moved:?}: {changes:?}");
    }
    let checkout = Checkout::with_other();
    assert_eq!(
        checkout.during(|| checkout.commit_edit("file.txt")),
        ["file.txt"]
    );
    for moved in [
        &["switch", "-q", "-c", "copy"][..],
        &["merge", "-q", "--no-edit", "other"],
        &["switch", "-q", "main"],
        &["rebase", "-q", "other"],
    ] {
        let changes = checkout.during(|| {
            checkout.run(moved);
        });
        assert!(changes.is_empty(), "{moved:?}: {changes:?}");
    }
    assert_eq!(
        checkout.run(&["log", "--format=%s"]),
        "Mine\nTheirs\nBase\nInitial"
    );
}

#[test]
fn an_edit_committed_and_moved_at_once_stays_without_what_came_in() {
    for moved in [
        &["rebase", "-q", "other"][..],
        &["merge", "-q", "--no-edit", "other"],
        &["pull", "-q", "--rebase", ".", "other"],
    ] {
        let checkout = Checkout::with_other();
        let changes = checkout.during(|| {
            checkout.commit_edit("file.txt");
            checkout.run(moved);
        });
        assert_eq!(changes, ["file.txt"], "{moved:?}");
    }
}

#[test]
fn an_edit_carried_over_a_switch_stays_and_one_left_behind_does_not() {
    let checkout = Checkout::with_other();
    let carried = checkout.during(|| {
        checkout.write("file.txt", "mine\n");
        checkout.run(&["switch", "-q", "other"]);
    });
    assert_eq!(carried, ["file.txt"]);
    let left = checkout.during(|| {
        checkout.commit_edit("theirs.txt");
        checkout.run(&["switch", "-q", "main"]);
    });
    assert!(!left.contains(&"theirs.txt".into()), "{left:?}");
}

#[test]
fn a_resolved_conflict_is_an_edit_and_the_merged_files_are_not() {
    let checkout = Checkout::with_other();
    checkout.commit_edit("theirs.txt");
    let merged = checkout.during(|| checkout.attempt(&["merge", "-q", "other"]));
    assert_eq!(merged, ["theirs.txt"]);
    checkout.write("theirs.txt", "both\n");
    checkout.run(&["add", "."]);
    checkout.run(&["commit", "-q", "--no-edit"]);
    let changes = checkout.snapshot();
    assert_eq!(names_of(&changes), ["theirs.txt"]);
    assert!(lines(&changes[0]).contains(&"+both"));
}

#[test]
fn without_a_log_of_head_every_change_counts() {
    let checkout = Checkout::with_other();
    checkout.run(&["config", "core.logAllRefUpdates", "false"]);
    fs::remove_dir_all(checkout.root.join(".git/logs")).unwrap();
    assert_eq!(
        checkout.during(|| checkout.commit_edit("file.txt")),
        ["file.txt"]
    );
    let moved = checkout.during(|| {
        checkout.run(&["switch", "-q", "other"]);
    });
    assert!(moved.contains(&"added.txt".into()), "{moved:?}");
}

#[test]
fn a_linked_worktree_follows_its_own_head() {
    let mut checkout = Checkout::with_other();
    let linked = checkout.root.parent().unwrap().join("linked");
    let path = linked.to_str().unwrap();
    checkout.run(&["worktree", "add", "-q", "-b", "linked", path]);
    checkout.root = linked;
    let merged = checkout.during(|| {
        checkout.run(&["merge", "-q", "--ff-only", "other"]);
    });
    assert!(merged.is_empty());
    assert_eq!(
        checkout.during(|| checkout.commit_edit("file.txt")),
        ["file.txt"]
    );
}

#[test]
fn the_removal_of_a_file_never_committed_is_a_change() {
    let checkout = Checkout::new();
    checkout.write("untracked.txt", "a person's\n");
    assert_eq!(
        checkout.during(|| checkout.remove("untracked.txt")),
        ["untracked.txt"]
    );
}

#[test]
fn a_repository_without_commits_has_changes() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-q"]);
    let state = root.parent().unwrap().join("state");
    let git = system_git(root.parent().unwrap(), Limits::default());
    assert_eq!(snapshot(&git, &root, &state).unwrap(), []);
    fs::write(root.join("file.txt"), "text\n").unwrap();
    assert_eq!(
        names_of(&snapshot(&git, &root, &state).unwrap()),
        ["file.txt"]
    );
}

#[test]
fn old_contents_do_not_pile_up() {
    let checkout = Checkout::new();
    checkout.snapshot();
    for number in 0..=PRUNE_SNAPSHOTS {
        checkout.write("file.txt", &format!("version {number}\n"));
        assert_eq!(checkout.names(), ["file.txt"]);
    }
    let objects = everything(&checkout.state.join("objects"));
    let kept = objects
        .keys()
        .filter(|path| path.is_file() && !path.ends_with("alternates"))
        .count();
    assert!(kept <= 6, "{kept} objects");
    checkout.write("file.txt", "last\n");
    let last = format!("-version {PRUNE_SNAPSHOTS}");
    assert_eq!(lines(&checkout.snapshot()[0]), [last.as_str(), "+last"]);
}

#[test]
fn the_copy_of_a_checkout_that_is_gone_goes() {
    let checkout = Checkout::new();
    let folder = checkout.root.parent().unwrap().join("copies");
    let state = folder.join("one");
    snapshot(&checkout.git, &checkout.root, &state).unwrap();
    remove_abandoned(&folder);
    assert!(state.exists());
    fs::remove_dir_all(&checkout.root).unwrap();
    remove_abandoned(&folder);
    assert!(!state.exists());
}
