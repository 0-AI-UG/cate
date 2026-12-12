//! The Repository overlay's pull request list (legacy
//! `PullRequestsOverview`): the signed-in GitHub account's open pull
//! requests and its sign-in. The session asks the runtime; the view in
//! `repository_pull_requests.rs` shows its screen.

use super::github_account::SignIn;
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    github_rpc::{
        GitHubConnection, GitHubLoginOperation, GitHubLoginState, PullRequestInvolvement,
        PullRequestItem, PullRequestsResult,
    },
    repository_rpc::{InspectPullRequestRequest, RepositoryRemote},
};
use std::{collections::BTreeMap, sync::Arc};
use tokio::time::Instant;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PullRequestsScreen {
    pub result: Option<PullRequestsResult>,
    pub loading: bool,
    pub login: GitHubLoginState,
    /// The checkout's remotes once read.
    pub remotes: Option<Result<Vec<RepositoryRemote>, RpcErrorCode>>,
}

impl PullRequestsScreen {
    /// The `picked` remote, else origin, else the first one.
    pub fn remote(&self, picked: Option<&FilePath>) -> Option<&RepositoryRemote> {
        let remotes = self.remotes.as_ref()?.as_ref().ok()?;
        let named = |name: &FilePath| remotes.iter().find(|remote| &remote.name == name);
        picked
            .and_then(named)
            .or_else(|| named(&FilePath::Utf8("origin".into())))
            .or_else(|| remotes.first())
    }

    /// The GitHub repository the list starts on: the shown remote's.
    pub fn workspace_repository(&self, picked: Option<&FilePath>) -> Option<&str> {
        self.remote(picked)?.github.as_deref()
    }

    /// The pull request's number and, when it is listed, its title.
    pub fn title(&self, pull_request: &InspectPullRequestRequest) -> String {
        let listed = match &self.result {
            Some(PullRequestsResult::Ready { items, .. }) => items.as_slice(),
            _ => &[],
        };
        let item = listed.iter().find(|item| {
            item.number == u64::from(pull_request.number)
                && item
                    .repository
                    .eq_ignore_ascii_case(&pull_request.repository)
        });
        match item {
            Some(item) => format!("#{} {}", item.number, item.title),
            None => format!("#{}", pull_request.number),
        }
    }

    /// Whether the checkout's origin is `repository`, once that is known.
    pub fn origin_is(&self, repository: &str) -> Option<bool> {
        let remotes = self.remotes.as_ref()?.as_ref().ok()?;
        let origin = FilePath::Utf8("origin".into());
        Some(remotes.iter().any(|remote| {
            remote.name == origin
                && remote
                    .github
                    .as_deref()
                    .is_some_and(|github| github.eq_ignore_ascii_case(repository))
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PullRequestsIntent {
    /// The overlay shows; reads the checkout's remotes.
    Remotes,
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
    fn request_connection(&mut self) -> bool;
    /// Whether the account was asked for and not taken yet. A disconnect
    /// forgets it.
    fn connection_requested(&self) -> bool;
    fn take_connection(&mut self) -> Option<Result<GitHubConnection, RpcErrorCode>>;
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
    fn request_connection(&mut self) -> bool {
        self.request_github_connection()
    }
    fn connection_requested(&self) -> bool {
        self.github_connection_requested()
    }
    fn take_connection(&mut self) -> Option<Result<GitHubConnection, RpcErrorCode>> {
        self.take_github_connection()
    }
}

#[derive(Default)]
pub(super) struct PullRequests {
    screen: Arc<PullRequestsScreen>,
    /// A list to ask for, and whether GitHub is asked again for it.
    wanted: Option<bool>,
    remotes_wanted: bool,
    sign_in: SignIn,
}

impl PullRequests {
    pub fn screen(&self) -> &Arc<PullRequestsScreen> {
        &self.screen
    }

    /// When the running sign-in is looked at again.
    pub fn deadline(&self) -> Option<Instant> {
        self.sign_in.deadline()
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
            PullRequestsIntent::Remotes => self.remotes_wanted = true,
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
            PullRequestsIntent::SignIn => self.sign_in.start(),
            PullRequestsIntent::CancelSignIn => self.sign_in.cancel(),
        }
        self.show_login();
    }

    fn load(&mut self, refresh: bool) {
        self.wanted = Some(refresh);
        Arc::make_mut(&mut self.screen).loading = true;
    }

    fn show_login(&mut self) {
        if self.screen.login != *self.sign_in.state() {
            Arc::make_mut(&mut self.screen).login = self.sign_in.state().clone();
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
        if self.sign_in.reconcile(client) {
            self.load(true);
            if client.request_list(true) {
                self.wanted = None;
            }
        }
        self.show_login();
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
pub(super) mod tests;
