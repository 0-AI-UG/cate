//! "Open in Cate" for a pull request. `gh` is a fixture, and Git's own
//! configuration sends the GitHub address to a local repository.
use super::{NOTES, Workspace, call, install_program, refused, run};
use cate_protocol::{
    RpcErrorCode,
    repository_rpc::{InspectPullRequestRequest, OpenPullRequestWorktree},
};
use std::fs;

/// `gh` answers with `$HOME/pull-request` and checks out `theirs`.
const GH: &str = r#"echo "$GH_PROMPT_DISABLED $*" >> "$HOME/gh-ran"
case "$1 $2" in
"pr view") cat "$HOME/pull-request" ;;
"pr checkout") git checkout --quiet -b "$5" theirs ;;
*) exit 9 ;;
esac"#;

fn pull(repository: &str, number: u32) -> InspectPullRequestRequest {
    InspectPullRequestRequest {
        repository: repository.into(),
        number,
    }
}

fn commit(workspace: &Workspace, text: &str) -> String {
    fs::write(workspace.root.join(NOTES), text).unwrap();
    workspace.git(&["commit", "--quiet", "-am", text]);
    workspace.git(&["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn a_pull_request_opens_in_one_worktree_with_its_own_changes() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let first = workspace.git(&["rev-parse", "HEAD"]).trim().to_owned();
        workspace.git(&["checkout", "--quiet", "-b", "theirs"]);
        let theirs = commit(&workspace, "theirs");
        workspace.git(&["checkout", "--quiet", "main"]);

        // The target branch moved on, on the server only.
        let server = workspace.home.join("server.git");
        let server = server.to_str().unwrap().to_owned();
        workspace.git(&["init", "--quiet", "--bare", "-b", "main", &server]);
        let base = commit(&workspace, "newer");
        workspace.git(&["push", "--quiet", &server, "main"]);
        workspace.git(&["reset", "--quiet", "--hard", &first]);
        workspace.git(&["reflog", "expire", "--expire=now", "--all"]);
        workspace.git(&["gc", "--quiet", "--prune=now"]);
        assert_eq!(workspace.git(&["rev-list", "--all", "--count"]), "2\n");

        let address = "https://github.com/Org/Repo.git";
        workspace.git(&["remote", "add", "origin", address]);
        workspace.git(&["config", &format!("url.{server}.insteadOf"), address]);
        let request = pull("org/repo", 7);
        let error = refused::<OpenPullRequestWorktree>(&mut workspace.peer, &request).await;
        assert!(error.message.contains("GitHub CLI (gh)"), "{error:?}");
        install_program(&workspace.home.join("bin"), "gh", GH);
        fs::write(workspace.home.join("pull-request"), "{}").unwrap();
        let error = refused::<OpenPullRequestWorktree>(&mut workspace.peer, &request).await;
        assert!(error.message.contains("invalid"), "{error:?}");
        assert!(!workspace.root.join(".cate/worktrees").exists());

        fs::write(
            workspace.home.join("pull-request"),
            format!(r#"{{"headRefName":"fix/it","baseRefOid":"{base}"}}"#),
        )
        .unwrap();
        let opened = call::<OpenPullRequestWorktree>(&mut workspace.peer, &request).await;
        // What it changed itself, and not what its target got since.
        assert_eq!(
            (&opened.changes.old, &opened.changes.new),
            (&first, &theirs)
        );
        workspace.git(&["cat-file", "-e", &base]);
        assert_eq!(workspace.git(&["rev-parse", "main"]).trim(), first);
        let document = super::super::caption_snapshot(&mut workspace.peer)
            .await
            .document;
        let record = &document.worktrees[&opened.record];
        assert_eq!(record.pr_number, Some(7));
        assert_eq!(record.label.as_deref(), Some("#7 fix/it"));
        assert!(record.path.ends_with("pr-7-fix-it"));

        // Opening it again shows the same worktree and keeps its edits.
        let notes = std::path::Path::new(&record.path).join(NOTES);
        fs::write(&notes, "unfinished").unwrap();
        let again = call::<OpenPullRequestWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(again, opened);
        assert_eq!(fs::read_to_string(&notes).unwrap(), "unfinished");
        let ran = fs::read_to_string(workspace.home.join("gh-ran")).unwrap();
        assert_eq!(ran.matches("pr checkout").count(), 1, "{ran}");
        assert!(ran.lines().all(|line| line.starts_with("1 ")), "{ran}");

        for other in [pull("org/other", 7), pull("org/repo", 0)] {
            let error = refused::<OpenPullRequestWorktree>(&mut workspace.peer, &other).await;
            assert_eq!(error.code, RpcErrorCode::Conflict);
        }
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_opens_no_pull_request() {
    run(async {
        let mut workspace = Workspace::start("", false).await;
        install_program(&workspace.home.join("bin"), "gh", GH);
        let request = pull("org/repo", 7);
        let error = refused::<OpenPullRequestWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        assert!(!workspace.home.join("gh-ran").exists());
        workspace.stop().await;
    });
}
