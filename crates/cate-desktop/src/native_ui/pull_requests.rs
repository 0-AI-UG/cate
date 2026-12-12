//! The Repository overlay's pull request list (legacy
//! `PullRequestsOverview`): the signed-in GitHub account's open pull
//! requests and its sign-in. The session asks the runtime; the view in
//! `repository_pull_requests.rs` shows its screen.

use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    github_rpc::{
        GitHubLoginOperation, GitHubLoginState, GitHubLoginStatus, PullRequestInvolvement,
        PullRequestItem, PullRequestsResult,
    },
    repository_rpc::RepositoryRemote,
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::time::Instant;

const LOGIN_POLL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PullRequestsScreen {
    pub result: Option<PullRequestsResult>,
    pub loading: bool,
    pub login: GitHubLoginState,
    /// The checkout's remotes once read.
    pub remotes: Option<Result<Vec<RepositoryRemote>, RpcErrorCode>>,
}

impl PullRequestsScreen {
    fn named_origin(&self) -> Option<&RepositoryRemote> {
        let remotes = self.remotes.as_ref()?.as_ref().ok()?;
        remotes
            .iter()
            .find(|remote| remote.name == FilePath::Utf8("origin".into()))
    }

    /// The checkout's own GitHub repository, which the list starts on: its
    /// origin, or its first remote without one.
    pub fn workspace_repository(&self) -> Option<&str> {
        let remotes = self.remotes.as_ref()?.as_ref().ok()?;
        let remote = self.named_origin().or_else(|| remotes.first())?;
        remote.github.as_deref()
    }

    /// Whether the checkout's origin is `repository`, once that is known.
    pub fn origin_is(&self, repository: &str) -> Option<bool> {
        self.remotes.as_ref()?.as_ref().ok()?;
        Some(
            self.named_origin()
                .and_then(|origin| origin.github.as_deref())
                .is_some_and(|origin| origin.eq_ignore_ascii_case(repository)),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PullRequestsIntent {
    /// The list shows; loads it unless it is already there.
    Show,
    Refresh,
    SignIn,
    CancelSignIn,
}

/// The calls the session makes, so its tests need no runtime.
pub(super) trait GitHubClient {
    fn request_list(&mut self, refresh: bool) -> bool;
    fn take_list(&mut self) -> Option<Result<PullRequestsResult, RpcErrorCode>>;
    fn request_remotes(&mut self) -> bool;
    fn take_remotes(&mut self) -> Option<Result<Vec<RepositoryRemote>, RpcErrorCode>>;
    fn request_login(&mut self, operation: GitHubLoginOperation) -> bool;
    fn take_login(&mut self) -> Option<Result<GitHubLoginState, RpcErrorCode>>;
}

impl GitHubClient for LocalReconnectSession {
    fn request_list(&mut self, refresh: bool) -> bool {
        self.request_pull_requests(refresh)
    }
    fn take_list(&mut self) -> Option<Result<PullRequestsResult, RpcErrorCode>> {
        self.take_pull_requests()
    }
    fn request_remotes(&mut self) -> bool {
        self.request_repository_remotes()
    }
    fn take_remotes(&mut self) -> Option<Result<Vec<RepositoryRemote>, RpcErrorCode>> {
        self.take_repository_remotes()
    }
    fn request_login(&mut self, operation: GitHubLoginOperation) -> bool {
        self.request_github_login(operation)
    }
    fn take_login(&mut self) -> Option<Result<GitHubLoginState, RpcErrorCode>> {
        self.take_github_login()
    }
}

#[derive(Default)]
pub(super) struct PullRequests {
    screen: Arc<PullRequestsScreen>,
    /// A list to ask for, and whether GitHub is asked again for it.
    wanted: Option<bool>,
    remotes_wanted: bool,
    login: Option<GitHubLoginOperation>,
    next_poll: Option<Instant>,
}

impl PullRequests {
    pub fn screen(&self) -> &Arc<PullRequestsScreen> {
        &self.screen
    }

    /// When the running sign-in is looked at again.
    pub fn deadline(&self) -> Option<Instant> {
        self.next_poll
    }

    /// A session that has read `origin`, or nothing yet.
    #[cfg(test)]
    pub fn with_remotes(origin: Option<&str>) -> Self {
        Self {
            screen: Arc::new(PullRequestsScreen {
                remotes: origin.map(|github| {
                    Ok(vec![RepositoryRemote {
                        name: FilePath::Utf8("origin".into()),
                        github: Some(github.into()),
                    }])
                }),
                ..PullRequestsScreen::default()
            }),
            ..Self::default()
        }
    }

    /// Forgets everything, as for another connection or a closed overlay.
    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn act(&mut self, intent: PullRequestsIntent) {
        match intent {
            PullRequestsIntent::Show => {
                if self.screen.result.is_none() && !self.screen.loading {
                    self.load(false);
                }
                // A remote may have changed since the list was last shown.
                self.remotes_wanted = true;
            }
            PullRequestsIntent::Refresh => {
                self.load(true);
                self.remotes_wanted = true;
            }
            PullRequestsIntent::SignIn => {
                if self.screen.login.status != GitHubLoginStatus::Pending {
                    self.login = Some(GitHubLoginOperation::Start);
                    self.set_login(GitHubLoginState {
                        status: GitHubLoginStatus::Pending,
                        ..GitHubLoginState::default()
                    });
                }
            }
            PullRequestsIntent::CancelSignIn => {
                self.login = Some(GitHubLoginOperation::Cancel);
                self.set_login(GitHubLoginState::default());
            }
        }
    }

    fn load(&mut self, refresh: bool) {
        self.wanted = Some(refresh);
        Arc::make_mut(&mut self.screen).loading = true;
    }

    fn set_login(&mut self, login: GitHubLoginState) {
        self.next_poll = (login.status == GitHubLoginStatus::Pending && self.login.is_none())
            .then(|| Instant::now() + LOGIN_POLL);
        if self.screen.login != login {
            Arc::make_mut(&mut self.screen).login = login;
        }
    }

    pub fn reconcile(&mut self, client: &mut impl GitHubClient) {
        if let Some(result) = client.take_list()
            && self.wanted.is_none()
            && self.screen.loading
        {
            let screen = Arc::make_mut(&mut self.screen);
            screen.loading = false;
            screen.result = Some(result.unwrap_or_else(unavailable));
        }
        if let Some(refresh) = self.wanted
            && client.request_list(refresh)
        {
            self.wanted = None;
        }
        if let Some(remotes) = client.take_remotes()
            && !self.remotes_wanted
            && self.screen.remotes.as_ref() != Some(&remotes)
        {
            Arc::make_mut(&mut self.screen).remotes = Some(remotes);
        }
        if self.remotes_wanted && client.request_remotes() {
            self.remotes_wanted = false;
        }
        if let Some(answer) = client.take_login()
            && self.login.is_none()
            && self.screen.login.status == GitHubLoginStatus::Pending
        {
            let login = answer.unwrap_or_else(|_| GitHubLoginState {
                status: GitHubLoginStatus::Error,
                code: None,
                message: Some("Could not check GitHub sign-in. Try again.".into()),
            });
            if login.status == GitHubLoginStatus::Complete {
                self.load(true);
                if client.request_list(true) {
                    self.wanted = None;
                }
            }
            self.set_login(login);
        }
        if let Some(operation) = self.login
            && client.request_login(operation)
        {
            self.login = None;
            let login = self.screen.login.clone();
            self.set_login(login);
        } else if self.next_poll.is_some_and(|poll| poll <= Instant::now())
            && client.request_login(GitHubLoginOperation::State)
        {
            self.next_poll = Some(Instant::now() + LOGIN_POLL);
        }
    }
}

fn unavailable(code: RpcErrorCode) -> PullRequestsResult {
    PullRequestsResult::Error {
        message: match code {
            RpcErrorCode::Unauthorized => "Trust this workspace to see pull requests.",
            _ => "Could not load pull requests. Try again.",
        }
        .into(),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PullRequestSort {
    #[default]
    Updated,
    Oldest,
    Changes,
}

impl PullRequestSort {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Updated, "Recently updated"),
        (Self::Oldest, "Oldest updated"),
        (Self::Changes, "Most changes"),
    ];
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PullRequestShow {
    #[default]
    All,
    Authored,
    Review,
    Drafts,
}

impl PullRequestShow {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::All, "All open"),
        (Self::Authored, "Authored"),
        (Self::Review, "Review requested"),
        (Self::Drafts, "Drafts"),
    ];

    fn holds(self, item: &PullRequestItem) -> bool {
        match self {
            Self::All => true,
            Self::Authored => item.involvement == PullRequestInvolvement::Authored,
            Self::Review => item.involvement == PullRequestInvolvement::Review,
            Self::Drafts => item.draft,
        }
    }
}

/// How one overlay narrows and orders the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PullRequestFilter {
    pub query: String,
    pub show: PullRequestShow,
    pub repository: Option<String>,
    pub sort: PullRequestSort,
}

impl PullRequestFilter {
    pub fn active(&self) -> bool {
        self.show != PullRequestShow::All || self.repository.is_some()
    }

    /// The items that match every word, in order.
    pub fn apply<'a>(&self, items: &'a [PullRequestItem]) -> Vec<&'a PullRequestItem> {
        let query = self.query.to_lowercase();
        let mut shown: Vec<_> = items
            .iter()
            .filter(|item| {
                let text = format!(
                    "{} {} {} #{}",
                    item.title, item.repository, item.author, item.number
                )
                .to_lowercase();
                query.split_whitespace().all(|word| text.contains(word))
                    && self
                        .repository
                        .as_ref()
                        .is_none_or(|repository| item.repository.eq_ignore_ascii_case(repository))
                    && self.show.holds(item)
            })
            .collect();
        // GitHub's times share one UTC format, so they sort as text.
        match self.sort {
            PullRequestSort::Updated => {
                shown.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            }
            PullRequestSort::Oldest => shown.sort_by(|a, b| a.updated_at.cmp(&b.updated_at)),
            PullRequestSort::Changes => {
                shown.sort_by_key(|item| {
                    std::cmp::Reverse(item.additions.saturating_add(item.deletions))
                });
            }
        }
        shown
    }
}

/// The repositories to filter by: those listed and the workspace's own.
/// GitHub ignores the case of a name, so each shows once.
pub(super) fn repositories(items: &[PullRequestItem], workspace: Option<&str>) -> Vec<String> {
    let mut names = BTreeMap::new();
    for name in items
        .iter()
        .map(|item| item.repository.as_str())
        .chain(workspace)
    {
        names
            .entry(name.to_ascii_lowercase())
            .or_insert_with(|| name.to_owned());
    }
    names.into_values().collect()
}

#[cfg(test)]
#[path = "pull_requests_tests.rs"]
mod tests;
