//! Which branch Git operations act on when a branch follows another one, has
//! none of its own on the server, or belongs to a pull request. The servers are
//! bare repositories beside the workspace.
use super::*;
use cate_protocol::repository_rpc::{PublishBranch, PushBranch, PushBranchRequest};

/// A workspace on `main`, which `origin` has too.
struct Origin {
    workspace: Workspace,
    server: PathBuf,
}

impl Origin {
    async fn start() -> Self {
        let workspace = Workspace::start("", true).await;
        let server = Self::bare(&workspace, "server.git");
        let address = server.to_str().unwrap();
        workspace.git(&["remote", "add", "origin", address]);
        workspace.git(&["push", "--quiet", "--set-upstream", "origin", "main"]);
        workspace.git(&["remote", "set-head", "origin", "main"]);
        Self { workspace, server }
    }

    fn bare(workspace: &Workspace, name: &str) -> PathBuf {
        let server = workspace._fixture.root().join(name);
        let address = server.to_str().unwrap();
        workspace.git(&["init", "--quiet", "--bare", "-b", "main", address]);
        server
    }

    fn git(&self, args: &[&str]) -> String {
        self.workspace.git(args)
    }

    /// Every branch of `server` with its commit.
    fn branches(&self, server: &Path) -> BTreeMap<String, String> {
        let format = "--format=%(refname:short) %(objectname)";
        let args = ["-C", server.to_str().unwrap(), "for-each-ref", format];
        self.git(&args)
            .lines()
            .map(|line| line.split_once(' ').unwrap())
            .map(|(name, commit)| (name.into(), commit.into()))
            .collect()
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"]).trim().into()
    }

    fn commit(&self, file: &str) {
        fs::write(self.workspace.root.join(file), file).unwrap();
        self.git(&["add", "--", file]);
        self.git(&["commit", "--quiet", "-m", file]);
    }

    fn displayed(&self) -> PushBranchRequest {
        PushBranchRequest {
            checkout: None,
            expected_head: self.head(),
            expected_branch: FilePath::Utf8(self.git(&["symbolic-ref", "HEAD"]).trim().into()),
        }
    }
}

#[test]
fn a_branch_that_follows_the_one_it_started_from_is_never_pushed_there() {
    run(async {
        let mut origin = Origin::start().await;
        let main = origin.head();
        origin.git(&["checkout", "--quiet", "-b", "one", "--track", "origin/main"]);
        origin.commit("one.txt");
        let one = origin.displayed();
        call::<PushBranch>(&mut origin.workspace.peer, &one).await;
        origin.git(&["checkout", "--quiet", "-b", "two", "--track", "origin/main"]);
        origin.commit("two.txt");
        let two = origin.displayed();
        call::<PublishBranch>(&mut origin.workspace.peer, &two).await;
        assert_eq!(
            origin.branches(&origin.server),
            BTreeMap::from([
                ("main".into(), main),
                ("one".into(), one.expected_head),
                ("two".into(), two.expected_head.clone()),
            ])
        );
        for name in ["one", "two"] {
            let upstream = format!("{name}@{{upstream}}");
            assert_eq!(
                origin.git(&["rev-parse", "--abbrev-ref", &upstream]),
                format!("origin/{name}\n")
            );
        }

        // Someone deleted the branch there; the next push brings it back.
        let server = origin.server.to_str().unwrap();
        origin.git(&["-C", server, "branch", "--quiet", "-D", "two"]);
        origin.git(&["fetch", "--quiet", "--prune"]);
        call::<PublishBranch>(&mut origin.workspace.peer, &two).await;
        assert!(origin.branches(&origin.server).contains_key("two"));
        origin.workspace.stop().await;
    });
}

#[test]
fn a_pull_request_checkout_pushes_to_the_branch_of_the_pull_request() {
    run(async {
        let mut origin = Origin::start().await;
        let main = origin.head();
        // A branch here and one of a fork, as `gh pr checkout --branch` follows
        // them. The fork is no remote, only an address.
        origin.git(&["push", "--quiet", "origin", "main:feature"]);
        origin.git(&[
            "checkout",
            "--quiet",
            "-b",
            "cate-pr-9",
            "--track",
            "origin/feature",
        ]);
        origin.commit("nine.txt");
        let nine = origin.displayed();
        call::<PublishBranch>(&mut origin.workspace.peer, &nine).await;

        let fork = Origin::bare(&origin.workspace, "fork.git");
        let address = fork.to_str().unwrap();
        origin.git(&["push", "--quiet", address, "main:patch/one"]);
        origin.git(&[
            "checkout",
            "--quiet",
            "--no-track",
            "-b",
            "cate-pr-10",
            "main",
        ]);
        origin.git(&["config", "branch.cate-pr-10.remote", address]);
        origin.git(&["config", "branch.cate-pr-10.merge", "refs/heads/patch/one"]);
        origin.commit("ten.txt");
        let ten = origin.displayed();
        call::<PushBranch>(&mut origin.workspace.peer, &ten).await;

        assert_eq!(
            origin.branches(&origin.server),
            BTreeMap::from([
                ("main".into(), main),
                ("feature".into(), nine.expected_head)
            ])
        );
        assert_eq!(
            origin.branches(&fork),
            BTreeMap::from([("patch/one".into(), ten.expected_head)])
        );
        origin.workspace.stop().await;
    });
}

#[test]
fn a_fork_that_takes_no_pushes_says_so() {
    run(async {
        let mut origin = Origin::start().await;
        origin.git(&["checkout", "--quiet", "--no-track", "-b", "cate-pr-9"]);
        origin.git(&["config", "branch.cate-pr-9.remote", "origin"]);
        origin.git(&["config", "branch.cate-pr-9.merge", "refs/pull/9/head"]);
        origin.commit("nine.txt");
        let before = origin.branches(&origin.server);
        let request = origin.displayed();
        let peer = &mut origin.workspace.peer;
        for error in [
            refused::<PushBranch>(peer, &request).await,
            refused::<PublishBranch>(peer, &request).await,
        ] {
            assert!(
                error.message.contains("fork that does not accept pushes"),
                "{error:?}"
            );
        }
        assert_eq!(origin.branches(&origin.server), before);
        origin.workspace.stop().await;
    });
}
