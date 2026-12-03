use super::{FetchPlan, RepositoryRead};
use crate::repository::{
    pull_request::GitHubCredential,
    tests::{fixture, git},
};
use std::{
    fs::OpenOptions,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::{Command, Stdio},
};

const APPROVED_REMOTE: &str = "https://github.com/owner/project.git";
const FIXTURE_TOKEN: &str = "fixture_only_token";

fn credential_fixture(root: &Path) -> GitHubCredential {
    let path = root.parent().unwrap().join("credential.json");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap()
        .write_all(br#"{"repository":"Owner/Project","token":"fixture_only_token"}"#)
        .unwrap();
    GitHubCredential::from_file(&path, root).unwrap()
}

fn credential_fill(mut command: Command, requested: &str, expected: bool) {
    // The production wrapper already holds the token on fd 3. An alias
    // supplies the credential protocol request on the nested Git's stdin.
    const ALIAS: &str = r#"alias.cate-probe=!f() {
        printf 'url=%s\n\n' "$1" | /usr/bin/git credential fill;
    }; f"#;
    command.args(["-c", ALIAS, "cate-probe", requested]);
    assert!(!format!("{command:?}").contains(FIXTURE_TOKEN));
    let output = command.stdout(Stdio::piped()).output().unwrap();
    assert_eq!(
        output.status.success(),
        expected,
        "credential fill for {requested}"
    );
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let password = format!("password={FIXTURE_TOKEN}");
    assert_eq!(stdout.lines().any(|line| line == password), expected);
    if !expected {
        assert!(!stdout.contains(FIXTURE_TOKEN));
    }
}

#[test]
fn fetch_transport_uses_the_runtime_credential_only_for_its_repository() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["remote", "add", "origin", APPROVED_REMOTE]);
    let credential = credential_fixture(&root);

    for (url, canonical, inject_credential, expected) in [
        (
            "https://github.com/Owner/Project",
            APPROVED_REMOTE,
            true,
            true,
        ),
        (APPROVED_REMOTE, APPROVED_REMOTE, false, false),
        (
            "https://github.com/owner/other.git",
            "https://github.com/owner/other.git",
            true,
            false,
        ),
        (
            "https://github.com.example.invalid/owner/project.git",
            "https://github.com.example.invalid/owner/project.git",
            true,
            false,
        ),
        (
            "https://github.com:8443/owner/project.git",
            "https://github.com:8443/owner/project.git",
            true,
            false,
        ),
        (
            "https://github.com/owner/%70roject.git",
            "https://github.com/owner/%70roject.git",
            true,
            false,
        ),
    ] {
        git(&root, &["config", "--local", "remote.origin.url", url]);
        let read = RepositoryRead::open(&root).unwrap().unwrap();
        let plan = FetchPlan::prepare(&read, &root, "origin").unwrap();
        let (command, effective_url) = plan
            .transport_command(&read, inject_credential.then_some(&credential))
            .unwrap();
        assert_eq!(effective_url, canonical);
        // Probe the approved URL even for unrelated plans. Any accidentally
        // configured helper would satisfy Git's lookup for that URL.
        credential_fill(command, APPROVED_REMOTE, expected);
    }
}

#[test]
fn fetch_transport_refuses_a_remote_named_after_the_authorized_url() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Owner/Project",
        ],
    );
    git(
        &root,
        &[
            "config",
            "--local",
            "remote.https://github.com/owner/project.git.url",
            "https://github.com/owner/other.git",
        ],
    );
    let credential = credential_fixture(&root);
    let read = RepositoryRead::open(&root).unwrap().unwrap();
    let plan = FetchPlan::prepare(&read, &root, "origin").unwrap();
    assert!(plan.transport_command(&read, Some(&credential)).is_err());
}

#[test]
fn fetch_transport_helper_checks_the_request_scope() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["remote", "add", "origin", APPROVED_REMOTE]);
    let credential = credential_fixture(&root);
    let read = RepositoryRead::open(&root).unwrap().unwrap();
    let plan = FetchPlan::prepare(&read, &root, "origin").unwrap();

    for (requested, expected) in [
        (APPROVED_REMOTE, true),
        ("https://github.com/owner/project.git/extra", false),
        ("https://github.com/owner/other.git", false),
        (
            "https://github.com.example.invalid/owner/project.git",
            false,
        ),
        ("http://github.com/owner/project.git", false),
    ] {
        let (mut command, _) = plan.transport_command(&read, Some(&credential)).unwrap();
        let helper = command
            .get_args()
            .find_map(|arg| {
                arg.to_str()?
                    .strip_prefix("credential.https://github.com/owner/project.git.helper=")
            })
            .expect("production scoped credential helper");
        // Broaden Git's lookup only in this fixture to exercise the helper's
        // own guard even when Git would skip the URL-specific helper.
        let unscoped = format!("credential.helper={helper}");
        command.args(["-c", &unscoped]);
        credential_fill(command, requested, expected);
    }
}
