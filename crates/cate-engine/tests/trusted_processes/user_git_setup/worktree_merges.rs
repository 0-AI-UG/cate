//! Merge into Primary and Update from Primary with the user's own Git.
use super::{NOTES, Workspace, call, commits::install_hook, install_program, refused, run};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        Branch, LinkedCheckout, MergeWorktree, MergeWorktreeRequest, StartWorktree,
        StartWorktreeRequest, UpdateWorktree, UpdateWorktreeOutcome, UpdateWorktreeRequest,
        WorktreeBase, WorktreeRepositorySelection,
    },
};
use std::{fs, path::PathBuf};

const TOPIC: &str = "topic";
pub(super) const HOOKED: &str = "[core]\n\thooksPath = ~/hooks\n";

/// A worktree on the branch `topic`, started at the primary checkout's commit.
pub(super) struct Topic {
    pub(super) path: PathBuf,
    selection: WorktreeRepositorySelection,
}

impl Topic {
    /// Git ignores the checkout itself. Its ignore file is meant to be
    /// committed, and a merge asks for that like for any other new file.
    pub(super) async fn start(workspace: &mut Workspace) -> Self {
        fs::create_dir_all(workspace.root.join(".cate")).unwrap();
        commit(workspace, ".cate/.gitignore", "*\n!.gitignore\n");
        let request = StartWorktreeRequest {
            name: TOPIC.into(),
            from: WorktreeBase::Head,
        };
        let linked = call::<StartWorktree>(&mut workspace.peer, &request)
            .await
            .worktree;
        let LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = linked.checkout
        else {
            panic!("{:?}", linked.checkout);
        };
        Self {
            path: path.into(),
            selection: WorktreeRepositorySelection {
                registration: linked.registration,
                observation: linked.observation.unwrap(),
            },
        }
    }

    pub(super) fn git(&self, workspace: &Workspace, args: &[&str]) -> String {
        let mut all = vec!["-C", self.path.to_str().unwrap()];
        all.extend(args);
        workspace.git(&all)
    }

    pub(super) fn commit(&self, workspace: &Workspace, file: &str, text: &str) {
        fs::write(self.path.join(file), text).unwrap();
        self.git(workspace, &["add", "--", file]);
        self.git(workspace, &["commit", "--quiet", "--no-verify", "-m", file]);
    }

    pub(super) fn merge(&self, workspace: &Workspace) -> MergeWorktreeRequest {
        MergeWorktreeRequest {
            source_checkout: self.selection.clone(),
            source: branch(workspace, TOPIC),
            destination: branch(workspace, "main"),
            switch: false,
        }
    }

    pub(super) fn update(&self, workspace: &Workspace) -> UpdateWorktreeRequest {
        UpdateWorktreeRequest {
            checkout: Some(self.selection.clone()),
            base: branch(workspace, "main"),
            linked: branch(workspace, TOPIC),
        }
    }
}

fn branch(workspace: &Workspace, name: &str) -> Branch {
    let name = format!("refs/heads/{name}");
    Branch {
        commit: workspace.git(&["rev-parse", &name]).trim().into(),
        name: FilePath::Utf8(name),
        remote: false,
    }
}

pub(super) fn commit(workspace: &Workspace, file: &str, text: &str) {
    fs::write(workspace.root.join(file), text).unwrap();
    workspace.git(&["add", "-f", "--", file]);
    workspace.git(&["commit", "--quiet", "--no-verify", "-m", file]);
}

/// Both branches changed the same line.
pub(super) async fn conflicting(workspace: &mut Workspace) -> Topic {
    let topic = Topic::start(workspace).await;
    commit(workspace, NOTES, "primary side\n");
    topic.commit(workspace, NOTES, "topic side\n");
    topic
}

/// Everything a refused merge into the primary checkout must leave alone.
pub(super) fn primary_state(workspace: &Workspace) -> (String, String, Vec<u8>, bool) {
    (
        workspace.git(&["rev-parse", "HEAD"]),
        workspace.git(&["status", "--porcelain", "--untracked-files=no"]),
        fs::read(workspace.root.join(NOTES)).unwrap(),
        workspace.root.join(".git/MERGE_HEAD").exists(),
    )
}

/// Every branch, tag and remote branch with its commit: a refused operation
/// moves and loses none.
pub(super) fn references(workspace: &Workspace) -> String {
    workspace.git(&["for-each-ref", "--format=%(objectname) %(refname)"])
}

#[test]
fn a_merge_into_primary_follows_the_users_configuration_and_hooks() {
    run(async {
        // Without `merge.ff` this merge would only move the branch.
        let mut workspace =
            Workspace::start(&format!("{HOOKED}[merge]\n\tff = false\n"), true).await;
        let topic = Topic::start(&mut workspace).await;
        topic.commit(&workspace, "topic.txt", "topic\n");
        for hook in ["pre-merge-commit", "commit-msg", "post-merge"] {
            install_hook(&workspace, hook, &format!(": > \"$HOME/{hook}\""));
        }
        let request = topic.merge(&workspace);
        call::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            workspace.git(&["show", "-s", "--format=%P%n%s%n%an <%ae>", "HEAD"]),
            format!(
                "{} {}\nMerge branch 'topic'\nCate Fixture <fixture@example.invalid>\n",
                request.destination.commit, request.source.commit
            )
        );
        assert_eq!(
            fs::read(workspace.root.join("topic.txt")).unwrap(),
            b"topic\n"
        );
        for hook in ["pre-merge-commit", "commit-msg", "post-merge"] {
            assert!(workspace.home.join(hook).exists(), "{hook} did not run");
        }
        workspace.stop().await;
    });
}

#[test]
fn a_merge_goes_to_the_base_in_the_checkout_that_is_on_it() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        topic.commit(&workspace, NOTES, "topic\n");
        // The workspace itself shows other work.
        workspace.git(&["checkout", "--quiet", "-b", "rootwork"]);
        let holder = workspace._fixture.root().join("holder");
        let folder = holder.to_str().unwrap().to_owned();
        workspace.git(&["worktree", "add", "--quiet", &folder, "main"]);
        let there = |workspace: &Workspace, args: &[&str]| {
            workspace.git(&[&["-C", folder.as_str()], args].concat())
        };
        let before = primary_state(&workspace);
        let request = topic.merge(&workspace);

        fs::write(holder.join("mine.txt"), "mine\n").unwrap();
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "Commit or stash changes in main before merging into it."
        );
        fs::remove_file(holder.join("mine.txt")).unwrap();
        call::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            there(&workspace, &["rev-parse", "main"]).trim(),
            request.source.commit
        );
        assert_eq!(there(&workspace, &["status", "--porcelain"]), "");
        assert_eq!(fs::read_to_string(holder.join(NOTES)).unwrap(), "topic\n");
        assert_eq!(primary_state(&workspace), before);

        // A conflict there is taken back there.
        fs::write(holder.join(NOTES), "main side\n").unwrap();
        there(&workspace, &["commit", "--quiet", "-am", "Main side"]);
        topic.commit(&workspace, NOTES, "topic side\n");
        let request = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "The branches have conflicting changes. The merge was aborted."
        );
        assert_eq!(there(&workspace, &["status", "--porcelain"]), "");
        assert_eq!(
            there(&workspace, &["rev-parse", "main"]).trim(),
            request.destination.commit
        );
        assert_eq!(primary_state(&workspace), before);
        assert_eq!(workspace.git(&["branch", "--show-current"]), "rootwork\n");
        workspace.stop().await;
    });
}

#[test]
fn the_main_checkout_switches_to_the_base_only_when_the_person_agreed() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        topic.commit(&workspace, "topic.txt", "topic\n");
        workspace.git(&["checkout", "--quiet", "-b", "rootwork"]);
        let before = primary_state(&workspace);
        let request = topic.merge(&workspace);
        let refs = references(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert!(
            error.message.contains("No checkout is on main"),
            "{error:?}"
        );
        assert_eq!(primary_state(&workspace), before);

        let agreed = MergeWorktreeRequest {
            switch: true,
            ..request.clone()
        };
        fs::write(workspace.root.join(NOTES), "unsaved work\n").unwrap();
        let error = refused::<MergeWorktree>(&mut workspace.peer, &agreed).await;
        assert_eq!(
            error.message,
            "Commit or stash changes in the main checkout before it switches to main."
        );
        assert_eq!(workspace.git(&["branch", "--show-current"]), "rootwork\n");
        assert_eq!(references(&workspace), refs);
        workspace.git(&["restore", "--", NOTES]);
        call::<MergeWorktree>(&mut workspace.peer, &agreed).await;
        assert_eq!(workspace.git(&["branch", "--show-current"]), "main\n");
        assert_eq!(
            workspace.git(&["rev-parse", "HEAD"]).trim(),
            request.source.commit
        );
        workspace.stop().await;
    });
}

#[test]
fn a_base_only_origin_has_becomes_a_local_branch_with_the_switch() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        topic.commit(&workspace, "topic.txt", "topic\n");
        let request = MergeWorktreeRequest {
            switch: true,
            ..topic.merge(&workspace)
        };
        workspace.git(&["remote", "add", "origin", "/nonexistent"]);
        workspace.git(&["update-ref", "refs/remotes/origin/main", "main"]);
        workspace.git(&["checkout", "--quiet", "-b", "rootwork"]);
        workspace.git(&["branch", "--quiet", "-D", "main"]);
        call::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(workspace.git(&["branch", "--show-current"]), "main\n");
        assert_eq!(
            workspace.git(&["rev-parse", "main"]).trim(),
            request.source.commit
        );
        workspace.stop().await;
    });
}

/// Legacy "updates from the base branch of origin".
#[test]
fn an_update_takes_the_base_of_origin_whatever_the_primary_shows() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        topic.commit(&workspace, "topic.txt", "topic\n");
        let newer = workspace.git(&["commit-tree", "-p", "main", "-m", "Newer", "main^{tree}"]);
        workspace.git(&["update-ref", "refs/remotes/origin/main", newer.trim()]);
        workspace.git(&["checkout", "--quiet", "-b", "rootwork"]);
        // The primary checkout is in the middle of something else.
        fs::write(workspace.root.join(NOTES), "unsaved work\n").unwrap();
        let before = primary_state(&workspace);
        let request = UpdateWorktreeRequest {
            base: Branch {
                name: FilePath::Utf8("refs/remotes/origin/main".into()),
                commit: newer.trim().into(),
                remote: true,
            },
            ..topic.update(&workspace)
        };
        assert_eq!(
            call::<UpdateWorktree>(&mut workspace.peer, &request).await,
            UpdateWorktreeOutcome::Updated
        );
        let parents = workspace.git(&["rev-parse", "topic^1", "topic^2"]);
        assert_eq!(parents, format!("{}\n{newer}", request.linked.commit));
        assert_eq!(
            workspace.git(&["log", "-1", "--format=%s", "topic"]),
            "Merge remote-tracking branch 'origin/main' into topic\n"
        );
        assert_eq!(primary_state(&workspace), before);
        workspace.stop().await;
    });
}

#[test]
fn an_update_without_a_worktree_brings_the_base_into_the_main_checkout() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        workspace.git(&["checkout", "--quiet", "-b", "rootwork"]);
        commit(&workspace, "rootwork.txt", "mine\n");
        let newer = workspace.git(&["commit-tree", "-p", "main", "-m", "Newer", "main^{tree}"]);
        workspace.git(&["update-ref", "refs/remotes/origin/main", newer.trim()]);
        let linked = topic.git(&workspace, &["rev-parse", "HEAD"]);
        let request = UpdateWorktreeRequest {
            checkout: None,
            base: Branch {
                name: FilePath::Utf8("refs/remotes/origin/main".into()),
                commit: newer.trim().into(),
                remote: true,
            },
            linked: branch(&workspace, "rootwork"),
        };
        assert_eq!(
            call::<UpdateWorktree>(&mut workspace.peer, &request).await,
            UpdateWorktreeOutcome::Updated
        );
        let parents = workspace.git(&["rev-parse", "rootwork^1", "rootwork^2"]);
        assert_eq!(parents, format!("{}\n{newer}", request.linked.commit));
        assert_eq!(topic.git(&workspace, &["rev-parse", "HEAD"]), linked);
        workspace.stop().await;
    });
}

#[test]
fn a_merge_driver_of_the_user_settles_both_directions() {
    run(async {
        let mut workspace = Workspace::start(
            "[core]\n\tattributesFile = ~/attributes\n\
             [merge \"both\"]\n\tdriver = keep-both %A %B\n",
            true,
        )
        .await;
        fs::write(workspace.home.join("attributes"), "notes.txt merge=both\n").unwrap();
        install_program(
            &workspace.home.join("bin"),
            "keep-both",
            "cat \"$2\" >> \"$1\"",
        );
        let topic = conflicting(&mut workspace).await;
        let request = topic.update(&workspace);
        assert_eq!(
            call::<UpdateWorktree>(&mut workspace.peer, &request).await,
            UpdateWorktreeOutcome::Updated
        );
        assert_eq!(
            fs::read_to_string(topic.path.join(NOTES)).unwrap(),
            "topic side\nprimary side\n"
        );
        // The primary checkout only supplied its commit.
        assert_eq!(
            fs::read(workspace.root.join(NOTES)).unwrap(),
            b"primary side\n"
        );
        commit(&workspace, NOTES, "primary again\n");
        let request = topic.merge(&workspace);
        call::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            fs::read_to_string(workspace.root.join(NOTES)).unwrap(),
            "primary again\ntopic side\nprimary side\n"
        );
        workspace.stop().await;
    });
}

#[test]
fn a_conflicting_merge_into_primary_is_aborted() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = conflicting(&mut workspace).await;
        let before = primary_state(&workspace);
        let request = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert_eq!(
            error.message,
            "The branches have conflicting changes. The merge was aborted."
        );
        assert_eq!(primary_state(&workspace), before);
        // Nothing is left that would refuse the next attempt.
        let again = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(again.message, error.message);
        workspace.stop().await;
    });
}

#[test]
fn a_merge_whose_hook_refuses_it_is_aborted_with_the_hooks_reason() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        let topic = Topic::start(&mut workspace).await;
        commit(&workspace, "primary.txt", "primary\n");
        topic.commit(&workspace, "topic.txt", "topic\n");
        install_hook(
            &workspace,
            "pre-merge-commit",
            "echo 'Run the checks first' >&2; exit 1",
        );
        let before = primary_state(&workspace);
        let refs = references(&workspace);
        let request = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "The merge could not be committed and was aborted. Run the checks first"
        );
        assert_eq!(primary_state(&workspace), before);
        assert_eq!(references(&workspace), refs);
        assert!(!workspace.root.join("topic.txt").exists());
        workspace.stop().await;
    });
}

#[test]
fn a_refused_merge_that_only_speaks_of_conflicts_reports_none() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        let topic = Topic::start(&mut workspace).await;
        commit(&workspace, "primary.txt", "primary\n");
        topic.commit(&workspace, "topic.txt", "topic\n");
        let hook = "echo 'CONFLICT (content): Merge conflict in the rules' >&2; exit 1";
        install_hook(&workspace, "pre-merge-commit", hook);
        let request = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "The merge could not be committed and was aborted. \
             CONFLICT (content): Merge conflict in the rules"
        );
        // A file nobody committed is in the way.
        fs::write(workspace.root.join("topic.txt"), "mine\n").unwrap();
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "Commit or stash changes in main before merging into it."
        );
        assert_eq!(
            fs::read_to_string(workspace.root.join("topic.txt")).unwrap(),
            "mine\n"
        );
        workspace.stop().await;
    });
}

#[test]
fn an_update_leaves_conflicts_and_refused_commits_in_the_worktree() {
    run(async {
        let mut workspace =
            Workspace::start(&format!("{HOOKED}[merge]\n\tconflictStyle = diff3\n"), true).await;
        let topic = conflicting(&mut workspace).await;
        let before = primary_state(&workspace);
        let request = topic.update(&workspace);
        assert_eq!(
            call::<UpdateWorktree>(&mut workspace.peer, &request).await,
            UpdateWorktreeOutcome::Conflicts
        );
        let text = fs::read_to_string(topic.path.join(NOTES)).unwrap();
        assert!(text.contains("\n|||||||"), "{text}");
        assert!(text.ends_with("\nprimary side\n>>>>>>> main\n"), "{text}");
        assert_eq!(primary_state(&workspace), before);
        let error = refused::<UpdateWorktree>(&mut workspace.peer, &request).await;
        assert!(
            error.message.contains("Finish the current Git operation"),
            "{error:?}"
        );
        assert_eq!(fs::read_to_string(topic.path.join(NOTES)).unwrap(), text);

        topic.git(&workspace, &["merge", "--abort"]);
        topic.git(&workspace, &["reset", "--quiet", "--hard", "HEAD~1"]);
        topic.commit(&workspace, "topic.txt", "topic\n");
        install_hook(&workspace, "commit-msg", "echo 'No ticket' >&2; exit 1");
        let request = topic.update(&workspace);
        let error = refused::<UpdateWorktree>(&mut workspace.peer, &request).await;
        assert!(error.message.contains("No ticket"), "{error:?}");
        assert_eq!(
            topic.git(&workspace, &["rev-parse", "HEAD", "MERGE_HEAD"]),
            format!("{}\n{}\n", request.linked.commit, request.base.commit)
        );
        assert_eq!(primary_state(&workspace), before);
        workspace.stop().await;
    });
}

#[test]
fn a_merge_takes_the_branch_and_not_a_tag_of_its_name() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        workspace.git(&["tag", TOPIC]);
        topic.commit(&workspace, "topic.txt", "topic\n");
        let request = topic.merge(&workspace);
        call::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert_eq!(
            workspace.git(&["rev-parse", "HEAD"]).trim(),
            request.source.commit
        );
        workspace.stop().await;
    });
}

#[test]
fn a_merge_that_git_refuses_to_start_gives_its_reason() {
    run(async {
        let mut workspace = Workspace::start("[merge]\n\tff = only\n", true).await;
        let topic = Topic::start(&mut workspace).await;
        commit(&workspace, "primary.txt", "primary\n");
        topic.commit(&workspace, "topic.txt", "topic\n");
        let before = primary_state(&workspace);
        let refs = references(&workspace);
        let merge = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &merge).await;
        assert!(error.message.contains("fast-forward"), "{error:?}");
        let update = topic.update(&workspace);
        let error = refused::<UpdateWorktree>(&mut workspace.peer, &update).await;
        assert!(error.message.contains("fast-forward"), "{error:?}");
        assert_eq!(primary_state(&workspace), before);
        assert_eq!(references(&workspace), refs);
        assert_eq!(
            topic.git(&workspace, &["rev-parse", "HEAD"]).trim(),
            update.linked.commit
        );
        workspace.stop().await;
    });
}

#[test]
fn a_merge_leaves_uncommitted_files_and_other_checkouts_alone() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let topic = Topic::start(&mut workspace).await;
        topic.commit(&workspace, "topic.txt", "topic\n");
        let request = topic.merge(&workspace);
        fs::write(workspace.root.join(NOTES), "unsaved work\n").unwrap();
        let before = primary_state(&workspace);
        let refs = references(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert!(error.message.contains("Commit or stash"), "{error:?}");
        assert_eq!(primary_state(&workspace), before);
        assert_eq!(references(&workspace), refs);
        workspace.git(&["restore", "--", NOTES]);

        // The branch tracks a file where its own worktree lies.
        let inside = topic.path.strip_prefix(&workspace.root).unwrap();
        let overlap = inside.join("overlap.txt");
        fs::create_dir_all(topic.path.join(inside)).unwrap();
        fs::write(topic.path.join(&overlap), "overlap\n").unwrap();
        topic.git(&workspace, &["add", "-f", "--", overlap.to_str().unwrap()]);
        topic.git(&workspace, &["commit", "--quiet", "-m", "Overlap"]);
        let before = primary_state(&workspace);
        let refs = references(&workspace);
        let request = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &request).await;
        assert!(
            error.message.contains("owned by a linked checkout"),
            "{error:?}"
        );
        assert_eq!(primary_state(&workspace), before);
        assert_eq!(references(&workspace), refs);
        assert!(!workspace.root.join(&overlap).exists());
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_merges_nothing() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, false).await;
        workspace.git(&["branch", TOPIC]);
        install_hook(&workspace, "post-merge", ": > \"$HOME/ran\"");
        let selection = WorktreeRepositorySelection {
            registration: FilePath::Utf8(TOPIC.into()),
            observation: "0".repeat(64),
        };
        let topic = Topic {
            path: workspace.root.clone(),
            selection,
        };
        let merge = topic.merge(&workspace);
        let error = refused::<MergeWorktree>(&mut workspace.peer, &merge).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        let update = topic.update(&workspace);
        let error = refused::<UpdateWorktree>(&mut workspace.peer, &update).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        assert!(!workspace.home.join("ran").exists());
        workspace.stop().await;
    });
}
