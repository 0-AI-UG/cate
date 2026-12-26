//! Git operations follow the Git setup of the user's login shell, as Git in
//! their terminal does. The home folder and configuration are fixtures.
use super::{ScreenPeer, config, grant, run};
use cate_engine::{EngineConfig, ShellCandidate, TerminalShellProfile};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod,
    file_rpc::FilePath,
    repository_rpc::{
        ApplyDiscard, ApplyIndexEdit, CombinedDiff, CombinedDiffRequest, CombinedStatus,
        CombinedStatusRequest, Comparison, Diff, DiffLineCounts, DiffRequest, DiffSide,
        DiscardRequest, IndexEdit, IndexEditRequest, PrepareDiscard, PrepareIndexEdit, Status,
    },
};
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[path = "user_git_setup/beside.rs"]
mod beside;
#[path = "user_git_setup/branches.rs"]
mod branches;
#[path = "user_git_setup/commits.rs"]
mod commits;
#[path = "user_git_setup/discards.rs"]
mod discards;
#[path = "user_git_setup/editor_moves.rs"]
mod editor_moves;
#[path = "user_git_setup/large_files.rs"]
mod large_files;
#[path = "user_git_setup/origins.rs"]
mod origins;
#[path = "user_git_setup/outside_worktrees.rs"]
mod outside_worktrees;
#[path = "user_git_setup/patience.rs"]
mod patience;
#[path = "user_git_setup/pull_request_opening.rs"]
mod pull_request_opening;
#[path = "user_git_setup/remotes.rs"]
mod remotes;
#[path = "user_git_setup/worktree_merges.rs"]
mod worktree_merges;
#[path = "user_git_setup/worktree_publishing.rs"]
mod worktree_publishing;
#[path = "user_git_setup/worktree_starts.rs"]
mod worktree_starts;
#[path = "user_git_setup/worktrees.rs"]
mod worktrees;

const NOTES: &str = "notes.txt";

/// Git as the user runs it in a terminal with `home`.
fn git(root: &Path, home: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    output.stdout
}

/// A shell whose home holds `gitconfig`, and nothing of the real user.
fn shell(home: &Path, gitconfig: &str, path: &str) -> TerminalShellProfile {
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::write(
        home.join(".gitconfig"),
        format!(
            "[user]\n\tname = Cate Fixture\n\temail = fixture@example.invalid\n\
             [commit]\n\tgpgsign = false\n{gitconfig}"
        ),
    )
    .unwrap();
    TerminalShellProfile {
        preferred: Some(ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![],
        }),
        fallbacks: vec![],
        home: home.to_owned(),
        terminal_type: "xterm-256color".into(),
        environment: BTreeMap::from([
            (
                "PATH".into(),
                format!("{}{path}", home.join("bin").display()),
            ),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ]),
    }
}

async fn call<M: RpcMethod>(peer: &mut ScreenPeer, params: &M::Params) -> M::Output {
    match peer.call::<M>(params).await {
        Reply::Ok(value) => M::decode_output(value).unwrap(),
        Reply::Error(error) => panic!("{}: {error:?}", M::SPEC.name),
    }
}

/// A repository with one commit and a real runtime whose login shell is the
/// fixture's.
struct Workspace {
    root: PathBuf,
    config: EngineConfig,
    home: PathBuf,
    peer: ScreenPeer,
    texts: cate_engine::TextBuffers,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<cate_engine::LocalServeReport>>,
    _fixture: TestRun,
}

impl Workspace {
    async fn start(gitconfig: &str, trusted: bool) -> Self {
        Self::start_with_path(gitconfig, trusted, ":/usr/bin:/bin").await
    }

    /// Git that runs hooks may stay silent for `silence`.
    async fn start_patient(gitconfig: &str, silence: Duration) -> Self {
        Self::start_configured(gitconfig, true, ":/usr/bin:/bin", |config| {
            config.with_git_silence(silence)
        })
        .await
    }

    /// `path` follows the fixture's own programs on the shell's PATH.
    async fn start_with_path(gitconfig: &str, trusted: bool, path: &str) -> Self {
        Self::start_configured(gitconfig, trusted, path, |config| config).await
    }

    async fn start_configured(
        gitconfig: &str,
        trusted: bool,
        path: &str,
        configure: impl FnOnce(EngineConfig) -> EngineConfig,
    ) -> Self {
        let (fixture, config) = config();
        let config = configure(config);
        let root = config.runtime.workspace().to_owned();
        let home = fixture.root().join("home");
        let profile = shell(&home, gitconfig, path);
        git(&root, &home, &["init", "--quiet", "-b", "main"]);
        fs::write(root.join(NOTES), "first\n").unwrap();
        git(&root, &home, &["add", "--", NOTES]);
        git(&root, &home, &["commit", "--quiet", "-m", "Baseline"]);
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        if trusted {
            grant(&runtime.trust()).await;
        }
        let texts = runtime.text_buffers();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        Self {
            peer: ScreenPeer::open(&config, Some(231), false).await,
            texts,
            root,
            config,
            home,
            shutdown,
            serving,
            _fixture: fixture,
        }
    }

    fn request() -> IndexEditRequest {
        IndexEditRequest {
            checkout: None,
            path: FilePath::Utf8(NOTES.into()),
            previous_path: None,
            edit: IndexEdit::Stage,
        }
    }

    async fn stage(&mut self) {
        let plan = call::<PrepareIndexEdit>(&mut self.peer, &Self::request()).await;
        call::<ApplyIndexEdit>(&mut self.peer, &plan).await;
    }

    /// The staged object, which names its exact bytes.
    fn staged(&self) -> Vec<u8> {
        git(&self.root, &self.home, &["rev-parse", ":notes.txt"])
    }

    fn staged_text(&self) -> String {
        let blob = git(&self.root, &self.home, &["cat-file", "blob", ":notes.txt"]);
        String::from_utf8(blob).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        String::from_utf8(git(&self.root, &self.home, args)).unwrap()
    }

    async fn stop(self) {
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap().unwrap();
    }
}

fn install_program(folder: &Path, name: &str, script: &str) {
    fs::create_dir_all(folder).unwrap();
    let program = folder.join(name);
    fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A clean filter from an included file, found on the shell's PATH. It leaves
/// `filter-ran` in the home folder.
fn install_filter(workspace: &Workspace) {
    let script = workspace.home.join("bin/mark-stored");
    fs::write(
        &script,
        "#!/bin/sh\n: > \"$HOME/filter-ran\"\nsed 's/^/stored /'\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        workspace.home.join("filters"),
        "[filter \"mark\"]\n\tclean = mark-stored\n\trequired = true\n",
    )
    .unwrap();
    fs::write(workspace.root.join(".gitattributes"), "*.txt filter=mark\n").unwrap();
}

#[test]
fn stage_converts_line_endings_as_the_users_git_does() {
    run(async {
        let mut workspace = Workspace::start("[core]\n\tautocrlf = input\n", true).await;
        fs::write(workspace.root.join(NOTES), "first\r\nsecond\r\n").unwrap();
        workspace.stage().await;
        assert_eq!(workspace.staged_text(), "first\nsecond\n");
        assert_eq!(
            fs::read(workspace.root.join(NOTES)).unwrap(),
            b"first\r\nsecond\r\n"
        );
        let staged = workspace.staged();
        git(&workspace.root, &workspace.home, &["add", "--", NOTES]);
        assert_eq!(workspace.staged(), staged);
        workspace.stop().await;
    });
}

/// Runs `work` within one second of the clock and waits for the next. Git
/// cannot tell an edit of the same length from its index by time then.
async fn within_a_second(mut work: impl FnMut()) {
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
    };
    let rest = |part: u32| std::time::Duration::from_nanos(u64::from(1_000_000_000 - part));
    loop {
        tokio::time::sleep(rest(now().subsec_nanos())).await;
        let started = now().as_secs();
        work();
        let ended = now();
        tokio::time::sleep(rest(ended.subsec_nanos())).await;
        if ended.as_secs() == started {
            return;
        }
    }
}

#[test]
fn an_edit_of_the_same_length_right_after_git_add_is_seen() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let (root, home) = (workspace.root.clone(), workspace.home.clone());
        fs::write(root.join("other.txt"), "other").unwrap();
        within_a_second(|| {
            fs::write(root.join(NOTES), "one\n").unwrap();
            git(&root, &home, &["add", "--", NOTES]);
            fs::write(root.join(NOTES), "two\n").unwrap();
        })
        .await;
        // Staging another file keeps this edit visible.
        let other = IndexEditRequest {
            path: FilePath::Utf8("other.txt".into()),
            ..Workspace::request()
        };
        let plan = call::<PrepareIndexEdit>(&mut workspace.peer, &other).await;
        call::<ApplyIndexEdit>(&mut workspace.peer, &plan).await;
        let status = workspace.git(&["status", "--porcelain", "--", NOTES]);
        assert_eq!(status, "MM notes.txt\n");
        workspace.stage().await;
        assert_eq!(workspace.staged_text(), "two\n");
        workspace.stop().await;
    });
}

#[test]
fn an_edit_of_the_same_length_is_staged_through_the_users_git() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let (root, home) = (workspace.root.clone(), workspace.home.clone());
        within_a_second(|| {
            fs::write(root.join(NOTES), "one\n").unwrap();
            git(&root, &home, &["add", "--", NOTES]);
            fs::write(root.join(NOTES), "two\n").unwrap();
        })
        .await;
        workspace.stage().await;
        assert_eq!(workspace.staged_text(), "two\n");
        workspace.stop().await;
    });
}

#[test]
fn stage_runs_a_filter_from_an_included_config_on_the_shell_path() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = filters\n", true).await;
        install_filter(&workspace);
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.stage().await;
        assert_eq!(workspace.staged_text(), "stored second\n");
        assert!(workspace.home.join("filter-ran").exists());
        // Nothing of the private staging area stays in the repository.
        git(&workspace.root, &workspace.home, &["fsck", "--strict"]);
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_runs_no_filter() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = filters\n", false).await;
        install_filter(&workspace);
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        let Reply::Error(refused) = workspace
            .peer
            .call::<PrepareIndexEdit>(&Workspace::request())
            .await
        else {
            panic!("an untrusted workspace staged a file");
        };
        assert_eq!(refused.code, RpcErrorCode::Unauthorized);
        assert!(!workspace.home.join("filter-ran").exists());
        workspace.stop().await;
    });
}

#[test]
fn stage_refuses_when_the_shell_has_no_git() {
    run(async {
        let mut workspace = Workspace::start_with_path("", true, "").await;
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        let staged = workspace.staged();
        let Reply::Error(refused) = workspace
            .peer
            .call::<PrepareIndexEdit>(&Workspace::request())
            .await
        else {
            panic!("staged without the user's Git");
        };
        assert_eq!(refused.message, "Git is not on your login shell's PATH.");
        assert_eq!(workspace.staged(), staged);
        workspace.stop().await;
    });
}

#[test]
fn status_calls_a_file_unchanged_when_the_users_git_does() {
    run(async {
        let mut workspace = Workspace::start("[core]\n\tautocrlf = input\n", true).await;
        fs::write(workspace.root.join(NOTES), "first\r\n").unwrap();
        let index = fs::read(workspace.root.join(".git/index")).unwrap();
        let changes = call::<Status>(&mut workspace.peer, &()).await.changes;
        // Reading the status leaves the index to the user's own Git.
        assert_eq!(fs::read(workspace.root.join(".git/index")).unwrap(), index);
        let native = git(&workspace.root, &workspace.home, &["diff", "--name-only"]);
        assert!(native.is_empty());
        workspace.stop().await;
        assert_eq!(changes, []);
    });
}

#[test]
fn status_leaves_out_files_the_user_ignores_everywhere() {
    run(async {
        let mut workspace =
            Workspace::start("[core]\n\texcludesFile = ~/ignored-everywhere\n", true).await;
        fs::write(workspace.home.join("ignored-everywhere"), "*.swp\n").unwrap();
        fs::write(workspace.root.join("notes.swp"), "editor state").unwrap();
        fs::write(workspace.root.join("new.txt"), "new").unwrap();
        let changes = call::<Status>(&mut workspace.peer, &()).await.changes;
        workspace.stop().await;
        let paths: Vec<_> = changes.into_iter().map(|change| change.path).collect();
        assert_eq!(paths, [FilePath::Utf8("new.txt".into())]);
    });
}

#[test]
fn a_diff_compares_what_the_users_git_would_store() {
    run(async {
        let mut workspace = Workspace::start("[core]\n\tautocrlf = input\n", true).await;
        fs::write(workspace.root.join(NOTES), "first\r\nsecond\r\n").unwrap();
        let diff = call::<Diff>(
            &mut workspace.peer,
            &DiffRequest {
                comparison: Comparison::Working,
                path: FilePath::Utf8(NOTES.into()),
                previous_path: None,
            },
        )
        .await;
        let change = call::<Status>(&mut workspace.peer, &())
            .await
            .changes
            .remove(0);
        let combined = call::<CombinedDiff>(
            &mut workspace.peer,
            &CombinedDiffRequest {
                checkout: None,
                staged: None,
                working: Some(change),
            },
        )
        .await;
        let counts = call::<CombinedStatus>(
            &mut workspace.peer,
            &CombinedStatusRequest {
                checkout: None,
                ignore_whitespace: false,
                after: None,
            },
        )
        .await
        .rows
        .remove(0)
        .net;
        workspace.stop().await;
        assert_eq!(
            counts,
            Some(DiffLineCounts {
                additions: 1,
                deletions: 0
            })
        );
        let stored = DiffSide::Text {
            text: "first\nsecond\n".into(),
        };
        assert_eq!(diff.new, stored);
        assert_eq!(combined.working.unwrap().new, stored);
    });
}

#[test]
fn a_failing_filter_names_itself_and_never_hides_a_new_file() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = filters\n", true).await;
        fs::write(
            workspace.home.join("filters"),
            "[filter \"mark\"]\n\tclean = false\n\trequired = true\n",
        )
        .unwrap();
        let attributes = workspace.root.join(".git/info/attributes");
        fs::write(&attributes, "new.txt filter=mark\n").unwrap();
        let request = CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
            after: None,
        };
        // Git has no reason to convert a file it does not know yet.
        fs::write(workspace.root.join("new.txt"), "new\n").unwrap();
        let rows = call::<CombinedStatus>(&mut workspace.peer, &request)
            .await
            .rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].net, None);

        // Its comparison of a known file fails, so Cate's does as well.
        fs::write(&attributes, "*.txt filter=mark\n").unwrap();
        fs::write(workspace.root.join(NOTES), "second line\n").unwrap();
        let Reply::Error(refused) = workspace.peer.call::<CombinedStatus>(&request).await else {
            panic!("compared a file its filter refuses");
        };
        assert!(
            refused.message.contains("clean filter 'mark' failed"),
            "{refused:?}"
        );
        workspace.stop().await;
    });
}

const CONVERTED: &str = "[core]\n\tautocrlf = true\n[include]\n\tpath = filters\n";

/// A filter that works both ways: the checkout says `work` where Git stores
/// `stored`.
fn install_round_trip(workspace: &Workspace, smudge: &str) {
    fs::write(
        workspace.home.join("filters"),
        format!(
            "[filter \"mark\"]\n\tclean = \"sed 's/^work /stored /'\"\n\tsmudge = {smudge}\n\trequired = true\n"
        ),
    )
    .unwrap();
    fs::write(
        workspace.root.join(".git/info/attributes"),
        "*.txt filter=mark\n",
    )
    .unwrap();
}

const SMUDGE: &str = "\"sed 's/^stored /work /'\"";

fn discard(path: &str) -> DiscardRequest {
    DiscardRequest {
        checkout: None,
        path: FilePath::Utf8(path.into()),
    }
}

async fn refused<M: RpcMethod>(
    peer: &mut ScreenPeer,
    params: &M::Params,
) -> cate_protocol::RpcError {
    match peer.call::<M>(params).await {
        Reply::Error(error) => error,
        Reply::Ok(_) => panic!("{} was not refused", M::SPEC.name),
    }
}

#[test]
fn discard_restores_only_the_confirmed_file_as_the_users_git_checks_it_out() {
    run(async {
        let mut workspace = Workspace::start(CONVERTED, true).await;
        install_round_trip(&workspace, SMUDGE);
        let (root, home) = (workspace.root.clone(), workspace.home.clone());
        let read = |name: &str| fs::read(root.join(name)).unwrap();
        let stored = |name: &str| git(&root, &home, &["cat-file", "blob", &format!(":{name}")]);

        // Every file has staged content that HEAD does not have, and another
        // edit on top of it.
        for name in [NOTES, "other.txt"] {
            fs::write(root.join(name), "work staged\r\n").unwrap();
            git(&root, &home, &["add", "--", name]);
            assert_eq!(stored(name), b"stored staged\n");
            fs::write(root.join(name), "work edited\r\n").unwrap();
        }
        fs::write(root.join("new.txt"), "work new\r\n").unwrap();
        let index = read(".git/index");

        let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard(NOTES)).await;
        let text = |text: &str| DiffSide::Text { text: text.into() };
        assert_eq!(plan.diff.old, text("stored staged\n"));
        assert_eq!(plan.diff.new, text("stored edited\n"));

        // Changes after the confirmation: new content, then one Git would
        // convert away, so that only the file itself differs.
        for changed in ["work newer\r\n", "work edited\n", "stored edited\r\n"] {
            fs::write(root.join(NOTES), changed).unwrap();
            let error = refused::<ApplyDiscard>(&mut workspace.peer, &plan).await;
            assert_eq!(error.code, RpcErrorCode::Conflict);
            assert_eq!(read(NOTES), changed.as_bytes());
        }

        fs::write(root.join(NOTES), "work edited\r\n").unwrap();
        let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard(NOTES)).await;
        call::<ApplyDiscard>(&mut workspace.peer, &plan).await;
        let restored = read(NOTES);
        assert_eq!(restored, b"work staged\r\n");
        // Staged content and every other file stay as they were.
        assert_eq!(read(".git/index"), index);
        assert_eq!(stored(NOTES), b"stored staged\n");
        assert_eq!(stored("other.txt"), b"stored staged\n");
        assert_eq!(read("other.txt"), b"work edited\r\n");
        assert_eq!(read("new.txt"), b"work new\r\n");
        workspace.stop().await;
    });
}

#[test]
fn discard_recreates_a_deleted_file_as_the_users_git_checks_it_out() {
    run(async {
        let mut workspace = Workspace::start(CONVERTED, true).await;
        install_round_trip(&workspace, SMUDGE);
        let file = workspace.root.join(NOTES);
        fs::write(&file, "work staged\r\n").unwrap();
        git(&workspace.root, &workspace.home, &["add", "--", NOTES]);
        fs::remove_file(&file).unwrap();
        let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard(NOTES)).await;
        call::<ApplyDiscard>(&mut workspace.peer, &plan).await;
        let restored = fs::read(&file).unwrap();
        fs::remove_file(&file).unwrap();
        git(&workspace.root, &workspace.home, &["checkout", "--", NOTES]);
        assert_eq!(restored, fs::read(&file).unwrap());
        assert_eq!(restored, b"work staged\r\n");
        workspace.stop().await;
    });
}

#[test]
fn discard_uses_attributes_that_only_the_index_still_has() {
    run(async {
        let mut workspace = Workspace::start(CONVERTED, true).await;
        install_round_trip(&workspace, SMUDGE);
        let root = workspace.root.clone();
        fs::remove_file(root.join(".git/info/attributes")).unwrap();
        fs::write(root.join(".gitattributes"), "*.txt filter=mark\n").unwrap();
        fs::write(root.join(NOTES), "work staged\r\n").unwrap();
        git(
            &root,
            &workspace.home,
            &["add", "--", ".gitattributes", NOTES],
        );
        fs::remove_file(root.join(".gitattributes")).unwrap();
        fs::write(root.join(NOTES), "work edited\r\n").unwrap();
        let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard(NOTES)).await;
        call::<ApplyDiscard>(&mut workspace.peer, &plan).await;
        assert_eq!(fs::read(root.join(NOTES)).unwrap(), b"work staged\r\n");
        workspace.stop().await;
    });
}

#[test]
fn discard_keeps_the_file_when_a_filter_fails() {
    run(async {
        let mut workspace = Workspace::start(CONVERTED, true).await;
        install_round_trip(&workspace, "false");
        let file = workspace.root.join(NOTES);
        fs::write(&file, "work edited\r\n").unwrap();
        let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard(NOTES)).await;
        let error = refused::<ApplyDiscard>(&mut workspace.peer, &plan).await;
        assert!(
            error.message.contains("smudge filter mark failed"),
            "{error:?}"
        );
        assert_eq!(fs::read(&file).unwrap(), b"work edited\r\n");
        // Nothing of the attempt stays beside the file.
        let status = git(&workspace.root, &workspace.home, &["status", "--porcelain"]);
        assert_eq!(status, b" M notes.txt\n");
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_discards_nothing_and_runs_no_filter() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = filters\n", false).await;
        install_filter(&workspace);
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        let error = refused::<PrepareDiscard>(&mut workspace.peer, &discard(NOTES)).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        assert!(!workspace.home.join("filter-ran").exists());
        workspace.stop().await;
    });
}
