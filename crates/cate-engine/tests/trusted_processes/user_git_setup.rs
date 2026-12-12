//! Git operations follow the Git setup of the user's login shell, as Git in
//! their terminal does. The home folder and configuration are fixtures.
use super::{ScreenPeer, config, grant, run};
use cate_engine::{ShellCandidate, TerminalShellProfile};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod,
    file_rpc::FilePath,
    repository_rpc::{
        ApplyIndexEdit, CombinedDiff, CombinedDiffRequest, CombinedStatus, CombinedStatusRequest,
        Comparison, Diff, DiffLineCounts, DiffRequest, DiffSide, IndexEdit, IndexEditRequest,
        PrepareIndexEdit, Status,
    },
};
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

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
    home: PathBuf,
    peer: ScreenPeer,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<cate_engine::LocalServeReport>>,
    _fixture: TestRun,
}

impl Workspace {
    async fn start(gitconfig: &str, trusted: bool) -> Self {
        Self::start_with_path(gitconfig, trusted, ":/usr/bin:/bin").await
    }

    /// `path` follows the fixture's own programs on the shell's PATH.
    async fn start_with_path(gitconfig: &str, trusted: bool, path: &str) -> Self {
        let (fixture, config) = config();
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
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        Self {
            peer: ScreenPeer::open(&config, Some(231), false).await,
            root,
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

    async fn stop(self) {
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap().unwrap();
    }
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
