//! What the worktree menu shows of every checkout, and publishing a branch
//! with the user's Git and `gh`. `gh` is a fixture.
use super::{NOTES, Workspace, call, install_program, refused, run};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        CreatePullRequest, LinkedCheckout, LinkedWorktree, PublishBranch, PullRequestChecks,
        PullRequestState, PushBranchRequest, StartWorktree, StartWorktreeRequest, WorktreeBase,
        WorktreePullRequests, WorktreePullRequestsRequest, WorktreeRepositorySelection,
        WorktreeSummaries,
    },
};
use std::{collections::BTreeMap, fs, path::PathBuf};

async fn start(workspace: &mut Workspace, name: &str) -> LinkedWorktree {
    let request = StartWorktreeRequest {
        name: name.into(),
        from: WorktreeBase::Head,
    };
    call::<StartWorktree>(&mut workspace.peer, &request)
        .await
        .worktree
}

fn path(worktree: &LinkedWorktree) -> String {
    match &worktree.checkout {
        LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } => path.clone(),
        other => panic!("{other:?}"),
    }
}

/// The displayed state of `worktree`, or of the primary checkout.
fn displayed(
    workspace: &Workspace,
    worktree: Option<&LinkedWorktree>,
    branch: &str,
) -> PushBranchRequest {
    let folder = worktree.map_or_else(|| workspace.root.to_str().unwrap().to_owned(), path);
    PushBranchRequest {
        checkout: worktree.map(|worktree| WorktreeRepositorySelection {
            registration: worktree.registration.clone(),
            observation: worktree.observation.clone().unwrap(),
        }),
        expected_head: workspace
            .git(&["-C", &folder, "rev-parse", "HEAD"])
            .trim()
            .into(),
        expected_branch: FilePath::Utf8(format!("refs/heads/{branch}")),
    }
}

/// A bare `origin` beside the workspace.
fn origin(workspace: &Workspace) -> PathBuf {
    let server = workspace._fixture.root().join("server.git");
    let address = server.to_str().unwrap();
    workspace.git(&["init", "--quiet", "--bare", "-b", "main", address]);
    workspace.git(&["remote", "add", "origin", address]);
    server
}

#[test]
fn every_ready_checkout_reports_its_status() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = start(&mut workspace, "topic").await;
        let other = start(&mut workspace, "other").await;
        fs::write(PathBuf::from(path(&topic)).join(NOTES), "changed\n").unwrap();
        fs::write(PathBuf::from(path(&topic)).join("new.txt"), "new\n").unwrap();
        let reports = call::<WorktreeSummaries>(&mut workspace.peer, &()).await;
        assert!(reports.repository_present);
        let reports = reports.checkouts;
        assert_eq!(reports.len(), 3);
        let of = |path: Option<String>| {
            let path = path.map(FilePath::Utf8);
            let report = reports.iter().find(|report| report.path == path);
            report.unwrap().summary.clone()
        };
        let changed = of(Some(path(&topic)));
        assert_eq!((changed.unstaged, changed.untracked), (1, 1));
        assert!(!of(Some(path(&other))).dirty());
        assert_eq!(
            of(None).branch,
            Some(FilePath::Utf8("refs/heads/main".into()))
        );

        fs::remove_dir_all(path(&other)).unwrap();
        let reports = call::<WorktreeSummaries>(&mut workspace.peer, &()).await;
        assert_eq!(
            reports.checkouts.len(),
            2,
            "a missing checkout has no status"
        );
        workspace.stop().await;
    });
}

#[test]
fn a_new_branch_is_published_under_its_own_name() {
    run(async {
        // What `git push` would do by itself is the user's business.
        let mut workspace = Workspace::start("[push]\n\tdefault = nothing\n", true).await;
        let server = origin(&workspace);
        let topic = start(&mut workspace, "topic").await;
        let request = displayed(&workspace, Some(&topic), "topic");
        call::<PublishBranch>(&mut workspace.peer, &request).await;
        let server = server.to_str().unwrap();
        let on_server = |name: &str| workspace.git(&["-C", server, "rev-parse", name]);
        assert_eq!(on_server("topic").trim(), request.expected_head);
        assert!(
            workspace
                .git(&["-C", server, "branch", "--list", "main"])
                .is_empty()
        );

        let stale = PushBranchRequest {
            expected_branch: FilePath::Utf8("refs/heads/other".into()),
            ..request.clone()
        };
        let error = refused::<PublishBranch>(&mut workspace.peer, &stale).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        let tag = PushBranchRequest {
            expected_branch: FilePath::Utf8("refs/tags/v1".into()),
            ..request
        };
        let error = refused::<PublishBranch>(&mut workspace.peer, &tag).await;
        assert_eq!(error.code, RpcErrorCode::InvalidRequest);
        workspace.stop().await;
    });
}

/// `gh` knows pull request 7 and the one of `topic`; it creates one unless
/// `$HOME/exists` is there.
const GH: &str = r#"echo "$GH_PROMPT_DISABLED $PWD $*" >> "$HOME/gh-ran"
case "$1 $2 $3" in
"pr view 7") echo '{"number":7,"state":"MERGED","url":"https://github.com/o/r/pull/7","isDraft":false}' ;;
"pr view topic") case "$*" in
*--jq*) echo 'https://github.com/o/r/pull/9' ;;
*) echo '{"number":9,"state":"OPEN","url":"https://github.com/o/r/pull/9","isDraft":true}' ;;
esac ;;
"pr create --fill") [ -e "$HOME/exists" ] && exit 1
printf 'Creating pull request\nhttps://github.com/o/r/pull/8\n' ;;
*) echo 'no pull requests found for this branch' >&2; exit 1 ;;
esac"#;

#[test]
fn the_users_gh_finds_the_pull_request_of_each_checkout() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = start(&mut workspace, "topic").await;
        let review = start(&mut workspace, "review").await;
        start(&mut workspace, "plain").await;
        let request = WorktreePullRequestsRequest {
            numbers: BTreeMap::from([(path(&review), 7)]),
            only: None,
        };
        let none = call::<WorktreePullRequests>(&mut workspace.peer, &request).await;
        assert!(none.found.is_empty());
        assert_eq!(none.unknown.len(), 3, "no gh, no answer");

        install_program(&workspace.home.join("bin"), "gh", GH);
        let report = call::<WorktreePullRequests>(&mut workspace.peer, &request).await;
        assert_eq!(report.unknown, []);
        let mut found = report.found;
        found.sort_by_key(|found| found.number);
        let [seven, nine] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!(seven.path, FilePath::Utf8(path(&review)));
        assert_eq!(
            (seven.state, seven.draft),
            (PullRequestState::Merged, false)
        );
        assert_eq!(nine.path, FilePath::Utf8(path(&topic)));
        assert_eq!((nine.state, nine.draft), (PullRequestState::Open, true));
        assert_eq!(nine.url, "https://github.com/o/r/pull/9");
        workspace.stop().await;
    });
}

#[test]
fn the_primary_checkout_has_a_pull_request_only_off_the_base_branch() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        install_program(&workspace.home.join("bin"), "gh", GH);
        let all = WorktreePullRequestsRequest::default();
        let on_base = call::<WorktreePullRequests>(&mut workspace.peer, &all).await;
        assert!(on_base.found.is_empty() && on_base.unknown.is_empty());
        assert!(!workspace.home.join("gh-ran").exists(), "gh was asked");

        workspace.git(&["checkout", "--quiet", "-b", "topic"]);
        let report = call::<WorktreePullRequests>(&mut workspace.peer, &all).await;
        let [pull] = report.found.as_slice() else {
            panic!("{report:?}");
        };
        let root = workspace.root.to_str().unwrap().to_owned();
        assert_eq!((pull.number, &pull.path), (9, &FilePath::Utf8(root)));
        workspace.stop().await;
    });
}

/// A stand-in for `gh` that prints the file of the asked name.
const RECORDED: &str = r#"case "$1 $2" in
"pr view") if [ -e "$HOME/pulls/$3" ]; then cat "$HOME/pulls/$3"
elif [ -e "$HOME/offline" ]; then echo 'error connecting to api.github.com' >&2; exit 1
else echo "no pull requests found for branch \"$3\"" >&2; exit 1; fi ;;
*) exit 1 ;;
esac"#;

#[test]
fn checks_and_later_commits_of_a_pull_request_are_told_and_silence_is_unknown() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = start(&mut workspace, "topic").await;
        let other = start(&mut workspace, "other").await;
        install_program(&workspace.home.join("bin"), "gh", RECORDED);
        let pulls = workspace.home.join("pulls");
        fs::create_dir(&pulls).unwrap();
        let folder = path(&topic);
        let head = workspace.git(&["rev-parse", "topic"]).trim().to_owned();
        for message in ["Later 1", "Later 2"] {
            workspace.git(&[
                "-C",
                &folder,
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                message,
            ]);
        }
        let record = |head: &str, checks: &str| {
            let text = format!(
                r#"{{"number":7,"state":"MERGED","url":"https://github.com/o/r/pull/7","isDraft":false,"headRefOid":"{head}","statusCheckRollup":{checks}}}"#
            );
            fs::write(pulls.join("topic"), text).unwrap();
        };
        let all = WorktreePullRequestsRequest::default();
        let (passed, skipped, running, failed, status) = (
            r#"{"status":"COMPLETED","conclusion":"SUCCESS"}"#,
            r#"{"status":"COMPLETED","conclusion":"SKIPPED"}"#,
            r#"{"status":"IN_PROGRESS","conclusion":""}"#,
            r#"{"status":"COMPLETED","conclusion":"FAILURE"}"#,
            r#"{"state":"SUCCESS"}"#,
        );
        for (checks, expected) in [
            ("null".to_owned(), None),
            ("[]".to_owned(), None),
            (
                format!("[{passed},{skipped},{status}]"),
                Some(PullRequestChecks::Passing),
            ),
            (
                format!("[{passed},{running}]"),
                Some(PullRequestChecks::Pending),
            ),
            (
                format!("[{running},{failed},{passed}]"),
                Some(PullRequestChecks::Failing),
            ),
        ] {
            record(&head, &checks);
            let report = call::<WorktreePullRequests>(&mut workspace.peer, &all).await;
            assert_eq!(report.unknown, [], "gh says that there is none");
            let [pull] = report.found.as_slice() else {
                panic!("{report:?}");
            };
            assert_eq!((pull.checks, pull.ahead), (expected, Some(2)), "{checks}");
        }

        // Nobody fetched that commit.
        record(&"1".repeat(40), "[]");
        fs::write(workspace.home.join("offline"), "").unwrap();
        let report = call::<WorktreePullRequests>(&mut workspace.peer, &all).await;
        assert_eq!(report.found[0].ahead, None);
        assert_eq!(report.unknown, [FilePath::Utf8(path(&other))]);
        let only = WorktreePullRequestsRequest {
            only: Some([path(&topic)].into()),
            ..all
        };
        let report = call::<WorktreePullRequests>(&mut workspace.peer, &only).await;
        assert_eq!((report.found.len(), report.unknown.len()), (1, 0));
        workspace.stop().await;
    });
}

#[test]
fn creating_a_pull_request_publishes_the_branch_first() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let server = origin(&workspace);
        let topic = start(&mut workspace, "topic").await;
        let request = displayed(&workspace, Some(&topic), "topic");
        let server = server.to_str().unwrap().to_owned();
        // Without gh and a GitHub address there is nothing to open.
        let error = refused::<CreatePullRequest>(&mut workspace.peer, &request).await;
        assert!(error.message.starts_with("Pushed, but"), "{error:?}");
        assert_eq!(
            workspace.git(&["-C", &server, "rev-parse", "topic"]).trim(),
            request.expected_head
        );
        assert_eq!(
            workspace.git(&["rev-parse", "--abbrev-ref", "topic@{upstream}"]),
            "origin/topic\n"
        );

        // The address is GitHub's; Git is sent to the fixture.
        workspace.git(&["remote", "set-url", "origin", "git@github.com:o/r.git"]);
        workspace.git(&[
            "config",
            &format!("url.{server}.insteadOf"),
            "git@github.com:o/r.git",
        ]);
        let page = call::<CreatePullRequest>(&mut workspace.peer, &request).await;
        assert_eq!(page.url, "https://github.com/o/r/compare/topic?expand=1");

        install_program(&workspace.home.join("bin"), "gh", GH);
        let created = call::<CreatePullRequest>(&mut workspace.peer, &request).await;
        assert_eq!(created.url, "https://github.com/o/r/pull/8");
        fs::write(workspace.home.join("exists"), "").unwrap();
        let known = call::<CreatePullRequest>(&mut workspace.peer, &request).await;
        assert_eq!(known.url, "https://github.com/o/r/pull/9");
        let ran = fs::read_to_string(workspace.home.join("gh-ran")).unwrap();
        let folder = path(&topic);
        assert!(
            ran.lines()
                .all(|line| line.starts_with(&format!("1 {folder} "))),
            "{ran}"
        );
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_publishes_and_reports_nothing() {
    run(async {
        let mut workspace = Workspace::start("", false).await;
        origin(&workspace);
        install_program(&workspace.home.join("bin"), "gh", GH);
        let request = displayed(&workspace, None, "main");
        let peer = &mut workspace.peer;
        for error in [
            refused::<WorktreeSummaries>(peer, &()).await,
            refused::<WorktreePullRequests>(peer, &WorktreePullRequestsRequest::default()).await,
            refused::<PublishBranch>(peer, &request).await,
            refused::<CreatePullRequest>(peer, &request).await,
        ] {
            assert_eq!(error.code, RpcErrorCode::Unauthorized);
        }
        assert!(!workspace.home.join("gh-ran").exists());
        workspace.stop().await;
    });
}
