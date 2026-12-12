use super::*;
use crate::repository::tests::{fixture, git};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
    process::Command,
};

fn credential_fixture(path: &Path) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(br#"{"repository":"Owner/Project","token":"fixture_only_token"}"#)
        .unwrap();
}

#[tokio::test]
async fn private_credential_is_scoped_to_the_approved_repository() {
    let (_fixture, root) = fixture();
    let path = root.parent().unwrap().join("credential.json");
    credential_fixture(&path);
    let credential = GitHubCredential::from_file(&path, &root).unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let origin = GitHubOrigin::parse_name("owner/project").unwrap();
    let other = GitHubOrigin::parse_name("owner/other").unwrap();
    let request = github_request(&client, &origin, 47, Some(&credential))
        .build()
        .unwrap();
    assert_eq!(
        request.url().as_str(),
        "https://api.github.com/repos/owner/project/pulls/47"
    );
    let authorization = &request.headers()[reqwest::header::AUTHORIZATION];
    assert!(authorization.is_sensitive());
    assert_eq!(authorization, "Bearer fixture_only_token");
    assert!(!format!("{credential:?}").contains("fixture_only_token"));
    for (origin, credential) in [(&origin, None), (&other, Some(&credential))] {
        let request = github_request(&client, origin, 47, credential)
            .build()
            .unwrap();
        assert!(
            !request
                .headers()
                .contains_key(reqwest::header::AUTHORIZATION)
        );
    }
}

#[test]
fn private_credential_file_requires_external_unlinked_owner_only_file() {
    let (_fixture, root) = fixture();
    let path = root.parent().unwrap().join("credential.json");
    credential_fixture(&path);
    let inside = root.join("credential.json");
    credential_fixture(&inside);
    assert!(GitHubCredential::from_file(&inside, &root).is_err());
    let symlink_path = root.parent().unwrap().join("credential-link.json");
    symlink(&path, &symlink_path).unwrap();
    assert!(GitHubCredential::from_file(&symlink_path, &root).is_err());
    let hardlink = root.parent().unwrap().join("credential-hardlink.json");
    fs::hard_link(&path, &hardlink).unwrap();
    assert!(GitHubCredential::from_file(&path, &root).is_err());
    fs::remove_file(hardlink).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(GitHubCredential::from_file(&path, &root).is_err());
}

#[test]
fn private_git_helper_reads_anonymous_channel_only_for_approved_repository() {
    let (_fixture, root) = fixture();
    let path = root.parent().unwrap().join("credential.json");
    credential_fixture(&path);
    let credential = GitHubCredential::from_file(&path, &root).unwrap();
    for (remote, path, gets_credential) in [
        ("project.git", "owner/project.git", true),
        ("project.git", "owner/other.git", false),
        ("project", "owner/project", true),
    ] {
        let remote = format!("https://github.com/owner/{remote}");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"exec 3<&0; path=$1; shift; printf 'protocol=https\nhost=github.com\npath=%s\n\n' "$path" | /usr/bin/git "$@""#,
                "cate",
                path,
                "-c",
                "credential.helper=",
            ])
            .current_dir(&root)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0");
        credential.configure_git(&mut command, &remote).unwrap();
        assert!(!format!("{command:?}").contains("fixture_only_token"));
        let output = command.args(["credential", "fill"]).output().unwrap();
        assert_eq!(output.status.success(), gets_credential);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).contains("password=fixture_only_token"),
            gets_credential
        );
    }
    assert!(
        credential
            .configure_git(
                &mut Command::new("/usr/bin/git"),
                "https://github.com/owner/other.git"
            )
            .is_err()
    );
}

#[test]
fn workspace_origin_rejects_non_repositories_missing_remotes_and_non_github_origins() {
    let (_fixture, root) = fixture();
    assert_eq!(workspace_origin(&root).unwrap_err(), origin_mismatch());
    git(&root, &["init", "-b", "feature/x"]);
    assert_eq!(workspace_origin(&root).unwrap_err(), origin_mismatch());

    git(
        &root,
        &["remote", "add", "origin", "https://gitlab.com/org/repo.git"],
    );
    assert_eq!(workspace_origin(&root).unwrap_err(), origin_mismatch());
    git(
        &root,
        &["remote", "set-url", "origin", "git@github.com:org/repo.git"],
    );
    assert_eq!(
        workspace_origin(&root).unwrap(),
        GitHubOrigin("org/repo".into())
    );
}

#[test]
fn workspace_origin_uses_one_exact_github_remote() {
    let (_fixture, root) = fixture();
    git(&root, &["init", "-b", "main"]);
    for url in [
        "git@github.com:Owner/Project.git",
        "https://github.com/Owner/Project.git",
        "ssh://git@github.com/Owner/Project",
    ] {
        git(&root, &["config", "--local", "remote.origin.url", url]);
        let origin = workspace_origin(&root).unwrap();
        assert_eq!(origin, GitHubOrigin("owner/project".into()), "{url}");
        assert_eq!(
            origin.endpoint(47).as_str(),
            "https://api.github.com/repos/owner/project/pulls/47"
        );
    }

    for url in [
        "https://github.com.example.com/Owner/Project",
        "https://account@github.com/Owner/Project",
        "https://github.com/Owner/Other/Project",
        "https://github.com/Owner/Project?next=Project",
        "https://github.com/Owner/%2e%2e",
        "https://github.com/Owner/..",
        "file:///Owner/Project",
    ] {
        git(&root, &["remote", "set-url", "origin", url]);
        assert!(workspace_origin(&root).is_err(), "{url}");
    }
    git(
        &root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/Owner/Project",
        ],
    );
    git(
        &root,
        &[
            "config",
            "--add",
            "remote.origin.url",
            "https://github.com/Owner/Other",
        ],
    );
    assert!(workspace_origin(&root).is_err());
}

#[test]
fn verifies_base_repository_pull_number_and_immutable_head() {
    let head = "1".repeat(40);
    let other = "2".repeat(40);
    let origin = GitHubOrigin::parse_name("Owner/Project").unwrap();
    let expected = expected_request(&origin, "OWNER/project", 47, &head).unwrap();
    assert!(expected_request(&origin, "owner/other", 47, &head).is_err());
    assert!(expected_request(&origin, "owner/project", 0, &head).is_err());
    assert!(expected_request(&origin, "owner/project", 47, &head[..12]).is_err());
    let response = |repository, number, sha| {
        serde_json::to_vec(&serde_json::json!({
            "number": number,
            "base": {"repo": {"full_name": repository}},
            "head": {"sha": sha, "repo": {"full_name": "contributor/fork"}},
            "ignored": true,
        }))
        .unwrap()
    };
    let proof = verify_response(
        &origin,
        47,
        expected,
        &response("Owner/Project", 47, head.as_str()),
    )
    .unwrap();
    assert_eq!(proof.number(), 47);
    assert_eq!(proof.head(), head);
    assert!(proof.valid_for_commit(&head));
    assert!(!proof.valid_for_commit(&other));
    for invalid in [
        response("owner/other", 47, head.as_str()),
        response("owner/project", 48, head.as_str()),
        response("owner/project", 47, other.as_str()),
    ] {
        assert!(verify_response(&origin, 47, expected, &invalid).is_err());
    }
}
