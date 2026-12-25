//! Which branch Git operations act on when a branch follows another one, has
//! none of its own on the server, or belongs to a pull request. The servers are
//! bare repositories beside the workspace.
use super::*;
use cate_protocol::repository_rpc::{
    BaseStanding, CheckoutSummary, FetchRemote, FetchRemoteRequest, PublishBranch, PushBranch,
    PushBranchRequest, ReadWorktreeBases, StartWorktree, StartWorktreeRequest, WorktreeBase,
    WorktreeBasesRequest, WorktreeSummaries,
};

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

    /// Someone else's commit on `main` of the server, not fetched yet.
    fn advance_main(&self) {
        let server = self.server.to_str().unwrap();
        let args = [
            "commit-tree",
            "-p",
            "main",
            "-m",
            "Elsewhere",
            "main^{tree}",
        ];
        let author = ["-C", server, "-c", "user.name=Elsewhere"];
        let commit = self.git(&[author.as_slice(), args.as_slice()].concat());
        self.git(&["-C", server, "update-ref", "refs/heads/main", commit.trim()]);
    }

    /// How the workspace's own checkout stands.
    async fn standing(&mut self) -> CheckoutSummary {
        standing(&mut self.workspace).await
    }

    fn displayed(&self) -> PushBranchRequest {
        PushBranchRequest {
            checkout: None,
            expected_head: self.head(),
            expected_branch: FilePath::Utf8(self.git(&["symbolic-ref", "HEAD"]).trim().into()),
        }
    }
}

async fn standing(workspace: &mut Workspace) -> CheckoutSummary {
    let reports = call::<WorktreeSummaries>(&mut workspace.peer, &()).await;
    let mut checkouts = reports.checkouts.into_iter();
    let primary = checkouts.find(|report| report.path.is_none());
    primary.unwrap().summary
}

fn base(name: &str, ahead: u32, behind: u32) -> Option<BaseStanding> {
    Some(BaseStanding {
        name: FilePath::Utf8(name.into()),
        ahead,
        behind,
    })
}

/// Legacy "a new branch starts from the default branch of origin" and "is not
/// set to follow it".
#[test]
fn a_new_branch_starts_at_the_default_branch_of_origin_and_does_not_follow_it() {
    run(async {
        let mut origin = Origin::start().await;
        origin.advance_main();
        origin.git(&["fetch", "--quiet"]);
        origin.git(&["checkout", "--quiet", "-b", "rootwork"]);
        origin.commit("rootwork.txt");
        // The person's own Git would let every new branch follow its base.
        origin.git(&["config", "branch.autoSetupMerge", "always"]);
        let request = WorktreeBasesRequest { fetch: false };
        let bases = call::<ReadWorktreeBases>(&mut origin.workspace.peer, &request).await;
        let base = FilePath::Utf8("refs/remotes/origin/main".into());
        assert_eq!(bases.default, Some(base.clone()));
        for (name, from) in [
            ("fresh", WorktreeBase::Default),
            ("picked", WorktreeBase::Branch(base)),
        ] {
            let request = StartWorktreeRequest {
                name: name.into(),
                from,
            };
            call::<StartWorktree>(&mut origin.workspace.peer, &request).await;
            assert_eq!(
                origin.git(&["rev-parse", name]),
                origin.git(&["rev-parse", "origin/main"])
            );
            let format = "--format=%(upstream)";
            let reference = format!("refs/heads/{name}");
            assert_eq!(origin.git(&["for-each-ref", format, &reference]), "\n");
        }
        origin.workspace.stop().await;
    });
}

/// Legacy "without a remote the base is the local main".
#[test]
fn a_fetch_takes_origin_else_the_remote_of_git_and_none_is_no_error() {
    run(async {
        let mut origin = Origin::start().await;
        let other = Origin::bare(&origin.workspace, "other.git");
        let other = other.to_str().unwrap();
        let fetch = FetchRemoteRequest { remote: None };
        let server = origin.server.to_str().unwrap().to_owned();
        origin.git(&["push", "--quiet", &server, "main:one"]);
        origin.git(&["push", "--quiet", other, "main:two"]);
        origin.git(&["remote", "add", "company", other]);
        // The branch follows another remote; origin still comes first.
        origin.git(&["config", "branch.main.remote", "company"]);
        let known = |origin: &Origin| {
            let format = "--format=%(refname:short)";
            origin.git(&[
                "for-each-ref",
                format,
                "refs/remotes/origin/one",
                "refs/remotes/company",
            ])
        };
        call::<FetchRemote>(&mut origin.workspace.peer, &fetch).await;
        assert_eq!(known(&origin), "origin/one\n");
        origin.git(&["remote", "remove", "origin"]);
        call::<FetchRemote>(&mut origin.workspace.peer, &fetch).await;
        assert_eq!(known(&origin), "company/two\n");
        origin.git(&["remote", "remove", "company"]);
        call::<FetchRemote>(&mut origin.workspace.peer, &fetch).await;
        assert_eq!(origin.standing().await.base, base("refs/heads/main", 0, 0));
        origin.workspace.stop().await;
    });
}

/// Legacy "opens an existing branch as it is, a remote one as a local branch".
#[test]
fn an_existing_branch_is_opened_as_it_is() {
    run(async {
        let mut origin = Origin::start().await;
        let team = Origin::bare(&origin.workspace, "team.git");
        origin.git(&["remote", "add", "team/fork", team.to_str().unwrap()]);
        origin.git(&["checkout", "--quiet", "-b", "feat/x"]);
        origin.commit("x.txt");
        origin.git(&["push", "--quiet", "team/fork", "feat/x"]);
        origin.git(&["push", "--quiet", "origin", "feat/x:both"]);
        origin.git(&["checkout", "--quiet", "main"]);
        origin.git(&["branch", "--quiet", "local", "feat/x"]);
        origin.git(&["branch", "--quiet", "both", "main"]);
        origin.git(&["branch", "--quiet", "-D", "feat/x"]);
        let tip = origin.git(&["rev-parse", "local"]);
        let main = origin.git(&["rev-parse", "main"]);
        for (reference, name, commit, upstream) in [
            ("refs/heads/local", "local", &tip, ""),
            (
                "refs/remotes/team/fork/feat/x",
                "feat/x",
                &tip,
                "team/fork/feat/x",
            ),
            // The person's own branch of that name is the one meant.
            ("refs/remotes/origin/both", "both", &main, ""),
        ] {
            let request = StartWorktreeRequest {
                name: String::new(),
                from: WorktreeBase::Existing(FilePath::Utf8(reference.into())),
            };
            call::<StartWorktree>(&mut origin.workspace.peer, &request).await;
            let folder = origin.workspace.root.join(".cate/worktrees");
            let folder = folder.join(name.replace('/', "-"));
            let folder = folder.to_str().unwrap();
            let current = origin.git(&["-C", folder, "branch", "--show-current"]);
            assert_eq!(current, format!("{name}\n"));
            assert_eq!(&origin.git(&["-C", folder, "rev-parse", "HEAD"]), commit);
            let format = "--format=%(upstream:short)";
            let local = format!("refs/heads/{name}");
            assert_eq!(
                origin.git(&["for-each-ref", format, &local]),
                format!("{upstream}\n")
            );
        }
        for reference in ["refs/heads/gone", "refs/heads/--detach", "refs/tags/v1"] {
            let request = StartWorktreeRequest {
                name: String::new(),
                from: WorktreeBase::Existing(FilePath::Utf8(reference.into())),
            };
            refused::<StartWorktree>(&mut origin.workspace.peer, &request).await;
        }
        let folder = origin.workspace.root.join(".cate/worktrees");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 3);
        origin.workspace.stop().await;
    });
}

#[test]
fn a_remote_that_reads_as_an_option_is_never_given_to_git() {
    run(async {
        let mut origin = Origin::start().await;
        origin.git(&["checkout", "--quiet", "-b", "topic"]);
        origin.commit("topic.txt");
        let ran = origin.workspace.home.join("ran");
        let option = format!("--receive-pack=touch {};", ran.display());
        origin.git(&["config", "branch.topic.remote", &option]);
        origin.git(&["config", "branch.topic.merge", "refs/heads/topic"]);
        let before = origin.branches(&origin.server);
        let displayed = origin.displayed();
        let error = refused::<PushBranch>(&mut origin.workspace.peer, &displayed).await;
        assert_eq!(
            error.message,
            "The remote configured for this branch has an invalid name."
        );
        assert!(!ran.exists());
        assert_eq!(origin.branches(&origin.server), before);
        origin.workspace.stop().await;
    });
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

#[test]
fn a_checkout_is_measured_against_the_base_and_its_own_upstream() {
    run(async {
        const MAIN: &str = "refs/remotes/origin/main";
        let mut origin = Origin::start().await;
        let on_main = origin.standing().await;
        assert_eq!(on_main.upstream.as_deref(), Some("origin/main"));
        assert_eq!((on_main.unpublished, on_main.unshared), (0, 0));
        assert_eq!(on_main.base, base(MAIN, 0, 0));

        // It follows main only because it started there.
        origin.git(&[
            "checkout",
            "--quiet",
            "-b",
            "topic",
            "--track",
            "origin/main",
        ]);
        origin.commit("one.txt");
        let new = origin.standing().await;
        assert_eq!((new.upstream, new.ahead, new.behind), (None, 0, 0));
        assert_eq!((new.unpublished, new.unshared), (1, 1));
        assert_eq!(new.base, base(MAIN, 1, 0));

        origin.git(&["push", "--quiet", "--set-upstream", "origin", "topic"]);
        origin.commit("two.txt");
        origin.advance_main();
        origin.git(&["fetch", "--quiet"]);
        let published = origin.standing().await;
        assert_eq!(published.upstream.as_deref(), Some("origin/topic"));
        assert_eq!((published.ahead, published.behind), (1, 0));
        assert_eq!((published.unpublished, published.unshared), (1, 1));
        assert_eq!(published.base, base(MAIN, 2, 1));

        let server = origin.server.to_str().unwrap();
        origin.git(&["-C", server, "branch", "--quiet", "-D", "topic"]);
        origin.git(&["fetch", "--quiet", "--prune"]);
        let deleted = origin.standing().await;
        assert_eq!((deleted.upstream, deleted.ahead), (None, 0));
        assert_eq!((deleted.unpublished, deleted.unshared), (2, 2));

        // A pull request's checkout follows a branch of another name.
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
        let nine = origin.standing().await;
        assert_eq!(nine.upstream.as_deref(), Some("origin/feature"));
        assert_eq!(nine.ahead, 1);
        origin.workspace.stop().await;
    });
}

#[test]
fn the_base_is_the_default_branch_of_origin_whatever_its_name() {
    run(async {
        let mut origin = Origin::start().await;
        origin.git(&["push", "--quiet", "origin", "main:develop"]);
        origin.git(&["remote", "set-head", "origin", "develop"]);
        let standing = origin.standing().await;
        assert_eq!(standing.base, base("refs/remotes/origin/develop", 0, 0));
        // Its branch was renamed there since.
        let head = "refs/remotes/origin/HEAD";
        origin.git(&["symbolic-ref", head, "refs/remotes/origin/renamed"]);
        let standing = origin.standing().await;
        assert_eq!(standing.base, base("refs/remotes/origin/main", 0, 0));
        origin.workspace.stop().await;

        let mut alone = Workspace::start("", true).await;
        alone.git(&["checkout", "--quiet", "-b", "topic"]);
        let here = self::standing(&mut alone).await;
        assert_eq!(
            (here.upstream, here.unpublished, here.unshared),
            (None, 1, 0)
        );
        assert_eq!(here.base, base("refs/heads/main", 0, 0));
        alone.stop().await;
    });
}
