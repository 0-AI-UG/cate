//! Legacy `runtime/github.test.ts`, against a fixture `gh` script with an
//! isolated HOME. Nothing here runs the installed `gh` or reaches GitHub.

use super::*;
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

struct Fixture {
    run: TestRun,
    cli: GitHubCli,
}

/// A `gh` that logs its arguments and then runs `body`.
fn gh(body: &str) -> Fixture {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let home = run.root().join("home");
    fs::create_dir(&home).unwrap();
    let executable = run.root().join("gh");
    fs::write(
        &executable,
        format!("#!/bin/sh\necho \"$1 $2\" >> \"$HOME/calls\"\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    Fixture {
        cli: GitHubCli {
            executable,
            environment: BTreeMap::from([
                ("HOME".into(), home.to_str().unwrap().into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ]),
        },
        run,
    }
}

impl Fixture {
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.run.root().join("home/calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_owned())
            .collect()
    }
}

/// A signed-in `gh` that answers the list query with `payload`.
fn signed_in(payload: &Value) -> Fixture {
    let fixture = gh(r#"case "$1 $4" in
"--version "*) echo "gh version 2.96.0"; echo "release notes" ;;
"auth "*) ;;
"api user") echo alice ;;
"api graphql") printf '%s\n' "$@" > "$HOME/query"; cat "$HOME/payload" ;;
*) exit 9 ;;
esac"#);
    fs::write(fixture.run.root().join("home/payload"), payload.to_string()).unwrap();
    fixture
}

fn payload() -> Value {
    let pr = json!({
        "id": "PR_1", "number": 42, "title": "Fix startup",
        "url": "https://github.com/org/repo/pull/42", "updatedAt": "2026-09-08T10:00:00Z",
        "additions": 20, "deletions": 3, "isDraft": false,
        "repository": { "nameWithOwner": "org/repo" }, "author": null, "commits": { "nodes": [] },
    });
    json!({ "data": {
        "viewer": { "login": "alice" },
        "authored": { "nodes": [pr, {}], "pageInfo": { "hasNextPage": false } },
        "review": { "nodes": [pr], "pageInfo": { "hasNextPage": true } },
    } })
}

#[test]
fn the_list_holds_a_pull_request_once_and_reports_more_results() {
    let Some(PullRequestsResult::Ready {
        account,
        items,
        truncated,
    }) = parse(&payload().to_string())
    else {
        panic!("the complete answer was refused");
    };
    assert_eq!((account.as_str(), truncated), ("alice", true));
    let [item] = items.as_slice() else {
        panic!("expected one pull request: {items:?}");
    };
    assert_eq!((item.id.as_str(), item.number), ("PR_1", 42));
    assert_eq!(item.author, "Deleted account");
    assert_eq!(item.checks, None);
    assert_eq!(item.involvement, PullRequestInvolvement::Authored);
}

#[test]
fn a_partial_answer_is_refused_instead_of_shown_as_complete() {
    let mut partial = payload();
    partial["errors"] = json!([{ "message": "Rate limited" }]);
    assert_eq!(parse(&partial.to_string()), None);
    assert_eq!(parse(r#"{"data":null}"#), None);
}

#[tokio::test]
async fn a_missing_gh_is_reported_without_signing_in() {
    let fixture = gh("exit 1");
    let list = PullRequestList::default();
    for cli in [None, Some(&fixture.cli)] {
        assert!(matches!(
            list.read(cli, true).await,
            PullRequestsResult::MissingCli { .. }
        ));
        assert_eq!(
            connection(cli).await.status,
            GitHubConnectionStatus::MissingCli
        );
    }
    assert_eq!(fixture.calls(), ["--version", "--version"]);
}

#[tokio::test]
async fn a_signed_out_account_is_reported_without_listing() {
    let fixture = gh(r#"[ "$1" = --version ] && echo "gh version 2.96.0""#);
    assert!(matches!(
        PullRequestList::default()
            .read(Some(&fixture.cli), true)
            .await,
        PullRequestsResult::SignedOut { .. }
    ));
    assert_eq!(fixture.calls(), ["--version", "auth status"]);
}

#[tokio::test]
async fn the_connection_names_the_account_and_version_without_listing() {
    let fixture = signed_in(&payload());
    assert_eq!(
        connection(Some(&fixture.cli)).await,
        GitHubConnection {
            status: GitHubConnectionStatus::Connected,
            account: Some("alice".into()),
            version: Some("gh version 2.96.0".into()),
            message: None,
        }
    );
    assert!(!fixture.run.root().join("home/query").exists());
}

#[tokio::test]
async fn a_recent_list_is_reused_until_it_is_refreshed() {
    let fixture = signed_in(&payload());
    let list = PullRequestList::default();
    let first = list.read(Some(&fixture.cli), false).await;
    assert!(matches!(first, PullRequestsResult::Ready { .. }));
    let asked = fixture.calls().len();
    assert_eq!(list.read(Some(&fixture.cli), false).await, first);
    assert_eq!(fixture.calls().len(), asked);
    // Two clients refreshing at once share one fetch.
    let (left, right) = tokio::join!(
        list.read(Some(&fixture.cli), true),
        list.read(Some(&fixture.cli), true)
    );
    assert_eq!((&left, &right), (&first, &first));
    assert_eq!(fixture.calls().len(), asked * 2);
    let query = fs::read_to_string(fixture.run.root().join("home/query")).unwrap();
    assert!(query.contains("authored=is:pr is:open author:alice sort:updated-desc"));
    assert!(query.contains("review=is:pr is:open review-requested:alice sort:updated-desc"));
}

#[tokio::test]
async fn a_failed_list_is_an_error_and_is_asked_again() {
    let fixture = signed_in(&json!({ "errors": [{ "message": "Rate limited" }] }));
    let list = PullRequestList::default();
    assert!(matches!(
        list.read(Some(&fixture.cli), false).await,
        PullRequestsResult::Error { .. }
    ));
    fs::write(
        fixture.run.root().join("home/payload"),
        payload().to_string(),
    )
    .unwrap();
    assert!(matches!(
        list.read(Some(&fixture.cli), false).await,
        PullRequestsResult::Ready { .. }
    ));
}

async fn until(login: &GitHubLogin, done: impl Fn(&GitHubLoginState) -> bool) -> GitHubLoginState {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = login.call(
                GitHubLoginOperation::State,
                None,
                &PullRequestList::default(),
            );
            if done(&state) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sign-in did not get there")
}

#[tokio::test]
async fn sign_in_shows_only_the_code_and_presses_enter_once() {
    let fixture = gh(r#"printf 'First copy your one-time code: ABCD-' >&2
sleep 0.1
printf '1234\nPress Enter to open github.com\n' >&2
read -r _ || exit 1
touch "$HOME/entered"
while [ ! -e "$HOME/finish" ]; do sleep 0.05; done"#);
    let home = fixture.run.root().join("home");
    let (login, list) = (GitHubLogin::default(), PullRequestList::default());
    let start = || {
        login.call(
            GitHubLoginOperation::Start,
            Some(fixture.cli.clone()),
            &list,
        )
    };
    assert_eq!(start().status, GitHubLoginStatus::Pending);
    let pending = until(&login, |state| state.code.is_some()).await;
    assert_eq!(pending.code.as_deref(), Some("ABCD-1234"));
    assert_eq!(pending.status, GitHubLoginStatus::Pending);
    // Starting again keeps the running sign-in.
    assert_eq!(start(), pending);
    fs::write(home.join("finish"), "").unwrap();
    let done = until(&login, |state| state.status != GitHubLoginStatus::Pending).await;
    assert_eq!(done.status, GitHubLoginStatus::Complete);
    assert_eq!(done.code, None);
    assert!(home.join("entered").exists());
    assert_eq!(fixture.calls(), ["auth login"]);
}

/// `gh` waits for an answer nobody can give, except to sign in, which asks.
#[tokio::test]
async fn only_sign_in_may_prompt() {
    let fixture = gh(
        r#"echo "$1 $GH_PROMPT_DISABLED $GIT_TERMINAL_PROMPT $GIT_OPTIONAL_LOCKS" >> "$HOME/settings""#,
    );
    let settings =
        || fs::read_to_string(fixture.run.root().join("home/settings")).unwrap_or_default();
    assert!(fixture.cli.signed_in().await);
    assert_eq!(settings(), "auth 1 0 0\n");
    let mut sign_in = fixture
        .cli
        .command(&["auth", "login", "--web"])
        .spawn()
        .unwrap();
    assert!(sign_in.wait().await.unwrap().success());
    assert_eq!(settings(), "auth 1 0 0\nauth   \n");
}

#[tokio::test]
async fn cancelling_ends_only_that_connections_sign_in() {
    let fixture = gh(r#"echo $$ > "$HOME/pid"
echo "one-time code: ABCD-1234"
exec sleep 60"#);
    let list = PullRequestList::default();
    let (first, second) = (GitHubLogin::default(), GitHubLogin::default());
    first.call(
        GitHubLoginOperation::Start,
        Some(fixture.cli.clone()),
        &list,
    );
    until(&first, |state| state.code.is_some()).await;
    assert_eq!(
        second.call(GitHubLoginOperation::Cancel, None, &list),
        GitHubLoginState::default()
    );
    assert_eq!(
        until(&first, |_| true).await.status,
        GitHubLoginStatus::Pending
    );
    let pid: i32 = fs::read_to_string(fixture.run.root().join("home/pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    first.call(GitHubLoginOperation::Cancel, None, &list);
    assert_eq!(until(&first, |_| true).await, GitHubLoginState::default());
    tokio::time::timeout(Duration::from_secs(10), async {
        while rustix::process::test_kill_process(pid).is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the cancelled gh kept running");
}

#[tokio::test]
async fn a_sign_in_that_cannot_start_or_fails_says_so() {
    let fixture = gh("exit 1");
    for cli in [None, Some(fixture.cli.clone())] {
        let login = GitHubLogin::default();
        login.call(
            GitHubLoginOperation::Start,
            cli,
            &PullRequestList::default(),
        );
        let state = until(&login, |state| state.status != GitHubLoginStatus::Pending).await;
        assert_eq!(state.status, GitHubLoginStatus::Error);
        assert!(state.message.is_some());
    }
}
