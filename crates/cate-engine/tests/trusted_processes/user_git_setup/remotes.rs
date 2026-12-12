//! Push, Fetch and Pull reach the remotes the user's Git reaches. A program
//! named `ssh` on the fixture's PATH runs the server's side on this machine.
use super::{commits::install_hook, *};
use cate_protocol::repository_rpc::{
    Branches, CommitPreparationRequest, CreateCommit, CreateCommitRequest, FetchRemote,
    FetchRemoteRequest, PrepareCommit, PullFastForward, PullFastForwardRequest, PushBranch,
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

#[test]
fn a_pull_with_conflicts_can_be_resolved_and_committed() {
    run(async {
        let mut remote = Remote::start("[pull]\n\trebase = false\n", true).await;
        remote.commit_elsewhere(NOTES, "theirs\n");
        remote.commit_here(NOTES, "mine\n");
        let request = remote.displayed().await;
        let error = refused::<PullFastForward>(&mut remote.workspace.peer, &request).await;
        assert!(error.message.contains("CONFLICT"), "{error:?}");
        let prepare = CommitPreparationRequest { checkout: None };
        let peer = &mut remote.workspace.peer;
        let error = refused::<PrepareCommit>(peer, &prepare).await;
        assert!(error.message.contains("conflicts"), "{error:?}");

        fs::write(remote.workspace.root.join(NOTES), "both\n").unwrap();
        remote.workspace.git(&["add", "--", NOTES]);
        let peer = &mut remote.workspace.peer;
        let commit = CreateCommitRequest {
            preparation: call::<PrepareCommit>(peer, &prepare).await,
            message: "Both".into(),
        };
        call::<CreateCommit>(peer, &commit).await;
        let workspace = &remote.workspace;
        assert_eq!(
            workspace.git(&["log", "-1", "--format=%P %s"]),
            format!(
                "{} {} Both\n",
                request.expected_head,
                remote.on_server(&["rev-parse", "main"]).trim()
            )
        );
        let status = workspace.git(&["status"]);
        assert!(status.contains("nothing to commit"), "{status}");
        assert!(!status.contains("merg"), "{status}");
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
