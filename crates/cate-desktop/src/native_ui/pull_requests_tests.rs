use super::{super::github_account::LOGIN_POLL, *};
use cate_protocol::github_rpc::GitHubLoginStatus;

#[derive(Default)]
pub(in crate::native_ui) struct FakeClient {
    lists: Vec<bool>,
    pub logins: Vec<GitHubLoginOperation>,
    pub connections: usize,
    pub asking: bool,
    connection: Option<Result<GitHubConnection, RpcErrorCode>>,
    list: Option<Result<PullRequestsResult, RpcErrorCode>>,
    pub login: Option<Result<GitHubLoginState, RpcErrorCode>>,
    remotes: Option<Result<Vec<RepositoryRemote>, RpcErrorCode>>,
}

impl FakeClient {
    pub fn answer_connection(&mut self, answer: Result<GitHubConnection, RpcErrorCode>) {
        self.connection = Some(answer);
    }
}

impl GitHubClient for FakeClient {
    fn request_connection(&mut self) -> bool {
        self.connections += 1;
        self.asking = true;
        true
    }
    fn connection_requested(&self) -> bool {
        self.asking
    }
    fn take_connection(&mut self) -> Option<Result<GitHubConnection, RpcErrorCode>> {
        let answer = self.connection.take()?;
        self.asking = false;
        Some(answer)
    }
    fn request_list(&mut self, refresh: bool) -> bool {
        self.lists.push(refresh);
        true
    }
    fn take_list(&mut self) -> Option<Result<PullRequestsResult, RpcErrorCode>> {
        self.list.take()
    }
    fn request_remotes(&mut self) -> bool {
        true
    }
    fn take_remotes(&mut self) -> Option<Result<Vec<RepositoryRemote>, RpcErrorCode>> {
        self.remotes.take()
    }
    fn request_login(&mut self, operation: GitHubLoginOperation) -> bool {
        self.logins.push(operation);
        true
    }
    fn take_login(&mut self) -> Option<Result<GitHubLoginState, RpcErrorCode>> {
        self.login.take()
    }
}

fn item(id: &str, repository: &str, updated_at: &str) -> PullRequestItem {
    PullRequestItem {
        id: id.into(),
        number: 42,
        title: "Fix startup".into(),
        url: format!("https://github.com/{repository}/pull/42"),
        repository: repository.into(),
        author: "alice".into(),
        updated_at: updated_at.into(),
        additions: 20,
        deletions: 3,
        draft: false,
        checks: Some("SUCCESS".into()),
        involvement: PullRequestInvolvement::Authored,
    }
}

fn login(status: GitHubLoginStatus, code: Option<&str>) -> GitHubLoginState {
    GitHubLoginState {
        status,
        code: code.map(Into::into),
        message: None,
    }
}

#[test]
fn the_list_loads_once_when_shown_and_again_when_refreshed() {
    let (mut session, mut client) = (PullRequests::default(), FakeClient::default());
    session.act(PullRequestsIntent::Show);
    assert!(session.screen().loading);
    session.reconcile(&mut client);
    session.act(PullRequestsIntent::Show);
    session.reconcile(&mut client);
    assert_eq!(client.lists, [false]);

    let ready = PullRequestsResult::Ready {
        account: "alice".into(),
        items: vec![item("a", "org/repo", "2026-09-08T10:00:00Z")],
        truncated: false,
    };
    client.list = Some(Ok(ready.clone()));
    session.reconcile(&mut client);
    assert_eq!(session.screen().result, Some(ready.clone()));
    assert!(!session.screen().loading);

    // The old list stays while a new one loads.
    session.act(PullRequestsIntent::Refresh);
    session.reconcile(&mut client);
    assert_eq!(client.lists, [false, true]);
    assert_eq!(session.screen().result, Some(ready));
    client.list = Some(Err(RpcErrorCode::DeadlineExceeded));
    session.reconcile(&mut client);
    assert!(matches!(
        session.screen().result,
        Some(PullRequestsResult::Error { .. })
    ));
}

/// Legacy "shows sign-in and starts login only when clicked".
#[tokio::test(start_paused = true)]
async fn sign_in_starts_when_asked_is_polled_and_reloads_the_list() {
    let (mut session, mut client) = (PullRequests::default(), FakeClient::default());
    session.act(PullRequestsIntent::Show);
    session.reconcile(&mut client);
    assert_eq!(client.logins, []);

    session.act(PullRequestsIntent::SignIn);
    session.act(PullRequestsIntent::SignIn);
    assert_eq!(session.screen().login.status, GitHubLoginStatus::Pending);
    session.reconcile(&mut client);
    assert_eq!(client.logins, [GitHubLoginOperation::Start]);
    client.login = Some(Ok(login(GitHubLoginStatus::Pending, None)));
    session.reconcile(&mut client);
    assert_eq!(client.logins.len(), 1);

    tokio::time::advance(LOGIN_POLL).await;
    session.reconcile(&mut client);
    assert_eq!(
        client.logins,
        [GitHubLoginOperation::Start, GitHubLoginOperation::State]
    );
    let code = login(GitHubLoginStatus::Pending, Some("ABCD-1234"));
    client.login = Some(Ok(code.clone()));
    session.reconcile(&mut client);
    assert_eq!(session.screen().login, code);

    client.login = Some(Ok(login(GitHubLoginStatus::Complete, None)));
    session.reconcile(&mut client);
    assert_eq!(client.lists, [false, true]);
    assert_eq!(session.deadline(), None);
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_sign_in_ignores_a_late_answer() {
    let (mut session, mut client) = (PullRequests::default(), FakeClient::default());
    session.act(PullRequestsIntent::SignIn);
    session.reconcile(&mut client);
    session.act(PullRequestsIntent::CancelSignIn);
    client.login = Some(Ok(login(GitHubLoginStatus::Pending, Some("ABCD-1234"))));
    session.reconcile(&mut client);
    assert_eq!(session.screen().login, GitHubLoginState::default());
    assert_eq!(
        client.logins,
        [GitHubLoginOperation::Start, GitHubLoginOperation::Cancel]
    );
    assert_eq!(session.deadline(), None);
}

#[test]
fn the_filter_matches_every_word_and_narrows_by_group_and_repository() {
    let mut review = item("review", "org/other", "2026-09-09T10:00:00Z");
    review.involvement = PullRequestInvolvement::Review;
    review.draft = true;
    review.number = 7;
    review.author = "bob".into();
    let items = [item("mine", "org/repo", "2026-09-08T10:00:00Z"), review];
    let shown = |filter: PullRequestFilter| -> Vec<String> {
        filter
            .apply(&items)
            .iter()
            .map(|item| item.id.clone())
            .collect()
    };
    let search = |query: &str| {
        shown(PullRequestFilter {
            query: query.into(),
            ..PullRequestFilter::default()
        })
    };
    assert_eq!(search(""), ["review", "mine"]);
    assert_eq!(search(" STARTUP  bob "), ["review"]);
    assert_eq!(search("#42"), ["mine"]);
    assert_eq!(search("startup nobody"), Vec::<String>::new());
    for (show, expected) in [
        (PullRequestShow::Authored, "mine"),
        (PullRequestShow::Review, "review"),
        (PullRequestShow::Drafts, "review"),
    ] {
        let filter = PullRequestFilter {
            show,
            ..PullRequestFilter::default()
        };
        assert!(filter.active());
        assert_eq!(shown(filter), [expected]);
    }
    assert_eq!(
        shown(PullRequestFilter {
            repository: Some("org/repo".into()),
            ..PullRequestFilter::default()
        }),
        ["mine"]
    );
    assert_eq!(repositories(&items, None), ["org/other", "org/repo"]);
    assert_eq!(
        repositories(&items, Some("Org/Repo")),
        ["org/other", "org/repo"]
    );
    assert_eq!(repositories(&[], Some("Org/Repo")), ["Org/Repo"]);
    assert_eq!(
        shown(PullRequestFilter {
            repository: Some("Org/Repo".into()),
            ..PullRequestFilter::default()
        }),
        ["mine"]
    );
}

#[test]
fn the_list_sorts_by_update_time_and_size() {
    let mut large = item("large", "org/repo", "2026-09-07T10:00:00Z");
    large.deletions = 900;
    let items = [
        item("old", "org/repo", "2026-09-06T10:00:00Z"),
        large,
        item("new", "org/repo", "2026-09-08T10:00:00Z"),
    ];
    for (sort, expected) in [
        (PullRequestSort::Updated, ["new", "large", "old"]),
        (PullRequestSort::Oldest, ["old", "large", "new"]),
        (PullRequestSort::Changes, ["large", "old", "new"]),
    ] {
        let filter = PullRequestFilter {
            sort,
            ..PullRequestFilter::default()
        };
        let shown: Vec<_> = filter.apply(&items).iter().map(|i| i.id.as_str()).collect();
        assert_eq!(shown, expected);
    }
}

#[test]
fn the_list_starts_on_the_origin_or_the_first_remote() {
    let remote = |name: &str, github: Option<&str>| RepositoryRemote {
        name: FilePath::Utf8(name.into()),
        github: github.map(Into::into),
    };
    let screen = |remotes| PullRequestsScreen {
        remotes: Some(remotes),
        ..PullRequestsScreen::default()
    };
    let both = screen(Ok(vec![
        remote("fork", Some("me/repo")),
        remote("origin", Some("Org/Repo")),
    ]));
    assert_eq!(both.workspace_repository(None), Some("Org/Repo"));
    assert_eq!(both.origin_is("org/repo"), Some(true));
    assert_eq!(both.origin_is("me/repo"), Some(false));
    let upstream = screen(Ok(vec![remote("upstream", Some("Org/Repo"))]));
    assert_eq!(upstream.workspace_repository(None), Some("Org/Repo"));
    assert_eq!(upstream.origin_is("org/repo"), Some(false));
    let elsewhere = screen(Ok(vec![
        remote("fork", Some("me/repo")),
        remote("origin", None),
    ]));
    assert_eq!(elsewhere.workspace_repository(None), None);
    for unknown in [
        screen(Err(RpcErrorCode::Internal)),
        PullRequestsScreen::default(),
    ] {
        assert_eq!(unknown.workspace_repository(None), None);
        assert_eq!(unknown.origin_is("org/repo"), None);
    }
}

/// The remotes only choose where the filter starts, so the list loads
/// whether their read fails before or after it, or is over its limit.
#[test]
fn the_list_loads_without_a_preselected_repository_when_the_remotes_fail() {
    let ready = PullRequestsResult::Ready {
        account: "alice".into(),
        items: vec![item("a", "org/repo", "2026-09-08T10:00:00Z")],
        truncated: false,
    };
    for code in [RpcErrorCode::Internal, RpcErrorCode::ResourceExhausted] {
        for remotes_first in [true, false] {
            let (mut session, mut client) = (PullRequests::default(), FakeClient::default());
            session.act(PullRequestsIntent::Show);
            session.reconcile(&mut client);
            for remotes in [remotes_first, !remotes_first] {
                if remotes {
                    client.remotes = Some(Err(code));
                } else {
                    client.list = Some(Ok(ready.clone()));
                }
                session.reconcile(&mut client);
            }
            let screen = session.screen();
            assert_eq!(screen.remotes, Some(Err(code)));
            assert_eq!(screen.result, Some(ready.clone()));
            assert!(!screen.loading);
            assert_eq!(screen.workspace_repository(None), None);
        }
    }
}
