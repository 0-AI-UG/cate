//! Branches and the stash run the user's filters, line endings and hooks.
use super::*;
use cate_protocol::repository_rpc::{
    ApplyStash, Branch, BranchInventory, Branches, CreateBranch, CreateBranchRequest, DeleteBranch,
    DeleteBranchRequest, ReadStash, StashOperation, StashRequest, StashStateRequest, SwitchBranch,
    SwitchBranchRequest,
};

/// Converts files both ways and runs the hooks in the home folder.
const HOOKED: &str =
    "[core]\n\tautocrlf = true\n\thooksPath = ~/hooks\n[include]\n\tpath = filters\n";

fn install_hook(workspace: &Workspace, script: &str) {
    let hooks = workspace.home.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
}

async fn branches(workspace: &mut Workspace) -> BranchInventory {
    call::<Branches>(&mut workspace.peer, &()).await
}

async fn switch_to(workspace: &mut Workspace, name: &str) -> SwitchBranchRequest {
    let inventory = branches(workspace).await;
    SwitchBranchRequest {
        checkout: None,
        target: branch(&inventory, name),
        expected_head: inventory.head,
        expected_branch: inventory.current,
    }
}

fn branch(inventory: &BranchInventory, name: &str) -> Branch {
    inventory
        .branches
        .iter()
        .find(|branch| branch.name == FilePath::Utf8(name.into()))
        .unwrap()
        .clone()
}

async fn create_next(workspace: &mut Workspace) -> CreateBranchRequest {
    let inventory = branches(workspace).await;
    CreateBranchRequest {
        checkout: None,
        name: "next".into(),
        start: inventory.head.clone(),
        expected_head: inventory.head,
        expected_branch: inventory.current,
    }
}

fn current(workspace: &Workspace) -> Vec<u8> {
    git(
        &workspace.root,
        &workspace.home,
        &["branch", "--show-current"],
    )
}

/// A second branch whose notes say `stored topic`.
fn commit_topic(workspace: &Workspace) {
    let (root, home) = (&workspace.root, &workspace.home);
    git(root, home, &["switch", "--quiet", "--create", "topic"]);
    fs::write(root.join(NOTES), "work topic\r\n").unwrap();
    git(root, home, &["commit", "--quiet", "--all", "-m", "Topic"]);
    git(root, home, &["switch", "--quiet", "main"]);
}

#[test]
fn a_switch_checks_files_out_and_runs_the_hook_as_the_users_git_does() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        commit_topic(&workspace);
        install_hook(&workspace, "echo \"$3\" > \"$HOME/hook-ran\"");
        let root = workspace.root.clone();
        fs::write(root.join("staged.txt"), "work staged\r\n").unwrap();
        git(&root, &workspace.home, &["add", "--", "staged.txt"]);
        fs::write(root.join("staged.txt"), "work edited\r\n").unwrap();
        fs::write(root.join("new.txt"), "work new\r\n").unwrap();

        let request = switch_to(&mut workspace, "refs/heads/topic").await;
        call::<SwitchBranch>(&mut workspace.peer, &request).await;
        assert_eq!(current(&workspace), b"topic\n");
        assert_eq!(fs::read(root.join(NOTES)).unwrap(), b"work topic\r\n");
        assert_eq!(
            fs::read(workspace.home.join("hook-ran")).unwrap(),
            b"1\n",
            "the hook sees a branch switch"
        );
        // Staged and working changes came along.
        let staged = git(&root, &workspace.home, &["cat-file", "blob", ":staged.txt"]);
        assert_eq!(staged, b"stored staged\n");
        assert_eq!(
            fs::read(root.join("staged.txt")).unwrap(),
            b"work edited\r\n"
        );
        assert_eq!(fs::read(root.join("new.txt")).unwrap(), b"work new\r\n");
        workspace.stop().await;
    });
}

#[test]
fn a_switch_keeps_an_edit_the_other_branch_would_overwrite() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        commit_topic(&workspace);
        let file = workspace.root.join(NOTES);
        fs::write(&file, "work mine\r\n").unwrap();
        let request = switch_to(&mut workspace, "refs/heads/topic").await;
        let error = refused::<SwitchBranch>(&mut workspace.peer, &request).await;
        assert!(error.message.contains("would be overwritten"), "{error:?}");
        assert_eq!(current(&workspace), b"main\n");
        assert_eq!(fs::read(&file).unwrap(), b"work mine\r\n");
        workspace.stop().await;
    });
}

#[test]
fn a_failing_hook_does_not_deny_the_finished_switch() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_hook(&workspace, "echo 'dependencies are missing' >&2\nexit 3");
        let request = create_next(&mut workspace).await;
        let error = refused::<CreateBranch>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "Git switched to the branch, but a hook then failed: dependencies are missing"
        );
        assert_eq!(current(&workspace), b"next\n");
        workspace.stop().await;
    });
}

#[test]
fn a_hook_may_leave_a_program_running() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        // It holds Git's output open until the test lets it go.
        install_hook(
            &workspace,
            "(while [ ! -e \"$HOME/release\" ]; do sleep 0.05; done; : > \"$HOME/finished\") &",
        );
        let request = create_next(&mut workspace).await;
        call::<CreateBranch>(&mut workspace.peer, &request).await;
        assert_eq!(current(&workspace), b"next\n");
        assert!(!workspace.home.join("finished").exists());
        fs::write(workspace.home.join("release"), "").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !workspace.home.join("finished").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the program the hook left behind was stopped");
        workspace.stop().await;
    });
}

/// The remote, and so the tracking branch's name, is in an included file.
#[test]
fn a_remote_branch_tracks_the_remote_of_an_included_config() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = remotes\n", true).await;
        fs::write(
            workspace.home.join("remotes"),
            "[remote \"origin\"]\n\turl = /nonexistent\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n",
        )
        .unwrap();
        let (root, home) = (workspace.root.clone(), workspace.home.clone());
        git(
            &root,
            &home,
            &["update-ref", "refs/remotes/origin/team/one", "HEAD"],
        );
        let request = switch_to(&mut workspace, "refs/remotes/origin/team/one").await;
        call::<SwitchBranch>(&mut workspace.peer, &request).await;
        assert_eq!(current(&workspace), b"team/one\n");
        let upstream = git(
            &root,
            &home,
            &["rev-parse", "--symbolic-full-name", "@{upstream}"],
        );
        assert_eq!(upstream, b"refs/remotes/origin/team/one\n");
        workspace.stop().await;
    });
}

#[test]
fn a_merged_branch_can_be_deleted_in_a_repository_with_an_include() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let (root, home) = (workspace.root.clone(), workspace.home.clone());
        git(&root, &home, &["branch", "merged"]);
        git(&root, &home, &["config", "include.path", "shared"]);
        let inventory = branches(&mut workspace).await;
        let request = DeleteBranchRequest {
            checkout: None,
            target: branch(&inventory, "refs/heads/merged"),
            expected_head: inventory.head,
            expected_branch: inventory.current,
        };
        call::<DeleteBranch>(&mut workspace.peer, &request).await;
        assert_eq!(git(&root, &home, &["branch", "--list", "merged"]), b"");
        workspace.stop().await;
    });
}

#[test]
fn stash_and_pop_convert_files_and_sign_as_the_user() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        let (root, home) = (workspace.root.clone(), workspace.home.clone());
        fs::write(root.join(NOTES), "work base\r\n").unwrap();
        git(&root, &home, &["commit", "--quiet", "--all", "-m", "Base"]);
        fs::write(root.join(NOTES), "work edited\r\n").unwrap();
        fs::write(root.join("new.txt"), "work new\r\n").unwrap();

        let observe = StashStateRequest { checkout: None };
        let observation = call::<ReadStash>(&mut workspace.peer, &observe).await;
        let save = StashRequest {
            observation,
            operation: StashOperation::Save { message: None },
        };
        call::<ApplyStash>(&mut workspace.peer, &save).await;
        assert_eq!(fs::read(root.join(NOTES)).unwrap(), b"work base\r\n");
        assert_eq!(fs::read(root.join("new.txt")).unwrap(), b"work new\r\n");
        let stashed = git(&root, &home, &["cat-file", "blob", "stash@{0}:notes.txt"]);
        assert_eq!(stashed, b"stored edited\n");
        let author = git(
            &root,
            &home,
            &["log", "-1", "--format=%an <%ae>", "refs/stash"],
        );
        assert_eq!(author, b"Cate Fixture <fixture@example.invalid>\n");

        let observation = call::<ReadStash>(&mut workspace.peer, &observe).await;
        let pop = StashRequest {
            observation,
            operation: StashOperation::Pop,
        };
        call::<ApplyStash>(&mut workspace.peer, &pop).await;
        assert_eq!(fs::read(root.join(NOTES)).unwrap(), b"work edited\r\n");
        assert_eq!(git(&root, &home, &["stash", "list"]), b"");
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_switches_nothing_and_runs_no_hook() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, false).await;
        install_hook(&workspace, ": > \"$HOME/hook-ran\"");
        let head = git(&workspace.root, &workspace.home, &["rev-parse", "HEAD"]);
        let head = String::from_utf8(head).unwrap().trim().to_owned();
        let main = FilePath::Utf8("refs/heads/main".into());
        let create = CreateBranchRequest {
            checkout: None,
            name: "next".into(),
            start: Some(head.clone()),
            expected_head: Some(head.clone()),
            expected_branch: Some(main.clone()),
        };
        let switch = SwitchBranchRequest {
            checkout: None,
            target: Branch {
                name: main,
                commit: head,
                remote: false,
            },
            expected_head: create.expected_head.clone(),
            expected_branch: create.expected_branch.clone(),
        };
        let peer = &mut workspace.peer;
        for error in [
            refused::<CreateBranch>(peer, &create).await,
            refused::<SwitchBranch>(peer, &switch).await,
            refused::<ReadStash>(peer, &StashStateRequest { checkout: None }).await,
        ] {
            assert_eq!(error.code, RpcErrorCode::Unauthorized);
        }
        assert_eq!(current(&workspace), b"main\n");
        assert!(!workspace.home.join("hook-ran").exists());
        workspace.stop().await;
    });
}
