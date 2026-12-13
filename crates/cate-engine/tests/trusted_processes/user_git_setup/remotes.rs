//! Push, Fetch and Pull reach the remotes the user's Git reaches. A program
//! named `ssh` on the fixture's PATH runs the server's side on this machine.
use super::{commits::install_hook, *};
use cate_protocol::repository_rpc::{
    BranchPosition, Branches, ChangeKind, CommitPreparationRequest, CreateCommit,
    CreateCommitRequest, FetchRemote, FetchRemoteRequest, PrepareCommit, PullFastForward,
    PullFastForwardRequest, PushBranch,
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};

const SSH: &str =
    "echo \"$*\" >> \"$HOME/ssh-ran\"\nfor last; do :; done\nexec /bin/sh -c \"$last\"";
const FETCH: FetchRemoteRequest = FetchRemoteRequest { remote: None };

struct Remote {
    workspace: Workspace,
    server: PathBuf,
}

impl Remote {
    /// `main` tracks a server only reachable as `work:server.git`, a name that
    /// the user's own configuration resolves to an SSH address.
    async fn start(gitconfig: &str, trusted: bool) -> Self {
        let workspace = Workspace::start(
            &format!("[core]\n\thooksPath = ~/hooks\n[include]\n\tpath = hosts\n{gitconfig}"),
            trusted,
        )
        .await;
        let server = workspace._fixture.root().join("server.git");
        let path = server.to_str().unwrap();
        workspace.git(&["init", "--quiet", "--bare", "-b", "main", path]);
        workspace.git(&["push", "--quiet", path, "main"]);
        fs::write(
            workspace.home.join("hosts"),
            format!(
                "[url \"ssh://git@fixture.invalid{}/\"]\n\tinsteadOf = work:\n",
                server.parent().unwrap().display()
            ),
        )
        .unwrap();
        install_program(&workspace.home.join("bin"), "ssh", SSH);
        workspace.git(&["remote", "add", "origin", "work:server.git"]);
        workspace.git(&["update-ref", "refs/remotes/origin/main", "main"]);
        workspace.git(&["branch", "--quiet", "--set-upstream-to=origin/main"]);
        Self { workspace, server }
    }

    fn on_server(&self, args: &[&str]) -> String {
        String::from_utf8(git(&self.server, &self.workspace.home, args)).unwrap()
    }

    /// Someone else's commit on the server's `main`.
    fn commit_elsewhere(&self, name: &str, content: &str) {
        let elsewhere = self.workspace._fixture.root().join("elsewhere");
        let home = &self.workspace.home;
        if !elsewhere.exists() {
            git(
                &self.server,
                home,
                &["clone", "--quiet", ".", elsewhere.to_str().unwrap()],
            );
        }
        fs::write(elsewhere.join(name), content).unwrap();
        git(&elsewhere, home, &["add", "--", name]);
        git(&elsewhere, home, &["commit", "--quiet", "-m", "Elsewhere"]);
        git(&elsewhere, home, &["push", "--quiet"]);
    }

    fn commit_here(&self, name: &str, content: &str) {
        fs::write(self.workspace.root.join(name), content).unwrap();
        self.workspace.git(&["add", "--", name]);
        self.workspace.git(&["commit", "--quiet", "-m", "Here"]);
    }

    /// Pull and Push bind the same displayed branch and commit.
    async fn displayed(&mut self) -> PullFastForwardRequest {
        let inventory = call::<Branches>(&mut self.workspace.peer, &()).await;
        PullFastForwardRequest {
            checkout: None,
            expected_head: inventory.head.unwrap(),
            expected_branch: inventory.current.unwrap(),
        }
    }

    fn ssh_ran(&self) -> bool {
        self.workspace.home.join("ssh-ran").exists()
    }
}

#[test]
fn the_changes_list_tells_how_the_branch_stands_to_its_upstream() {
    run(async {
        let mut remote = Remote::start("", true).await;
        let request = CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
            after: None,
        };
        let expected = |ahead, behind| BranchPosition {
            branch: Some(FilePath::Utf8("refs/heads/main".into())),
            ahead,
            behind,
        };
        remote.commit_here(NOTES, "mine\n");
        remote.commit_elsewhere("theirs.txt", "theirs\n");
        let status = call::<CombinedStatus>(&mut remote.workspace.peer, &request).await;
        assert_eq!(status.position, Some(expected(1, 0)));

        call::<FetchRemote>(
            &mut remote.workspace.peer,
            &FetchRemoteRequest { remote: None },
        )
        .await;
        let status = call::<CombinedStatus>(&mut remote.workspace.peer, &request).await;
        assert_eq!(status.position, Some(expected(1, 1)));
        remote.workspace.stop().await;
    });
}

#[test]
fn push_reaches_an_ssh_remote_and_runs_the_hook() {
    run(async {
        let mut remote = Remote::start("", true).await;
        install_hook(
            &remote.workspace,
            "pre-push",
            "echo \"$1\" > \"$HOME/hook-ran\"",
        );
        remote.commit_here(NOTES, "pushed\n");
        fs::write(remote.workspace.root.join(NOTES), "not committed\n").unwrap();
        let request = remote.displayed().await;
        call::<PushBranch>(&mut remote.workspace.peer, &request).await;
        assert_eq!(
            remote.on_server(&["rev-parse", "main"]).trim(),
            request.expected_head
        );
        assert_eq!(
            fs::read_to_string(remote.workspace.home.join("hook-ran")).unwrap(),
            "origin\n"
        );
        let ssh = fs::read_to_string(remote.workspace.home.join("ssh-ran")).unwrap();
        assert!(
            ssh.contains("git@fixture.invalid git-receive-pack"),
            "{ssh}"
        );
        remote.workspace.stop().await;
    });
}

#[test]
fn a_refused_push_says_why() {
    run(async {
        let mut remote = Remote::start("", true).await;
        remote.commit_elsewhere("theirs.txt", "theirs\n");
        remote.commit_here(NOTES, "mine\n");
        let before = remote.on_server(&["rev-parse", "main"]);
        let request = remote.displayed().await;
        let error = refused::<PushBranch>(&mut remote.workspace.peer, &request).await;
        assert!(error.message.contains("[rejected]"), "{error:?}");
        assert!(!error.message.contains("hint:"), "{error:?}");
        assert_eq!(remote.on_server(&["rev-parse", "main"]), before);
        remote.workspace.stop().await;
    });
}

#[test]
fn a_push_stops_when_the_displayed_branch_moved() {
    run(async {
        let mut remote = Remote::start("", true).await;
        let request = remote.displayed().await;
        remote.commit_here(NOTES, "unseen\n");
        let error = refused::<PushBranch>(&mut remote.workspace.peer, &request).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert!(!remote.ssh_ran());
        remote.workspace.stop().await;
    });
}

#[test]
fn fetch_updates_and_prunes_the_remote_branches_and_brings_tags() {
    run(async {
        let mut remote = Remote::start("", true).await;
        remote.commit_elsewhere("theirs.txt", "theirs\n");
        remote.on_server(&["tag", "v1", "main"]);
        let workspace = &remote.workspace;
        workspace.git(&["update-ref", "refs/remotes/origin/gone", "main"]);
        let head = workspace.git(&["rev-parse", "HEAD"]);
        call::<FetchRemote>(&mut remote.workspace.peer, &FETCH).await;
        let workspace = &remote.workspace;
        assert_eq!(
            workspace.git(&["rev-parse", "origin/main"]),
            remote.on_server(&["rev-parse", "main"])
        );
        let refs = workspace.git(&["for-each-ref", "--format=%(refname)"]);
        assert!(refs.contains("refs/tags/v1"), "{refs}");
        assert!(!refs.contains("origin/gone"), "{refs}");
        assert_eq!(workspace.git(&["rev-parse", "HEAD"]), head);
        remote.workspace.stop().await;
    });
}

#[test]
fn pull_merges_and_converts_files_as_the_user_configured() {
    run(async {
        let mut remote = Remote::start(
            "[core]\n\tautocrlf = true\n[pull]\n\trebase = false\n",
            true,
        )
        .await;
        remote.commit_elsewhere("theirs.txt", "theirs\r\n");
        remote.commit_here(NOTES, "mine\r\n");
        fs::write(remote.workspace.root.join("new.txt"), "untracked\r\n").unwrap();
        let request = remote.displayed().await;
        call::<PullFastForward>(&mut remote.workspace.peer, &request).await;
        let workspace = &remote.workspace;
        assert_eq!(
            workspace.git(&["log", "-1", "--format=%P %an"]),
            format!(
                "{} {} Cate Fixture\n",
                request.expected_head,
                remote.on_server(&["rev-parse", "main"]).trim()
            )
        );
        let read = |name: &str| fs::read(workspace.root.join(name)).unwrap();
        assert_eq!(read("theirs.txt"), b"theirs\r\n");
        assert_eq!(read("new.txt"), b"untracked\r\n");
        assert_eq!(workspace.git(&["show", "HEAD:theirs.txt"]), "theirs\n");
        remote.workspace.stop().await;
    });
}

fn index_edit(path: &str, edit: IndexEdit) -> IndexEditRequest {
    IndexEditRequest {
        checkout: None,
        path: FilePath::Utf8(path.into()),
        previous_path: None,
        edit,
    }
}

async fn stage(peer: &mut ScreenPeer, path: &str) {
    let plan = call::<PrepareIndexEdit>(peer, &index_edit(path, IndexEdit::Stage)).await;
    call::<ApplyIndexEdit>(peer, &plan).await;
}

const PREPARE: CommitPreparationRequest = CommitPreparationRequest { checkout: None };

impl Remote {
    /// The paths the changes list marks as conflicts.
    async fn conflicts(&mut self) -> Vec<FilePath> {
        let request = CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
            after: None,
        };
        let status = call::<CombinedStatus>(&mut self.workspace.peer, &request).await;
        status
            .rows
            .into_iter()
            .filter_map(|row| row.working)
            .filter(|working| working.kind == ChangeKind::Conflicted)
            .map(|working| working.path)
            .collect()
    }

    /// Pull into a conflict, which Git reports.
    async fn pull_conflicts(&mut self) -> PullFastForwardRequest {
        let request = self.displayed().await;
        let error = refused::<PullFastForward>(&mut self.workspace.peer, &request).await;
        assert!(error.message.contains("CONFLICT"), "{error:?}");
        request
    }
}

#[test]
fn a_pull_with_conflicts_can_be_resolved_staged_and_committed() {
    run(async {
        let mut remote = Remote::start("[pull]\n\trebase = false\n", true).await;
        remote.commit_here("gone.txt", "base\n");
        remote.commit_here("other.txt", "base\n");
        let path = remote.server.to_str().unwrap().to_owned();
        remote.workspace.git(&["push", "--quiet", &path, "main"]);
        // They edit both files; here one is edited and the other deleted.
        remote.commit_elsewhere(NOTES, "theirs\n");
        remote.commit_elsewhere("gone.txt", "theirs\n");
        remote.commit_here(NOTES, "mine\n");
        remote.workspace.git(&["rm", "--quiet", "gone.txt"]);
        remote
            .workspace
            .git(&["commit", "--quiet", "-m", "Delete here"]);
        let pulled = remote.pull_conflicts().await;

        let shown = |names: &[&str]| -> Vec<FilePath> {
            names
                .iter()
                .map(|name| FilePath::Utf8((*name).into()))
                .collect()
        };
        assert_eq!(remote.conflicts().await, shown(&["gone.txt", NOTES]));
        let root = remote.workspace.root.clone();
        let peer = &mut remote.workspace.peer;
        let error = refused::<PrepareCommit>(peer, &PREPARE).await;
        assert!(error.message.contains("merge conflicts"), "{error:?}");

        // Discard picks no side.
        let conflicted = fs::read(root.join(NOTES)).unwrap();
        let discard = DiscardRequest {
            checkout: None,
            path: FilePath::Utf8(NOTES.into()),
        };
        let error = refused::<PrepareDiscard>(peer, &discard).await;
        assert!(error.message.contains("merge conflict"), "{error:?}");
        assert_eq!(fs::read(root.join(NOTES)).unwrap(), conflicted);

        // A file without a conflict can still be staged and discarded.
        fs::write(root.join("other.txt"), "staged\n").unwrap();
        stage(peer, "other.txt").await;
        fs::write(root.join("other.txt"), "unwanted\n").unwrap();
        let other = DiscardRequest {
            checkout: None,
            path: FilePath::Utf8("other.txt".into()),
        };
        let plan = call::<PrepareDiscard>(peer, &other).await;
        call::<ApplyDiscard>(peer, &plan).await;
        assert_eq!(
            fs::read_to_string(root.join("other.txt")).unwrap(),
            "staged\n"
        );

        // A resolution that changed since it was shown is refused.
        fs::write(root.join(NOTES), "shown\n").unwrap();
        let request = index_edit(NOTES, IndexEdit::Stage);
        let plan = call::<PrepareIndexEdit>(peer, &request).await;
        fs::write(root.join(NOTES), "both\n").unwrap();
        refused::<ApplyIndexEdit>(peer, &plan).await;
        assert_eq!(remote.conflicts().await, shown(&["gone.txt", NOTES]));

        let peer = &mut remote.workspace.peer;
        stage(peer, NOTES).await;
        assert_eq!(remote.conflicts().await, shown(&["gone.txt"]));
        fs::remove_file(root.join("gone.txt")).unwrap();
        let peer = &mut remote.workspace.peer;
        stage(peer, "gone.txt").await;
        assert_eq!(remote.conflicts().await, shown(&[]));

        let peer = &mut remote.workspace.peer;
        let preparation = call::<PrepareCommit>(peer, &PREPARE).await;
        assert!(preparation.merging);
        let commit = CreateCommitRequest {
            preparation,
            message: "Both".into(),
        };
        call::<CreateCommit>(peer, &commit).await;
        let workspace = &remote.workspace;
        assert_eq!(
            workspace.git(&["log", "-1", "--format=%P %s"]),
            format!(
                "{} {} Both\n",
                pulled.expected_head,
                remote.on_server(&["rev-parse", "main"]).trim()
            )
        );
        assert_eq!(workspace.git(&["show", "HEAD:notes.txt"]), "both\n");
        assert_eq!(workspace.git(&["show", "HEAD:other.txt"]), "staged\n");
        assert_eq!(
            workspace.git(&["ls-tree", "--name-only", "HEAD"]),
            "notes.txt\nother.txt\n"
        );
        let status = workspace.git(&["status"]);
        assert!(status.contains("nothing to commit"), "{status}");
        assert!(!status.contains("merg"), "{status}");
        remote.workspace.stop().await;
    });
}

/// Keeping this side leaves nothing staged, and the merge must still end.
#[test]
fn a_conflict_resolved_to_this_side_finishes_the_merge() {
    run(async {
        let mut remote = Remote::start("[pull]\n\trebase = false\n", true).await;
        remote.commit_elsewhere(NOTES, "theirs\n");
        remote.commit_here(NOTES, "mine\n");
        let pulled = remote.pull_conflicts().await;
        fs::write(remote.workspace.root.join(NOTES), "mine\n").unwrap();
        let peer = &mut remote.workspace.peer;
        stage(peer, NOTES).await;
        let preparation = call::<PrepareCommit>(peer, &PREPARE).await;
        assert_eq!((preparation.staged_files, preparation.merging), (0, true));
        let commit = CreateCommitRequest {
            preparation,
            message: "Mine".into(),
        };
        call::<CreateCommit>(peer, &commit).await;
        let parents = remote.workspace.git(&["log", "-1", "--format=%P"]);
        let theirs = remote.on_server(&["rev-parse", "main"]);
        assert_eq!(parents, format!("{} {theirs}", pulled.expected_head));
        assert_eq!(remote.workspace.staged_text(), "mine\n");
        remote.workspace.stop().await;
    });
}

/// Commit what is staged and answer whether the preparation showed a merge.
async fn commit(peer: &mut ScreenPeer, message: &str) -> bool {
    let preparation = call::<PrepareCommit>(peer, &PREPARE).await;
    let merging = preparation.merging;
    let commit = CreateCommitRequest {
        preparation,
        message: message.into(),
    };
    call::<CreateCommit>(peer, &commit).await;
    merging
}

#[test]
fn a_commit_during_a_rebase_leaves_the_rebase_to_a_terminal() {
    run(async {
        let mut remote = Remote::start("[pull]\n\trebase = true\n", true).await;
        remote.commit_elsewhere(NOTES, "theirs\n");
        remote.commit_here(NOTES, "mine\n");
        remote.pull_conflicts().await;
        let root = remote.workspace.root.clone();
        let peer = &mut remote.workspace.peer;
        let error = refused::<PrepareCommit>(peer, &PREPARE).await;
        assert!(error.message.contains("merge conflicts"), "{error:?}");
        fs::write(root.join(NOTES), "both\n").unwrap();
        stage(peer, NOTES).await;
        assert!(!commit(peer, "Both").await);

        let workspace = &remote.workspace;
        assert!(root.join(".git/rebase-merge").is_dir());
        workspace.git(&["-c", "core.editor=true", "rebase", "--continue"]);
        assert_eq!(
            workspace.git(&["log", "--format=%s", "-2"]),
            "Both\nElsewhere\n"
        );
        assert_eq!(workspace.git(&["show", "HEAD:notes.txt"]), "both\n");
        assert_eq!(workspace.git(&["branch", "--show-current"]), "main\n");
        remote.workspace.stop().await;
    });
}

/// Runs Git that stops at a conflict.
fn stops(workspace: &Workspace, args: &[&str]) {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", &workspace.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(&workspace.root)
        .args(args)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
}

#[test]
fn a_commit_finishes_a_cherry_pick_and_a_revert() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let root = workspace.root.clone();
        workspace.git(&["switch", "--quiet", "-c", "other"]);
        fs::write(root.join(NOTES), "theirs\n").unwrap();
        let date = "--date=2020-01-02T03:04:05+0000";
        let author = "--author=Other <other@fixture.invalid>";
        workspace.git(&["commit", "--quiet", "-am", "Theirs", author, date]);
        workspace.git(&["switch", "--quiet", "main"]);
        fs::write(root.join(NOTES), "mine\n").unwrap();
        workspace.git(&["commit", "--quiet", "-am", "Mine"]);
        let me = workspace.git(&["log", "-1", "--format=%an"]);

        stops(&workspace, &["cherry-pick", "other"]);
        fs::write(root.join(NOTES), "picked\n").unwrap();
        stage(&mut workspace.peer, NOTES).await;
        assert!(!commit(&mut workspace.peer, "Picked").await);
        assert_eq!(
            workspace.git(&["log", "-1", "--format=%an %at %cn %s"]),
            format!("Other 1577934245 {} Picked\n", me.trim())
        );
        assert!(!root.join(".git/CHERRY_PICK_HEAD").exists());

        stops(&workspace, &["revert", "--no-edit", "HEAD~1"]);
        fs::write(root.join(NOTES), "reverted\n").unwrap();
        stage(&mut workspace.peer, NOTES).await;
        assert!(!commit(&mut workspace.peer, "Reverted").await);
        assert_eq!(workspace.git(&["log", "-1", "--format=%an"]), me);
        assert!(!root.join(".git/REVERT_HEAD").exists());
        let status = workspace.git(&["status"]);
        assert!(status.contains("nothing to commit"), "{status}");
        for word in ["cherry", "evert"] {
            assert!(!status.contains(word), "{status}");
        }
        workspace.stop().await;
    });
}

#[test]
fn a_conflicted_file_shows_both_sides_and_unstage_keeps_it() {
    run(async {
        let mut remote = Remote::start("[pull]\n\trebase = false\n", true).await;
        remote.commit_elsewhere(NOTES, "theirs\n");
        remote.commit_here(NOTES, "mine\n");
        remote.pull_conflicts().await;
        let root = remote.workspace.root.clone();
        let conflicted = fs::read_to_string(root.join(NOTES)).unwrap();
        let peer = &mut remote.workspace.peer;
        let request = CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
            after: None,
        };
        let status = call::<CombinedStatus>(peer, &request).await;
        let row = status.rows.into_iter().next().unwrap();
        // Git wrote both sides and three markers around "mine".
        assert_eq!(
            row.net,
            Some(DiffLineCounts {
                additions: 4,
                deletions: 0
            })
        );
        let request = CombinedDiffRequest {
            checkout: None,
            staged: row.staged,
            working: row.working,
        };
        let diff = call::<CombinedDiff>(peer, &request).await.working.unwrap();
        let text = |text: &str| DiffSide::Text { text: text.into() };
        assert_eq!((diff.old, diff.new), (text("mine\n"), text(&conflicted)));
        assert!(conflicted.contains("theirs\n"), "{conflicted}");

        // A file edited after the plan keeps its conflict.
        let request = index_edit(NOTES, IndexEdit::Unstage);
        let plan = call::<PrepareIndexEdit>(peer, &request).await;
        fs::write(root.join(NOTES), "edited\n").unwrap();
        refused::<ApplyIndexEdit>(peer, &plan).await;
        assert_eq!(remote.conflicts().await, [FilePath::Utf8(NOTES.to_owned())]);

        let peer = &mut remote.workspace.peer;
        let plan = call::<PrepareIndexEdit>(peer, &request).await;
        call::<ApplyIndexEdit>(peer, &plan).await;
        assert_eq!(remote.conflicts().await, []);
        let workspace = &remote.workspace;
        assert_eq!(workspace.staged_text(), "mine\n");
        assert_eq!(fs::read_to_string(root.join(NOTES)).unwrap(), "edited\n");
        assert_eq!(workspace.git(&["status", "--short"]), " M notes.txt\n");
        remote.workspace.stop().await;
    });
}

#[test]
fn a_pull_that_would_overwrite_an_edit_is_refused() {
    run(async {
        let mut remote = Remote::start("", true).await;
        remote.commit_elsewhere(NOTES, "theirs\n");
        let notes = remote.workspace.root.join(NOTES);
        fs::write(&notes, "unfinished\n").unwrap();
        let request = remote.displayed().await;
        let error = refused::<PullFastForward>(&mut remote.workspace.peer, &request).await;
        assert!(error.message.contains("would be overwritten"), "{error:?}");
        assert!(error.message.contains(NOTES), "{error:?}");
        assert_eq!(fs::read_to_string(&notes).unwrap(), "unfinished\n");
        let workspace = &remote.workspace;
        assert_eq!(
            workspace.git(&["rev-parse", "HEAD"]).trim(),
            request.expected_head
        );
        assert_eq!(workspace.git(&["status", "--short"]), " M notes.txt\n");
        remote.workspace.stop().await;
    });
}

/// The real `ssh` reaches a fixture server that it does not know, then one
/// whose key needs a passphrase. Nobody can answer either question.
#[test]
fn questions_of_ssh_end_with_a_reason() {
    run(async {
        let mut remote = Remote::start("", true).await;
        let folder = remote.workspace._fixture.root().join("s");
        fs::create_dir(&folder).unwrap();
        let server = cate_test_support::private_ssh(&folder).await;
        let key = server.identity_file.to_str().unwrap();
        let mut protect = Command::new("/usr/bin/ssh-keygen");
        protect.env_clear().env("HOME", folder.join("h"));
        protect.args(["-q", "-p", "-P", "", "-N", "fixture passphrase", "-f", key]);
        assert!(protect.output().unwrap().status.success());
        // `-F` and the options keep ssh away from the real user's files.
        let folder = folder.display();
        let script = |known: &str| {
            format!(
                "exec /usr/bin/ssh -F /dev/null -o GlobalKnownHostsFile=/dev/null \
                 -o UserKnownHostsFile='{folder}/{known}' -o IdentityAgent=none \
                 -o IdentitiesOnly=yes -o IdentityFile='{key}' \"$@\""
            )
        };
        let bin = remote.workspace.home.join("bin");
        let address = format!(
            "ssh://{}:{}{}",
            server.destination,
            server.port,
            remote.server.display()
        );
        remote
            .workspace
            .git(&["remote", "set-url", "origin", &address]);
        remote.commit_here(NOTES, "mine\n");
        let request = remote.displayed().await;
        for (known, reason) in [
            ("unknown_hosts", "Host key verification failed"),
            ("known_hosts", "Permission denied"),
        ] {
            install_program(&bin, "ssh", &script(known));
            let peer = &mut remote.workspace.peer;
            let started = Instant::now();
            for error in [
                refused::<PullFastForward>(peer, &request).await,
                refused::<PushBranch>(peer, &request).await,
            ] {
                assert!(error.message.contains(reason), "{error:?}");
            }
            assert!(started.elapsed() < Duration::from_secs(20));
        }
        remote.workspace.stop().await;
    });
}

#[test]
fn a_missing_https_login_ends_with_a_reason() {
    run(async {
        let mut remote = Remote::start("", true).await;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = [0; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"fixture\"\r\n\
                      Content-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let url = format!("http://{address}/server.git");
        remote.workspace.git(&["remote", "set-url", "origin", &url]);
        let request = remote.displayed().await;
        let peer = &mut remote.workspace.peer;
        let started = Instant::now();
        for error in [
            refused::<PullFastForward>(peer, &request).await,
            refused::<PushBranch>(peer, &request).await,
        ] {
            assert!(
                error.message.contains("could not read Username"),
                "{error:?}"
            );
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        remote.workspace.stop().await;
    });
}

#[test]
fn a_failing_ssh_login_is_shown() {
    run(async {
        let mut remote = Remote::start("", true).await;
        install_program(
            &remote.workspace.home.join("bin"),
            "ssh",
            "echo 'git@fixture.invalid: Permission denied (publickey).' >&2\nexit 255",
        );
        let error = refused::<FetchRemote>(&mut remote.workspace.peer, &FETCH).await;
        assert!(
            error.message.contains("Permission denied (publickey)"),
            "{error:?}"
        );
        remote.workspace.stop().await;
    });
}

/// Asks for a login, then records the one it gets and refuses it.
fn login_server() -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("no login arrived: {error}"),
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut part = [0; 1024];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut part).unwrap() {
                    0 => break,
                    read => request.extend_from_slice(&part[..read]),
                }
            }
            let request = String::from_utf8(request).unwrap();
            let login = request
                .lines()
                .find_map(|line| line.strip_prefix("Authorization: "));
            let status = match login {
                Some(_) => "403 Forbidden",
                None => "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"fixture\"",
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            if let Some(login) = login {
                return login.to_owned();
            }
        }
    });
    (address, server)
}

#[test]
fn an_https_login_comes_from_the_users_credential_helper() {
    run(async {
        let mut remote =
            Remote::start("[credential]\n\thelper = !fixture-credentials\n", true).await;
        install_program(
            &remote.workspace.home.join("bin"),
            "fixture-credentials",
            "[ \"$1\" = get ] && printf 'username=fixture\\npassword=secret\\n'\nexit 0",
        );
        let (address, server) = login_server();
        let url = format!("http://{address}/server.git");
        remote.workspace.git(&["remote", "set-url", "origin", &url]);
        refused::<FetchRemote>(&mut remote.workspace.peer, &FETCH).await;
        // fixture:secret
        assert_eq!(server.join().unwrap(), "Basic Zml4dHVyZTpzZWNyZXQ=");
        remote.workspace.stop().await;
    });
}

#[test]
fn a_password_in_a_remote_address_is_not_shown() {
    run(async {
        let mut remote = Remote::start("", true).await;
        let (address, server) = login_server();
        let url = format!("http://fixture:secret@{address}/server.git");
        remote.workspace.git(&["remote", "set-url", "origin", &url]);
        let error = refused::<FetchRemote>(&mut remote.workspace.peer, &FETCH).await;
        server.join().unwrap();
        assert!(error.message.contains(&address), "{error:?}");
        assert!(!error.message.contains("secret"), "{error:?}");
        remote.workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_contacts_no_remote() {
    run(async {
        let mut remote = Remote::start("", false).await;
        let head = remote.workspace.git(&["rev-parse", "HEAD"]);
        let request = PullFastForwardRequest {
            checkout: None,
            expected_head: head.trim().into(),
            expected_branch: FilePath::Utf8("refs/heads/main".into()),
        };
        let peer = &mut remote.workspace.peer;
        for error in [
            refused::<FetchRemote>(peer, &FETCH).await,
            refused::<PullFastForward>(peer, &request).await,
            refused::<PushBranch>(peer, &request).await,
        ] {
            assert_eq!(error.code, RpcErrorCode::Unauthorized);
        }
        assert!(!remote.ssh_ran());
        remote.workspace.stop().await;
    });
}
