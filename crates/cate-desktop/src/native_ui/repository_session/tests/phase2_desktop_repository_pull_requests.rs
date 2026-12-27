//! The Pull Requests list and its "Open in Cate". The live test runs a
//! private engine whose only `gh` is a fixture script; nothing here reaches
//! GitHub or the installed `gh`.

use super::*;
use crate::native_ui::pull_requests::PullRequestsIntent;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::{
    ClientDeclaration,
    github_rpc::{GitHubLoginStatus, PullRequestsResult},
    repository_rpc::{BranchComparisonSelection, OpenedPullRequest},
};
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

fn checkout(name: &str) -> LinkedWorktree {
    LinkedWorktree {
        registration: FilePath::Utf8(name.into()),
        locked: false,
        observation: Some("a".repeat(64)),
        checkout: LinkedCheckout::Ready {
            path: FilePath::Utf8(format!("/workspace/.cate/worktrees/{name}")),
        },
    }
}

fn inventory(linked: Vec<LinkedWorktree>) -> WorktreeInventory {
    WorktreeInventory {
        repository_present: true,
        records: linked
            .iter()
            .map(|linked| WorktreeRecord::Managed {
                registration: linked.registration.clone(),
            })
            .collect(),
        linked,
        archives: vec![],
    }
}

/// An open overlay whose checkout has `origin` and `linked` worktrees.
fn overlay(origin: Option<&str>, linked: Vec<LinkedWorktree>) -> RepositorySession {
    let mut session = RepositorySession {
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    session.open();
    session.pull_requests = PullRequests::with_remotes(origin);
    session.show_pull_requests();
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("open repository")
    };
    Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
        inventory: Some(Arc::new(inventory(linked))),
        ..WorktreeView::default()
    }));
    session
}

fn snapshot(session: &RepositorySession) -> &RepositorySnapshot {
    let RepositoryScreen::Open(snapshot) = session.screen() else {
        panic!("open repository")
    };
    snapshot
}

fn status(session: &RepositorySession) -> Option<&str> {
    match &snapshot(session).sources {
        Some(RepositorySources::Worktrees(worktrees)) => worktrees.status.as_deref(),
        _ => None,
    }
}

fn request() -> InspectPullRequestRequest {
    InspectPullRequestRequest {
        repository: "org/repo".into(),
        number: 42,
    }
}

#[test]
fn open_in_cate_refuses_a_pull_request_of_another_repository() {
    let mut session = overlay(Some("org/other"), vec![checkout("pr-42-abc")]);
    session.act(RepositoryAction::OpenPullRequest(request()));
    assert!(session.worktree_request.is_none());
    assert!(session.checkout().is_none());
    assert!(
        status(&session)
            .unwrap()
            .starts_with("Open your local org/repo workspace in Cate first")
    );
}

fn opened(name: &str) -> OpenedPullRequest {
    OpenedPullRequest {
        record: cate_model::WorktreeId::new("worktree").unwrap(),
        worktree: checkout(name),
        changes: BranchComparisonSelection {
            old: "b".repeat(40),
            new: "c".repeat(40),
        },
    }
}

#[test]
fn open_in_cate_shows_the_pull_requests_own_changes_in_its_checkout() {
    // Also while the origin is unknown: the runtime checks it.
    let mut session = overlay(None, vec![checkout("pr-42-abc")]);
    for count in 1..=2 {
        // The second time shows the same changes again.
        session.worktree_request = None;
        if let RepositoryScreen::Open(snapshot) = &mut session.screen {
            Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
                inventory: Some(Arc::new(inventory(vec![checkout("pr-42-abc")]))),
                ..WorktreeView::default()
            }));
        }
        session.act(RepositoryAction::OpenPullRequest(request()));
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::OpenPullRequest(queued)) if queued == &request()));
        assert_eq!(snapshot(&session).opening_pull_request, Some(request()));
        // The view stays until the pull request is there.
        session.act(RepositoryAction::CompareCombined);
        assert!(session.mutating_worktree());

        session.finish_opening_pull_request(&request(), Ok(opened("pr-42-abc")));
        assert!(session.worktree_request.is_none());
        let shown = snapshot(&session);
        assert_eq!(
            shown.comparison,
            Comparison::Commits {
                old: "b".repeat(40),
                new: "c".repeat(40),
            }
        );
        assert!(shown.combined.is_none() && shown.sources.is_none());
        assert_eq!(
            shown.checkout.as_ref().unwrap().registration,
            checkout("pr-42-abc").registration
        );
        let view = shown.opened_pull_request.as_ref().unwrap();
        assert_eq!((view.count, view.title.as_str()), (count, "#42"));
        assert_eq!(shown.opening_pull_request, None);
    }
    // Other changes are not the pull request's.
    session.act(RepositoryAction::CompareCombined);
    assert!(snapshot(&session).opened_pull_request.is_none());
}

#[test]
fn a_pull_request_that_does_not_open_changes_no_view() {
    let mut session = overlay(Some("org/repo"), vec![]);
    session.act(RepositoryAction::OpenPullRequest(request()));
    let mut changed = opened("pr-42-abc");
    changed.worktree.observation = None;
    session.finish_opening_pull_request(&request(), Ok(changed));
    let Some(WorktreeRequest::List(Some(status))) = &session.worktree_request else {
        panic!("the worktrees were not read again")
    };
    assert!(status.starts_with("Could not open the pull request."));
    let shown = snapshot(&session);
    assert!(shown.checkout.is_none() && shown.opened_pull_request.is_none());
    assert_eq!(shown.opening_pull_request, None);
}

const GH: &str = r#"#!/bin/sh
case "$1 $2" in
"--version "*) echo "gh version 2.96.0" ;;
"auth status") test -f "$HOME/signed-in" ;;
"auth login") echo "! First copy your one-time code: ABCD-1234" >&2
  while ! test -f "$HOME/approve"; do /bin/sleep 0.05; done
  : > "$HOME/signed-in" ;;
"api user"|"api --hostname") case "$*" in
  *graphql*) /bin/cat "$HOME/payload" ;;
  *) echo alice ;;
  esac ;;
"api graphql") /bin/cat "$HOME/payload" ;;
"pr view") /bin/cat "$HOME/pull-request" ;;
"pr checkout") git checkout --quiet -b "$5" theirs ;;
*) exit 9 ;;
esac
"#;

const PAYLOAD: &str = r#"{"data":{"viewer":{"login":"alice"},
"authored":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":"PR_1","number":42,"title":"Fix startup",
"url":"https://github.com/Org/Repo/pull/42","updatedAt":"2026-09-08T10:00:00Z","additions":20,"deletions":3,
"isDraft":false,"repository":{"nameWithOwner":"Org/Repo"},"author":{"login":"alice"},
"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}]},
"review":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}"#;

fn git(workspace: &Path, home: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .current_dir(workspace)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Live {
    run: TestRun,
    _engine: FixtureProcess,
    client: LocalReconnectSession,
    session: RepositorySession,
}

impl Live {
    async fn start() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (workspace, home, bin) = (
            run.root().join("p"),
            run.root().join("h"),
            run.root().join("bin"),
        );
        for directory in [&workspace, &home, &bin] {
            fs::create_dir(directory).unwrap();
        }
        fs::write(home.join("payload"), PAYLOAD).unwrap();
        fs::write(bin.join("gh"), GH).unwrap();
        fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o700)).unwrap();
        for args in [
            &["init", "--quiet", "-b", "fixture"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://person:secret@github.com/org/repo.git",
            ],
        ] {
            git(&workspace, &home, args);
        }
        let data = DataPaths::new(&run.root().join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace, &data).unwrap();
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine");
        let mut engine = FixtureProcess::spawn(
            Command::new(engine)
                .env_clear()
                .env("HOME", &home)
                .current_dir(run.root())
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&home)
                .arg("--shell-env")
                .arg(format!("PATH={}:/usr/bin:/bin", bin.display())),
        )
        .unwrap();
        assert_eq!(
            engine.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("pull-requests").unwrap()),
            paths.socket(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![23],
                name: "Pull Requests Fixture".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        while client.session().core().state() != DocumentConnectionState::Live
            || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
        {
            client.step().await.unwrap();
        }
        client.decide_trust(true).unwrap();
        while !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != TrustState::Trusted
        {
            client.step().await.unwrap();
        }
        let mut session = RepositorySession::default();
        session.reconcile(Some(&client));
        session.open();
        Self {
            run,
            _engine: engine,
            client,
            session,
        }
    }

    /// Runs the session's requests until the overlay is `done`.
    async fn drive(&mut self, done: impl Fn(&RepositorySnapshot) -> bool) {
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        let ended = std::sync::Arc::default();
        let reached = tokio::time::timeout(Duration::from_secs(60), async {
            while !done(snapshot(&self.session)) {
                self.session.drive(&mut self.client, false, &ended);
                self.session.step(&mut self.client).await;
                tokio::select! {
                    result = self.client.step() => { result.unwrap(); }
                    _ = tick.tick() => {}
                }
                self.session.reconcile(Some(&self.client));
            }
        })
        .await;
        let shown = snapshot(&self.session);
        assert!(
            reached.is_ok(),
            "the overlay stayed at {:?}, {:?}",
            status(&self.session),
            shown.error
        );
    }

    async fn until(&mut self, done: impl Fn(&RepositorySnapshot) -> bool) {
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        let reached = tokio::time::timeout(Duration::from_secs(20), async {
            while !done(snapshot(&self.session)) {
                tokio::select! {
                    result = self.client.step() => { result.unwrap(); }
                    _ = tick.tick() => {}
                }
                self.session.reconcile_pull_requests(&mut self.client);
            }
        })
        .await;
        assert!(
            reached.is_ok(),
            "the list stayed at {:?}",
            snapshot(&self.session).pull_requests
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_signed_out_list_signs_in_and_then_shows_the_accounts_pull_requests() {
    let mut live = Live::start().await;
    live.session
        .act(RepositoryAction::PullRequests(PullRequestsIntent::Show));
    live.until(|snapshot| {
        matches!(
            snapshot.pull_requests.result,
            Some(PullRequestsResult::SignedOut { .. })
        ) && snapshot.pull_requests.remotes.is_some()
    })
    .await;
    assert_eq!(
        snapshot(&live.session)
            .pull_requests
            .workspace_repository(None),
        Some("org/repo")
    );
    live.session
        .act(RepositoryAction::PullRequests(PullRequestsIntent::SignIn));
    live.until(|snapshot| snapshot.pull_requests.login.code.as_deref() == Some("ABCD-1234"))
        .await;
    fs::write(live.run.root().join("h/approve"), "").unwrap();
    live.until(|snapshot| {
        matches!(
            snapshot.pull_requests.result,
            Some(PullRequestsResult::Ready { .. })
        )
    })
    .await;
    let screen = &snapshot(&live.session).pull_requests;
    assert_eq!(screen.login.status, GitHubLoginStatus::Complete);
    let Some(PullRequestsResult::Ready { account, items, .. }) = &screen.result else {
        unreachable!()
    };
    assert_eq!(account, "alice");
    assert_eq!(items.len(), 1);
    assert_eq!(screen.origin_is(&items[0].repository), Some(true));
}

/// Settings › GitHub on its own: the account, then the same sign-in.
#[tokio::test(flavor = "current_thread")]
async fn the_settings_page_shows_the_account_after_signing_in() {
    use crate::native_ui::github_account::{GitHubAccount, GitHubAccountIntent};
    use cate_protocol::github_rpc::GitHubConnectionStatus;

    async fn until(
        live: &mut Live,
        account: &mut GitHubAccount,
        status: GitHubConnectionStatus,
        code: Option<&str>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        let reached = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                account.reconcile(&mut live.client);
                let screen = account.screen();
                if !screen.checking
                    && screen.connection.as_ref().map(|shown| shown.status) == Some(status)
                    && (code.is_none() || screen.login.code.as_deref() == code)
                {
                    return;
                }
                tokio::select! {
                    result = live.client.step() => { result.unwrap(); }
                    _ = tick.tick() => {}
                }
            }
        })
        .await;
        assert!(reached.is_ok(), "the page stayed at {:?}", account.screen());
    }

    let mut live = Live::start().await;
    let mut account = GitHubAccount::default();
    account.act(GitHubAccountIntent::Watch(true));
    until(
        &mut live,
        &mut account,
        GitHubConnectionStatus::SignedOut,
        None,
    )
    .await;
    account.act(GitHubAccountIntent::SignIn);
    until(
        &mut live,
        &mut account,
        GitHubConnectionStatus::SignedOut,
        Some("ABCD-1234"),
    )
    .await;
    fs::write(live.run.root().join("h/approve"), "").unwrap();
    until(
        &mut live,
        &mut account,
        GitHubConnectionStatus::Connected,
        None,
    )
    .await;
    let screen = account.screen();
    assert_eq!(screen.login.status, GitHubLoginStatus::Complete);
    let shown = screen.connection.as_ref().unwrap();
    assert_eq!(shown.account.as_deref(), Some("alice"));
    assert!(shown.version.is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn open_in_cate_lists_only_what_the_pull_request_changed() {
    let mut live = Live::start().await;
    let (workspace, home) = (live.run.root().join("p"), live.run.root().join("h"));
    let git = |args: &[&str]| git(&workspace, &home, args);
    let commit = |name: &str| {
        fs::write(workspace.join(name), name).unwrap();
        git(&["add", "--", name]);
        git(&["commit", "--quiet", "-m", name]);
        git(&["rev-parse", "HEAD"])
    };
    let first = commit("first.txt");
    git(&["checkout", "--quiet", "-b", "theirs"]);
    commit("theirs.txt");
    git(&["checkout", "--quiet", "fixture"]);
    // The target branch moved on, on the server only.
    let server = live.run.root().join("server.git");
    let server = server.to_str().unwrap();
    git(&["init", "--quiet", "--bare", server]);
    let base = commit("newer.txt");
    git(&["push", "--quiet", server, "fixture"]);
    git(&["reset", "--quiet", "--hard", &first]);
    let origin = git(&["remote", "get-url", "origin"]);
    git(&["config", &format!("url.{server}.insteadOf"), &origin]);
    fs::write(
        home.join("pull-request"),
        format!(r#"{{"headRefName":"fix/it","baseRefOid":"{base}"}}"#),
    )
    .unwrap();

    live.session.act(RepositoryAction::Worktrees);
    live.drive(|snapshot| {
        matches!(&snapshot.sources, Some(RepositorySources::Worktrees(worktrees))
            if !worktrees.busy && worktrees.inventory.is_some())
    })
    .await;
    live.session
        .act(RepositoryAction::OpenPullRequest(request()));
    live.drive(|snapshot| {
        snapshot.opened_pull_request.is_some()
            && snapshot.inventory_ready
            && !snapshot.files.is_empty()
    })
    .await;
    let shown = snapshot(&live.session);
    let files: Vec<_> = shown.files.iter().map(|file| &file.path).collect();
    assert_eq!(files, [&FilePath::Utf8("theirs.txt".into())]);
    assert!(shown.checkout.is_some());
}
