//! Starting a worktree with the user's Git and `gh`. `gh` is a fixture.
use super::{NOTES, Workspace, call, commits::install_hook, install_program, refused, run};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        FetchRemote, FetchRemoteRequest, LinkedCheckout, OpenPullRequest, OpenPullRequests,
        ReadWorktreeBases, StartWorktree, StartWorktreeRequest, StartedWorktree, WorktreeBase,
        WorktreeBases,
    },
};
use std::{fs, path::PathBuf};

const HOOKS: &str = "[core]\n\thooksPath = ~/hooks\n";

fn request(name: &str, from: WorktreeBase) -> StartWorktreeRequest {
    StartWorktreeRequest {
        name: name.into(),
        from,
    }
}

fn branch(name: &str) -> WorktreeBase {
    WorktreeBase::Branch(FilePath::Utf8(name.into()))
}

async fn bases(workspace: &mut Workspace) -> WorktreeBases {
    call::<ReadWorktreeBases>(&mut workspace.peer, &()).await
}

/// The folder of a started worktree.
fn folder(started: &StartedWorktree) -> PathBuf {
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &started.worktree.checkout
    else {
        panic!("not ready: {started:?}");
    };
    path.into()
}

async fn records(workspace: &mut Workspace) -> Vec<cate_model::Worktree> {
    let snapshot = super::super::caption_snapshot(&mut workspace.peer).await;
    snapshot.document.worktrees.into_values().collect()
}

fn in_checkout(workspace: &Workspace, started: &StartedWorktree, args: &[&str]) -> String {
    let path = folder(started);
    let mut all = vec!["-C", path.to_str().unwrap()];
    all.extend(args);
    workspace.git(&all)
}

#[test]
fn a_typed_name_becomes_a_branch_a_folder_and_a_label() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let typed = request("fix the login bug", WorktreeBase::Head);
        let started = call::<StartWorktree>(&mut workspace.peer, &typed).await;
        assert_eq!(started.warning, None);
        let path = workspace.root.join(".cate/worktrees/fix-the-login-bug");
        assert_eq!(folder(&started), path);
        assert_eq!(fs::read_to_string(path.join(NOTES)).unwrap(), "first\n");
        let current = in_checkout(&workspace, &started, &["branch", "--show-current"]);
        assert_eq!(current, "fix-the-login-bug\n");
        let [record] = records(&mut workspace).await.try_into().unwrap();
        assert_eq!(record.path, path.to_str().unwrap());
        assert_eq!(record.label.as_deref(), Some("fix the login bug"));
        assert_eq!(record.status, cate_model::WorktreeStatus::Ready);
        assert_ne!(record.color, cate_model::PRIMARY_WORKTREE_COLOR);
        // Cate's folder does not show as a change of the primary checkout.
        assert_eq!(
            workspace.git(&["status", "--porcelain", "--untracked-files=all"]),
            "?? .cate/.gitignore\n"
        );

        let error = refused::<StartWorktree>(&mut workspace.peer, &typed).await;
        assert!(error.message.contains("already exists at"), "{error:?}");
        fs::write(workspace.root.join(".cate/.gitignore"), "mine\n").unwrap();
        let plain = request("feat/x", WorktreeBase::Head);
        let started = call::<StartWorktree>(&mut workspace.peer, &plain).await;
        assert!(folder(&started).ends_with("feat-x"));
        assert_eq!(
            fs::read_to_string(workspace.root.join(".cate/.gitignore")).unwrap(),
            "mine\n"
        );
        let labels: Vec<_> = records(&mut workspace).await;
        assert!(labels.iter().any(|record| record.label.is_none()));
        for name in ["  ", "!!!", ".."] {
            let error =
                refused::<StartWorktree>(&mut workspace.peer, &request(name, WorktreeBase::Head))
                    .await;
            assert_eq!(error.code, RpcErrorCode::InvalidRequest);
        }
        workspace.stop().await;
    });
}

#[test]
fn a_worktree_starts_from_a_fetched_branch() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let server = workspace._fixture.root().join("server.git");
        let server = server.to_str().unwrap();
        workspace.git(&["init", "--quiet", "--bare", "-b", "main", server]);
        workspace.git(&["remote", "add", "origin", server]);
        workspace.git(&["push", "--quiet", "origin", "main"]);
        workspace.git(&["remote", "set-head", "origin", "main"]);
        // A newer commit that only the server has.
        let newer = workspace.git(&[
            "-c",
            "user.name=Elsewhere",
            "commit-tree",
            "-p",
            "main",
            "-m",
            "Newer",
            "main^{tree}",
        ]);
        let target = format!("{}:refs/heads/topic", newer.trim());
        workspace.git(&["push", "--quiet", server, &target]);
        let names = |bases: &WorktreeBases| -> Vec<String> {
            let branches = bases.branches.branches.iter();
            branches
                .map(|branch| match &branch.name {
                    FilePath::Utf8(name) => name.clone(),
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        let known = names(&bases(&mut workspace).await);
        assert_eq!(known, ["refs/heads/main", "refs/remotes/origin/main"]);
        let origin = FetchRemoteRequest { remote: None };
        call::<FetchRemote>(&mut workspace.peer, &origin).await;
        let fetched = bases(&mut workspace).await;
        assert!(names(&fetched).contains(&"refs/remotes/origin/topic".to_owned()));
        let listed = call::<OpenPullRequests>(&mut workspace.peer, &()).await;
        assert!(listed.is_empty(), "no gh, no pull requests");

        let remote = request("from remote", branch("refs/remotes/origin/topic"));
        let started = call::<StartWorktree>(&mut workspace.peer, &remote).await;
        assert_eq!(
            in_checkout(&workspace, &started, &["rev-parse", "HEAD"]),
            newer
        );
        for name in ["refs/tags/v1", "main", "--orphan"] {
            let error =
                refused::<StartWorktree>(&mut workspace.peer, &request("other", branch(name)))
                    .await;
            assert_eq!(error.code, RpcErrorCode::InvalidRequest, "{name}");
        }
        assert_eq!(records(&mut workspace).await.len(), 1);
        workspace.stop().await;
    });
}

#[test]
fn a_refusal_of_git_leaves_no_worktree_and_a_failed_hook_keeps_it() {
    run(async {
        let mut workspace = Workspace::start(HOOKS, true).await;
        workspace.git(&["branch", "taken"]);
        let taken = request("taken", WorktreeBase::Head);
        let error = refused::<StartWorktree>(&mut workspace.peer, &taken).await;
        assert!(error.message.contains("already exists"), "{error:?}");
        assert!(!workspace.root.join(".cate/worktrees/taken").exists());
        assert!(records(&mut workspace).await.is_empty());

        install_hook(
            &workspace,
            "post-checkout",
            "echo 'no dependencies' >&2\nexit 1",
        );
        let hooked = request("hooked", WorktreeBase::Head);
        let started = call::<StartWorktree>(&mut workspace.peer, &hooked).await;
        let warning = started.warning.unwrap();
        assert!(warning.contains("no dependencies"), "{warning}");
        assert_eq!(records(&mut workspace).await.len(), 1);
        workspace.stop().await;
    });
}

/// `gh` lists pull request 7 and checks it out from the local branch `theirs`.
const GH: &str = r#"echo "$GH_PROMPT_DISABLED $PWD $*" >> "$HOME/gh-ran"
case "$1 $2" in
"pr list") echo '[{"number":7,"title":"Fix it","headRefName":"fix/it","author":{"login":"ada"},"isCrossRepository":true},{"number":8,"title":"Gone","headRefName":"gone","author":null,"isCrossRepository":false}]' ;;
"pr checkout") [ "$3" = 7 ] || { git checkout --quiet -b "$5"; echo 'no pull requests found' >&2; exit 1; }
git checkout --quiet -b "$5" theirs ;;
*) exit 9 ;;
esac"#;

#[test]
fn the_users_gh_lists_and_checks_out_a_pull_request() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let pull = |number| request("fix/it", WorktreeBase::PullRequest(number));
        let error = refused::<StartWorktree>(&mut workspace.peer, &pull(7)).await;
        assert!(error.message.contains("GitHub CLI (gh)"), "{error:?}");

        install_program(&workspace.home.join("bin"), "gh", GH);
        let listed = call::<OpenPullRequests>(&mut workspace.peer, &()).await;
        let [first, second] = listed.as_slice() else {
            panic!("{listed:?}");
        };
        assert_eq!(
            first,
            &OpenPullRequest {
                number: 7,
                title: "Fix it".into(),
                branch: "fix/it".into(),
                author: "ada".into(),
                fork: true,
            }
        );
        assert_eq!((second.author.as_str(), second.fork), ("", false));

        workspace.git(&["branch", "theirs"]);
        // The person's own branch of that name is left alone.
        workspace.git(&["branch", "cate-pr-7"]);
        let started = call::<StartWorktree>(&mut workspace.peer, &pull(7)).await;
        assert!(folder(&started).ends_with("pr-7-fix-it"));
        assert_eq!(
            in_checkout(&workspace, &started, &["branch", "--show-current"]),
            "cate-pr-7-2\n"
        );
        let [record] = records(&mut workspace).await.try_into().unwrap();
        assert_eq!(record.label.as_deref(), Some("#7 fix/it"));
        assert_eq!(record.pr_number, Some(7));

        // One that `gh` cannot check out leaves nothing behind.
        let error = refused::<StartWorktree>(&mut workspace.peer, &pull(8)).await;
        assert!(error.message.contains("could not be found"), "{error:?}");
        assert!(!workspace.root.join(".cate/worktrees/pr-8-fix-it").exists());
        assert!(!workspace.git(&["branch"]).contains("cate-pr-8"));
        assert_eq!(records(&mut workspace).await.len(), 1);
        let ran = fs::read_to_string(workspace.home.join("gh-ran")).unwrap();
        assert!(ran.lines().all(|line| line.starts_with("1 ")), "{ran}");
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_starts_no_worktree() {
    run(async {
        let mut workspace = Workspace::start("", false).await;
        install_program(&workspace.home.join("bin"), "gh", GH);
        let peer = &mut workspace.peer;
        for error in [
            refused::<ReadWorktreeBases>(peer, &()).await,
            refused::<OpenPullRequests>(peer, &()).await,
            refused::<StartWorktree>(peer, &request("topic", WorktreeBase::Head)).await,
            refused::<StartWorktree>(peer, &request("pr", WorktreeBase::PullRequest(7))).await,
        ] {
            assert_eq!(error.code, RpcErrorCode::Unauthorized);
        }
        assert!(!workspace.root.join(".cate").exists());
        assert!(!workspace.home.join("gh-ran").exists());
        workspace.stop().await;
    });
}
