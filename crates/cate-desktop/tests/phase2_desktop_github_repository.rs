#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::Value;
use std::{
    env, fs,
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const OFFLINE: &str = r#"
(version 1)
(allow default)
(deny network-outbound)
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;
const ORIGIN: &str = "https://github.com/cate-test/workspace-origin.git";
static CONSOLE_PROBE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn fixture_gh(root: &Path) -> PathBuf {
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let executable = bin.join("gh");
    fs::write(
        &executable,
        r#"#!/bin/sh
case "$1 ${2-}" in
    "--version ") echo "gh version 2.96.0" ;;
    "auth status") exit 0 ;;
    "pr view") exec /bin/cat "$HOME/pull-request.json" ;;
    "pr checkout") exec /usr/bin/git checkout --quiet -b "$5" theirs ;;
    "api user") echo cate-fixture ;;
    "api --hostname"|"api graphql")
        for arg in "$@"; do
            if [ "$arg" = graphql ]; then
                exec /bin/cat "$HOME/pull-requests.json"
            fi
        done
        echo cate-fixture ;;
    *) exit 9 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    let payload = serde_json::json!({ "data": {
        "viewer": { "login": "cate-fixture" },
        "authored": { "pageInfo": { "hasNextPage": false }, "nodes": [{
            "id": "fixture-pr-42", "number": 42, "title": "Fixture pull request",
            "url": "https://github.com/cate-test/workspace-origin/pull/42",
            "updatedAt": "2026-12-11T12:00:00Z", "additions": 2, "deletions": 1,
            "isDraft": false, "repository": { "nameWithOwner": "cate-test/workspace-origin" },
            "author": { "login": "cate-fixture" }, "commits": { "nodes": [] }
        }] },
        "review": { "pageInfo": { "hasNextPage": false }, "nodes": [] }
    } });
    fs::write(root.join("pull-requests.json"), payload.to_string()).unwrap();
    bin
}

fn offline(root: &Path, paths: &WorkspacePaths) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .arg("-D")
        .arg(format!("socket={}", paths.socket().display()))
        .arg("-f")
        .arg(root.join("offline.sb"))
        .current_dir(root);
    command
}

fn git(root: &Path, workspace: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(workspace)
        .args([
            "-c",
            "user.name=Repository fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "private Git setup: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// The pull request adds `theirs.txt`; its base has moved on since, and only
/// the fixture server has that commit. Git reads the server in place of GitHub.
fn seed_pull_request(root: &Path, workspace: &Path) {
    let git = |args: &[&str]| git(root, workspace, args);
    let commit = |name: &str| {
        fs::write(workspace.join(name), "isolated fixture\n").unwrap();
        git(&["add", "--", name]);
        git(&["commit", "--quiet", "-m", name]);
    };
    git(&["checkout", "--quiet", "-b", "theirs"]);
    commit("theirs.txt");
    git(&["checkout", "--quiet", "-b", "newer", "main"]);
    commit("newer.txt");
    let base = git(&["rev-parse", "HEAD"]);
    let server = root.join("server.git");
    let server = server.to_str().unwrap();
    git(&["init", "--quiet", "--bare", server]);
    git(&["push", "--quiet", server, "newer:main"]);
    git(&["checkout", "--quiet", "main"]);
    git(&["branch", "--quiet", "-D", "newer"]);
    git(&["config", &format!("url.{server}.insteadOf"), ORIGIN]);
    let context = serde_json::json!({ "headRefName": "fixture/theirs", "baseRefOid": base });
    fs::write(root.join("pull-request.json"), context.to_string()).unwrap();
}

async fn run(mode: &str) -> Value {
    let _console = CONSOLE_PROBE.lock().await;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    fs::create_dir(&workspace).unwrap();
    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    fs::remove_dir(&workspace).unwrap(); // The fixture producer creates this empty directory.
    fs::write(root.join("offline.sb"), OFFLINE).unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let result = offline(root, &paths)
        .args(["/usr/bin/nc", "-v", "-G", "1", "-z", "127.0.0.1"])
        .arg(listener.local_addr().unwrap().port().to_string())
        .output()
        .unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("Operation not permitted"),
        "isolated process must reject even a live loopback TCP endpoint: {result:?}"
    );
    drop(listener);
    println!(
        "Seatbelt rejected a live loopback TCP endpoint; only the private workspace Unix endpoint is permitted"
    );

    let seeder = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject matching seeder");
    let seed = offline(root, &paths)
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .arg(seeder)
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
        .output()
        .unwrap();
    assert!(seed.status.success(), "private workspace seed: {seed:?}");
    git(root, &workspace, &["init", "-b", "main"]);
    fs::write(workspace.join("local-anchor.txt"), "isolated fixture\n").unwrap();
    git(root, &workspace, &["add", "--", "local-anchor.txt"]);
    git(
        root,
        &workspace,
        &[
            "commit",
            "-m",
            "Seed local repository inspection fixture",
            "--",
            "local-anchor.txt",
        ],
    );
    git(root, &workspace, &["remote", "add", "origin", ORIGIN]);
    let opens = mode == "open";
    if opens {
        seed_pull_request(root, &workspace);
    }
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject matching engine");
    let mut engine_command = offline(root, &paths);
    engine_command
        .arg(engine)
        .arg("serve")
        .arg(&workspace)
        .arg("--data-root")
        .arg(&data.root)
        .args(["--shell", "/bin/sh", "--shell-home"])
        .arg(root)
        .arg("--shell-arg=-c")
        // Every terminal notes the folder it started in.
        .arg("--shell-arg=pwd -P >> \"$HOME/terminals\"; exec /bin/sleep 120");
    if opens || matches!(mode, "overview" | "settings-header") {
        let bin = fixture_gh(root);
        engine_command.arg("--shell-env").arg(if opens {
            format!("PATH={}:/usr/bin:/bin", bin.display())
        } else {
            format!("PATH={}", bin.display())
        });
    }
    let mut engine = FixtureProcess::spawn(&mut engine_command).unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());

    let app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_GITHUB_APP").expect("inject private signed desktop"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("release-key.spki"),
        SigningKey::generate().unwrap().0.public_key(),
    )
    .unwrap();
    let target = root.join("github-owner-probe");
    let compile = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(root.join("modules"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/github_repository_owner.swift"
        ))
        .arg("-o")
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "native repository Swift fixture: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let native = tokio::process::Command::new(target)
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&workspace)
        .arg(paths.socket())
        .arg(mode)
        .output()
        .await
        .unwrap();
    assert!(
        native.status.success(),
        "signed GitHub owner probe: {}\n{}",
        String::from_utf8_lossy(&native.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let result = serde_json::from_slice::<Value>(&native.stdout).unwrap();
    let checkouts = workspace.join(".cate/worktrees");
    if opens {
        let found: Vec<_> = fs::read_dir(&checkouts).unwrap().collect();
        let [Ok(checkout)] = found.as_slice() else {
            panic!("opening the pull request twice uses one worktree: {found:?}");
        };
        let checkout = checkout.path().canonicalize().unwrap();
        assert!(checkout.join("theirs.txt").exists());
        let started = fs::read_to_string(root.join("terminals")).unwrap();
        let there = started
            .lines()
            .filter(|folder| Path::new(folder) == checkout);
        assert_eq!(there.count(), 1, "one terminal in {checkout:?}: {started}");
    } else {
        assert!(!checkouts.exists());
    }
    println!("{result}");
    result
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn native_worktrees_validates_the_direct_pull_request_form_and_reports_origin_mismatch() {
    let row = run("direct-url").await;
    assert_eq!(row["invalidUrlDisabled"], true);
    assert_eq!(row["validUrlEnabled"], true);
    assert_eq!(row["workspaceOriginRejected"], true);
    assert_eq!(row["checkoutAdmitted"], false);
}

#[tokio::test]
#[ignore = "gap: native-github-account-check"]
async fn native_settings_exposes_github_account_check_before_enrollment() {
    let row = run("settings").await;
    assert_eq!(row["deviceSettingsMounted"], true);
    assert_eq!(row["workspaceSettingsMounted"], true);
    assert_eq!(
        row["accountSettingsFound"], true,
        "native Settings must expose the GitHub account-check page: {row}"
    );
    assert_eq!(row["accountCheckVisible"], true);
    assert_eq!(row["signInVisible"], false);
}

#[tokio::test]
#[ignore = "requires a matching signed Desktop, Engine and document-owner fixture on an idle Mac console"]
async fn native_github_settings_and_repository_header_show_the_fixture_account() {
    let row = run("settings-header").await;
    for label in [
        "accountSettingsFound",
        "fixtureAccountShown",
        "fixtureRemoteAndActionsShown",
        "repositoryHeaderOpenedSameAccount",
    ] {
        assert_eq!(
            row[label], true,
            "missing {label} in signed fixture result: {row}"
        );
    }
}

#[tokio::test]
#[ignore = "gap: native-account-pull-requests-overview"]
async fn native_repository_exposes_the_account_scoped_pull_requests_overview() {
    let row = run("overview").await;
    assert_eq!(row["worktreesMounted"], true);
    assert_eq!(row["directPullRequestFormAvailable"], true);
    assert_eq!(
        row["accountOverviewFound"], true,
        "native Repository must provide an account-scoped Pull Requests overview: {row}"
    );
    assert_eq!(
        row["fixturePullRequestVisible"], true,
        "the mounted list must show the fixture pull request: {row}"
    );
}

#[tokio::test]
#[ignore = "needs a signed desktop of protocol 268 or later"]
async fn open_in_cate_starts_one_terminal_in_the_pull_requests_worktree() {
    let row = run("open").await;
    assert_eq!(row["pullRequestTitleShown"], true);
    assert_eq!(row["ownChangeShown"], true);
    assert_eq!(row["foreignChangeShown"], false, "the base moved on: {row}");
    assert_eq!(row["terminalStarted"], true);
    assert_eq!(row["openedAgain"], true);
}
