//! How long Git may take while it runs the user's hooks. The limit is short
//! here; no test waits for the real one.
use super::{
    NOTES, Workspace, call,
    commits::install_hook,
    refused, run,
    worktree_merges::{HOOKED, Topic, commit, conflicting, primary_state},
};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        CreateCommit, MergeWorktree, PushBranch, PushBranchRequest, SwitchBranch,
        SwitchBranchRequest, UpdateWorktree, UpdateWorktreeOutcome,
    },
};
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

const SILENCE: Duration = Duration::from_secs(2);
const STOPPED: &str = "Git wrote nothing for 2 seconds and was stopped.";

/// Works for twice the limit and says so.
const CHATTY: &str = "for step in 1 2 3 4 5 6 7 8; do echo step $step >&2; sleep 0.5; done";
/// Names its process and says nothing until long after the limit.
const SILENT: &str = "echo $$ > \"$HOME/silent\"; exec /bin/sleep 60";

/// A worktree and a primary checkout with one new commit each.
async fn diverged(workspace: &mut Workspace) -> Topic {
    let topic = Topic::start(workspace).await;
    commit(workspace, "primary.txt", "primary\n");
    topic.commit(workspace, "topic.txt", "topic\n");
    topic
}

/// The silent hook ran, and its process is gone.
fn hook_was_ended(workspace: &Workspace) {
    let note = workspace.home.join("silent");
    let process = fs::read_to_string(&note).expect("the hook ran");
    let alive = Command::new("/bin/kill")
        .args(["-0", process.trim()])
        .output()
        .unwrap();
    assert!(!alive.status.success(), "the hook still runs");
    fs::remove_file(note).unwrap();
}

#[test]
fn hooks_that_print_may_take_longer_than_the_limit() {
    run(async {
        let mut workspace = Workspace::start_patient(HOOKED, SILENCE).await;
        let topic = diverged(&mut workspace).await;
        install_hook(&workspace, "pre-merge-commit", CHATTY);
        let request = topic.merge(&workspace);
        call::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert!(workspace.root.join("topic.txt").exists());

        install_hook(&workspace, "pre-commit", CHATTY);
        install_hook(&workspace, "post-commit", CHATTY);
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        let request = workspace.commit_request("Slow").await;
        let receipt = call::<CreateCommit>(&mut workspace.peer, &request).await;
        assert!(!receipt.post_commit_hook_warning);
        assert_eq!(workspace.git(&["show", "HEAD:notes.txt"]), "second\n");
        workspace.stop().await;
    });
}

#[test]
fn a_merge_into_primary_is_taken_back_wherever_a_silent_hook_held_it() {
    run(async {
        let mut workspace = Workspace::start_patient(HOOKED, SILENCE).await;
        let topic = diverged(&mut workspace).await;
        let before = primary_state(&workspace);
        let request = topic.merge(&workspace);
        // Git records the merge only between these two hooks.
        for hook in ["pre-merge-commit", "commit-msg"] {
            install_hook(&workspace, hook, SILENT);
            let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
            assert_eq!(error.code, RpcErrorCode::Conflict);
            assert_eq!(
                error.message,
                format!("The merge could not be committed and was aborted. {STOPPED}")
            );
            assert_eq!(primary_state(&workspace), before, "{hook}");
            assert!(!workspace.root.join("topic.txt").exists(), "{hook}");
            assert!(!workspace.root.join(".git/index.lock").exists());
            hook_was_ended(&workspace);
            fs::remove_file(workspace.home.join("hooks").join(hook)).unwrap();
        }
        // After the merge there is nothing to take back.
        install_hook(&workspace, "post-merge", SILENT);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            format!("The branch was merged, but a hook then failed. {STOPPED}")
        );
        assert!(workspace.root.join("topic.txt").exists());
        assert_eq!(
            workspace.git(&["rev-parse", "HEAD^2"]).trim(),
            request.source.commit
        );
        assert!(!workspace.root.join(".git/MERGE_HEAD").exists());
        assert_eq!(workspace.git(&["status", "--porcelain"]), "");
        hook_was_ended(&workspace);
        workspace.stop().await;
    });
}

#[test]
fn a_merge_the_person_started_is_left_alone() {
    run(async {
        let mut workspace = Workspace::start_patient(HOOKED, SILENCE).await;
        let topic = conflicting(&mut workspace).await;
        let request = topic.merge(&workspace);
        let request_update = topic.update(&workspace);
        // The same branch, so only its time tells this merge from ours.
        let merged = Command::new("/usr/bin/git")
            .env("HOME", &workspace.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&workspace.root)
            .args(["merge", "--no-edit", "topic"])
            .output()
            .unwrap();
        assert!(!merged.status.success());
        fs::write(workspace.root.join(NOTES), "half resolved\n").unwrap();
        let files = || {
            ["MERGE_HEAD", "MERGE_MSG", "index"]
                .map(|name| fs::read(workspace.root.join(".git").join(name)).unwrap())
        };
        let before = (files(), fs::read(workspace.root.join(NOTES)).unwrap());
        let merge = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert!(
            merge.message.contains("Finish the current Git operation"),
            "{merge:?}"
        );
        // An update takes what main has committed and stays in its worktree.
        let update = call::<UpdateWorktree>(&mut workspace.peer, &request_update).await;
        assert_eq!(update, UpdateWorktreeOutcome::Conflicts);
        let files = ["MERGE_HEAD", "MERGE_MSG", "index"]
            .map(|name| fs::read(workspace.root.join(".git").join(name)).unwrap());
        let after = (files, fs::read(workspace.root.join(NOTES)).unwrap());
        assert!(before == after, "the person's merge changed");
        workspace.stop().await;
    });
}

#[test]
fn a_stopped_update_stays_in_its_worktree_and_says_so() {
    run(async {
        let mut workspace = Workspace::start_patient(HOOKED, SILENCE).await;
        let topic = diverged(&mut workspace).await;
        let before = primary_state(&workspace);
        let request = topic.update(&workspace);
        install_hook(&workspace, "pre-merge-commit", SILENT);
        let error = refused::<UpdateWorktree>(&mut workspace.peer, &request).await;
        assert!(
            error.message.contains("still staged in the worktree")
                && error.message.ends_with(STOPPED),
            "{error:?}"
        );
        assert!(topic.path.join("primary.txt").exists());
        hook_was_ended(&workspace);
        // What the message advises.
        topic.git(&workspace, &["reset", "--merge"]);
        assert!(!topic.path.join("primary.txt").exists());

        fs::remove_file(workspace.home.join("hooks/pre-merge-commit")).unwrap();
        install_hook(&workspace, "commit-msg", SILENT);
        let error = refused::<UpdateWorktree>(&mut workspace.peer, &request).await;
        assert!(
            error.message.contains("Commit it in the worktree") && error.message.ends_with(STOPPED),
            "{error:?}"
        );
        assert_eq!(
            topic.git(&workspace, &["rev-parse", "MERGE_HEAD"]).trim(),
            request.base.commit
        );
        hook_was_ended(&workspace);
        assert_eq!(primary_state(&workspace), before);
        workspace.stop().await;
    });
}

#[test]
fn a_silent_hook_stops_a_commit_a_push_and_a_switch() {
    run(async {
        let mut workspace = Workspace::start_patient(HOOKED, SILENCE).await;
        install_hook(&workspace, "pre-commit", SILENT);
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        let head = workspace.git(&["rev-parse", "HEAD"]);
        let request = workspace.commit_request("Silent").await;
        let error = refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert!(error.message.ends_with(STOPPED), "{error:?}");
        hook_was_ended(&workspace);
        assert_eq!(workspace.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(workspace.git(&["status", "--porcelain"]), "M  notes.txt\n");
        // No lock is left behind, so the same commit works without the hook.
        fs::remove_file(workspace.home.join("hooks/pre-commit")).unwrap();
        let request = workspace.commit_request("Silent").await;
        call::<CreateCommit>(&mut workspace.peer, &request).await;

        let origin = workspace.home.join("origin.git");
        workspace.git(&["init", "--quiet", "--bare", origin.to_str().unwrap()]);
        workspace.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
        workspace.git(&["push", "--quiet", "--set-upstream", "origin", "main"]);
        commit(&workspace, NOTES, "third\n");
        install_hook(&workspace, "pre-push", SILENT);
        let head = workspace.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let request = PushBranchRequest {
            checkout: None,
            expected_head: head.clone(),
            expected_branch: FilePath::Utf8("refs/heads/main".into()),
        };
        let error = refused::<PushBranch>(&mut workspace.peer, &request).await;
        assert!(error.message.ends_with(STOPPED), "{error:?}");
        hook_was_ended(&workspace);
        assert_ne!(workspace.git(&["rev-parse", "origin/main"]).trim(), head);

        workspace.git(&["branch", "other"]);
        install_hook(&workspace, "post-checkout", SILENT);
        let branches = call::<cate_protocol::repository_rpc::Branches>(&mut workspace.peer, &());
        let branches = branches.await;
        let target = branches
            .branches
            .into_iter()
            .find(|branch| branch.name == FilePath::Utf8("refs/heads/other".into()))
            .unwrap();
        let request = SwitchBranchRequest {
            checkout: None,
            expected_head: branches.head,
            expected_branch: branches.current,
            target,
        };
        let error = refused::<SwitchBranch>(&mut workspace.peer, &request).await;
        assert!(error.message.ends_with(STOPPED), "{error:?}");
        hook_was_ended(&workspace);
        workspace.stop().await;
    });
}

#[test]
fn a_runtime_that_ends_stops_its_git_and_leaves_the_merge() {
    run(async {
        let mut workspace = Workspace::start_patient(HOOKED, Duration::from_secs(60)).await;
        let topic = diverged(&mut workspace).await;
        install_hook(&workspace, "pre-merge-commit", SILENT);
        let request = topic.merge(&workspace);
        workspace.peer.send::<MergeWorktree>(&request).await;
        let note = workspace.home.join("silent");
        while !fs::read_to_string(&note).is_ok_and(|text| text.ends_with('\n')) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let asked = Instant::now();
        workspace.shutdown.send(()).unwrap();
        workspace.serving.await.unwrap().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(15));
        let hook = fs::read_to_string(&note).unwrap();
        let probe = Command::new("/bin/kill").args(["-0", hook.trim()]).output();
        assert!(!probe.unwrap().status.success(), "the hook still runs");
        assert!(workspace.root.join("topic.txt").exists());
        assert!(workspace.root.join(".git/AUTO_MERGE").exists());
    });
}
