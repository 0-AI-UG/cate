//! A commit starts from what the staged view showed. The user's Git supplies
//! their identity, signature, message rules and hooks.
use super::*;
use cate_protocol::repository_rpc::{
    CommitPreparation, CommitPreparationRequest, CommitReceipt, CreateCommit, CreateCommitRequest,
    PrepareCommit,
};

const HOOKED: &str =
    "[core]\n\tautocrlf = true\n\thooksPath = ~/hooks\n[include]\n\tpath = filters\n";

fn install_hook(workspace: &Workspace, name: &str, script: &str) {
    install_program(&workspace.home.join("hooks"), name, script);
}

fn install_program(folder: &Path, name: &str, script: &str) {
    fs::create_dir_all(folder).unwrap();
    let program = folder.join(name);
    fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Workspace {
    fn git(&self, args: &[&str]) -> String {
        String::from_utf8(git(&self.root, &self.home, args)).unwrap()
    }

    /// Stages `stored staged` and edits the file again on top of it.
    fn stage_an_edit(&self) {
        fs::write(self.root.join(NOTES), "work staged\r\n").unwrap();
        self.git(&["add", "--", NOTES]);
        fs::write(self.root.join(NOTES), "work edited\r\n").unwrap();
    }

    async fn prepare_commit(&mut self) -> CommitPreparation {
        let request = CommitPreparationRequest { checkout: None };
        call::<PrepareCommit>(&mut self.peer, &request).await
    }

    async fn commit_request(&mut self, message: &str) -> CreateCommitRequest {
        CreateCommitRequest {
            preparation: self.prepare_commit().await,
            message: message.into(),
        }
    }

    async fn commit(&mut self, message: &str) -> CommitReceipt {
        let request = self.commit_request(message).await;
        call::<CreateCommit>(&mut self.peer, &request).await
    }
}

#[test]
fn a_commit_is_signed_and_attributed_as_the_users_git_does() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = identity\n", true).await;
        fs::write(
            workspace.home.join("identity"),
            "[user]\n\tname = Included Fixture\n\tsigningkey = FIXTURE\n\
             [commit]\n\tgpgsign = true\n[gpg]\n\tprogram = fixture-gpg\n",
        )
        .unwrap();
        install_program(
            &workspace.home.join("bin"),
            "fixture-gpg",
            "cat > /dev/null\n\
             printf -- '-----BEGIN PGP SIGNATURE-----\\n\\n%s\\n-----END PGP SIGNATURE-----\\n' \"$3\"\n\
             printf '\\n[GNUPG:] SIG_CREATED \\n' >&2",
        );
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        let receipt = workspace.commit("Signed").await;
        assert_eq!(receipt.commit, workspace.git(&["rev-parse", "HEAD"]).trim());
        let commit = workspace.git(&["cat-file", "commit", "HEAD"]);
        for expected in [
            "\nauthor Included Fixture <fixture@example.invalid> ",
            "\ncommitter Included Fixture <fixture@example.invalid> ",
            "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n FIXTURE\n",
        ] {
            assert!(commit.contains(expected), "{expected:?} in {commit}");
        }
        let log = workspace.git(&["log", "-1", "--walk-reflogs", "--format=%gn %gs"]);
        assert_eq!(log, "Included Fixture commit: Signed\n");
        workspace.stop().await;
    });
}

#[test]
fn a_commit_that_cannot_be_signed_is_not_published() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = identity\n", true).await;
        fs::write(
            workspace.home.join("identity"),
            "[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = false\n",
        )
        .unwrap();
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        let before = workspace.git(&["rev-parse", "HEAD", ":notes.txt"]);
        let request = workspace.commit_request("Unsigned").await;
        let error = refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert!(error.message.contains("failed to sign"), "{error:?}");
        assert_eq!(workspace.git(&["rev-parse", "HEAD", ":notes.txt"]), before);
        workspace.stop().await;
    });
}

#[test]
fn a_hook_that_edits_files_changes_neither_the_commit_nor_the_staged_files() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        workspace.stage_an_edit();
        fs::write(workspace.root.join("new.txt"), "work new\r\n").unwrap();
        // The shell's own programs are on the hook's PATH.
        install_program(
            &workspace.home.join("bin"),
            "format-files",
            "printf 'work formatted\\r\\n' > notes.txt",
        );
        install_hook(&workspace, "pre-commit", "format-files");
        let staged = workspace.git(&["rev-parse", ":notes.txt"]);
        workspace.commit("Displayed").await;
        assert_eq!(
            workspace.git(&["show", "HEAD:notes.txt"]),
            "stored staged\n"
        );
        assert_eq!(workspace.git(&["rev-parse", "HEAD:notes.txt"]), staged);
        assert_eq!(workspace.git(&["rev-parse", ":notes.txt"]), staged);
        assert_eq!(
            fs::read(workspace.root.join(NOTES)).unwrap(),
            b"work formatted\r\n"
        );
        assert_eq!(
            workspace.git(&["status", "--porcelain"]),
            " M notes.txt\n?? new.txt\n"
        );
        workspace.stop().await;
    });
}

/// What lint-staged does: format the staged files and stage them again.
#[test]
fn a_commit_contains_what_the_pre_commit_hook_staged() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        let staged = ["work other\r\n", "stored other\n"];
        fs::write(workspace.root.join("other.txt"), staged[0]).unwrap();
        workspace.git(&["add", "--", "other.txt"]);
        workspace.stage_an_edit();
        install_hook(
            &workspace,
            "pre-commit",
            "printf 'work formatted\\r\\n' > notes.txt && git add notes.txt",
        );
        workspace.commit("Formatted").await;
        for side in ["HEAD:", ":"] {
            let show = |name: &str| workspace.git(&["show", &format!("{side}{name}")]);
            assert_eq!(show(NOTES), "stored formatted\n");
            assert_eq!(show("other.txt"), staged[1]);
        }
        assert_eq!(workspace.git(&["status", "--porcelain"]), "");
        workspace.git(&["fsck", "--strict"]);
        workspace.stop().await;
    });
}

#[test]
fn a_refused_commit_keeps_what_a_hook_staged() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        workspace.stage_an_edit();
        install_hook(
            &workspace,
            "pre-commit",
            "printf 'work formatted\\r\\n' > notes.txt && git add notes.txt",
        );
        install_hook(&workspace, "commit-msg", "exit 1");
        let request = workspace.commit_request("Refused").await;
        refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert_eq!(workspace.git(&["show", ":notes.txt"]), "stored formatted\n");
        assert_eq!(workspace.git(&["rev-list", "--count", "HEAD"]), "1\n");
        workspace.stop().await;
    });
}

#[test]
fn an_index_changed_after_the_staged_view_stops_the_commit_before_its_hooks() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        workspace.stage_an_edit();
        install_hook(&workspace, "pre-commit", ": > \"$HOME/hook-ran\"");
        let request = workspace.commit_request("Stale").await;
        workspace.git(&["add", "--", NOTES]);
        let error = refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert!(!workspace.home.join("hook-ran").exists());
        assert_eq!(workspace.git(&["rev-list", "--count", "HEAD"]), "1\n");
        assert_eq!(workspace.git(&["show", ":notes.txt"]), "stored edited\n");
        workspace.stop().await;
    });
}

/// lint-staged and pre-commit add files and write trees even when there is
/// nothing to change.
#[test]
fn a_hook_may_refresh_its_index_without_changing_content() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        fs::write(workspace.root.join(NOTES), "staged\r\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        install_hook(
            &workspace,
            "pre-commit",
            "touch notes.txt && git add notes.txt && git write-tree > \"$HOME/tree\"",
        );
        workspace.commit("Refreshed").await;
        assert_eq!(
            workspace.git(&["rev-parse", "HEAD^{tree}"]),
            fs::read_to_string(workspace.home.join("tree")).unwrap()
        );
        workspace.stop().await;
    });
}

#[test]
fn a_refusing_hook_says_why_and_keeps_everything() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_round_trip(&workspace, SMUDGE);
        workspace.stage_an_edit();
        install_hook(
            &workspace,
            "commit-msg",
            "echo 'no ticket number' >&2\nexit 1",
        );
        let before = workspace.git(&["rev-parse", "HEAD", ":notes.txt"]);
        let request = workspace.commit_request("Refused").await;
        let error = refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert_eq!(
            error.message,
            "The commit-msg hook stopped the commit: no ticket number"
        );
        assert_eq!(workspace.git(&["rev-parse", "HEAD", ":notes.txt"]), before);
        assert_eq!(
            fs::read(workspace.root.join(NOTES)).unwrap(),
            b"work edited\r\n"
        );
        workspace.stop().await;
    });
}

#[test]
fn the_message_is_cleaned_and_edited_as_git_commit_does() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        install_hook(
            &workspace,
            "prepare-commit-msg",
            "printf '\\n\\nFrom: %s <%s>  \\n' \"$GIT_AUTHOR_NAME\" \"$GIT_AUTHOR_EMAIL\" >> \"$1\"",
        );
        install_hook(
            &workspace,
            "post-commit",
            "git log -1 --format=%s > \"$HOME/seen\"",
        );
        let message = "Title  \n\n\n# kept  \nbody";
        let commit = |name: &str| {
            fs::write(workspace.root.join(NOTES), name).unwrap();
            workspace.git(&["add", "--", NOTES]);
        };
        commit("native");
        workspace.git(&["commit", "--quiet", "-m", message]);
        let native = workspace.git(&["log", "-1", "--format=%B"]);
        commit("cate");
        let receipt = workspace.commit(message).await;
        assert!(!receipt.post_commit_hook_warning);
        assert_eq!(workspace.git(&["log", "-1", "--format=%B"]), native);
        assert_eq!(
            native.trim_end(),
            "Title\n\n# kept\nbody\n\nFrom: Cate Fixture <fixture@example.invalid>"
        );
        assert_eq!(
            fs::read_to_string(workspace.home.join("seen")).unwrap(),
            "Title\n"
        );
        workspace.stop().await;
    });
}

#[test]
fn a_commit_without_an_identity_says_what_is_missing() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        fs::write(
            workspace.home.join(".gitconfig"),
            "[user]\n\tuseConfigOnly = true\n",
        )
        .unwrap();
        let request = workspace.commit_request("Nobody").await;
        let error = refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert!(
            error.message.contains("user.name and user.email"),
            "{error:?}"
        );
        assert_eq!(workspace.git(&["rev-list", "--count", "HEAD"]), "1\n");
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_commits_nothing_and_runs_no_hook() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, false).await;
        install_hook(&workspace, "pre-commit", ": > \"$HOME/hook-ran\"");
        fs::write(workspace.root.join(NOTES), "second\n").unwrap();
        workspace.git(&["add", "--", NOTES]);
        let request = CommitPreparationRequest { checkout: None };
        let error = refused::<PrepareCommit>(&mut workspace.peer, &request).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        let request = CreateCommitRequest {
            preparation: CommitPreparation {
                checkout: None,
                head: Some(workspace.git(&["rev-parse", "HEAD"]).trim().into()),
                staged_files: 1,
                observation: [0; 32],
            },
            message: "Untrusted".into(),
        };
        let error = refused::<CreateCommit>(&mut workspace.peer, &request).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        assert!(!workspace.home.join("hook-ran").exists());
        workspace.stop().await;
    });
}
