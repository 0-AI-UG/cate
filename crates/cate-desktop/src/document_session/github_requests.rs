//! The host's GitHub account, its pull requests and the checkout's remotes.
//! `gh` may take a while, so answers are collected when they arrive.

use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    github_rpc::{
        Connection, GitHubConnection, GitHubLoginOperation, GitHubLoginRequest, GitHubLoginState,
        Login, PullRequests, PullRequestsRequest, PullRequestsResult,
    },
    repository_rpc::{
        ReadWorktreeBases, Remotes, RepositoryRemote, WorktreeBases, WorktreeBasesRequest,
        WorktreePullRequestReport, WorktreePullRequests, WorktreePullRequestsRequest,
        WorktreeReports, WorktreeSummaries,
    },
};

#[derive(Default)]
pub(super) struct GitHubRequests {
    next: u64,
    queued: Vec<(u64, Message)>,
    cancel: Vec<u64>,
    list: Option<u64>,
    list_result: Option<Result<PullRequestsResult, RpcErrorCode>>,
    remotes: Option<u64>,
    remotes_result: Option<Result<Vec<RepositoryRemote>, RpcErrorCode>>,
    bases: Option<u64>,
    bases_result: Option<Result<WorktreeBases, RpcError>>,
    summaries: Option<u64>,
    summaries_result: Option<WorktreeReports>,
    worktree_pulls: Option<u64>,
    worktree_pulls_result: Option<WorktreePullRequestReport>,
    connection: Option<u64>,
    connection_result: Option<Result<GitHubConnection, RpcErrorCode>>,
    login: Option<u64>,
    login_result: Option<Result<GitHubLoginState, RpcErrorCode>>,
}

impl GitHubRequests {
    fn queue<M: RpcMethod>(&mut self, params: &M::Params) -> Option<u64> {
        let id = self.next.checked_add(1)?;
        let message = M::request(id, params).ok()?;
        self.next = id;
        self.queued.push((id, message));
        Some(id)
    }

    /// Forgets a request whose answer no longer matters.
    fn drop_request(&mut self, id: Option<u64>) {
        let Some(id) = id else {
            return;
        };
        let queued = self.queued.len();
        self.queued.retain(|(other, _)| *other != id);
        if self.queued.len() == queued {
            self.cancel.push(id);
        }
    }

    /// Asks for the list; an outstanding request already answers it.
    pub(super) fn list(&mut self, refresh: bool) -> bool {
        if self.list.is_none() {
            self.list = self.queue::<PullRequests>(&PullRequestsRequest { refresh });
        }
        self.list.is_some()
    }

    /// Asks for the remotes; an outstanding request already answers it.
    pub(super) fn remotes(&mut self) -> bool {
        if self.remotes.is_none() {
            self.remotes = self.queue::<Remotes>(&());
        }
        self.remotes.is_some()
    }

    pub(super) fn take_remotes(&mut self) -> Option<Result<Vec<RepositoryRemote>, RpcErrorCode>> {
        self.remotes_result.take()
    }

    /// Asks what a worktree can start from, in place of an unanswered request.
    pub(super) fn bases(&mut self, fetch: bool) -> bool {
        let previous = self.bases.take();
        self.drop_request(previous);
        self.bases_result = None;
        self.bases = self.queue::<ReadWorktreeBases>(&WorktreeBasesRequest { fetch });
        self.bases.is_some()
    }

    pub(super) fn take_bases(&mut self) -> Option<Result<WorktreeBases, RpcError>> {
        self.bases_result.take()
    }

    /// Asks how every checkout stands and for its pull request, in place of
    /// unanswered questions. The two are answered apart, since `gh` is slow.
    pub(super) fn reports(&mut self, request: &WorktreePullRequestsRequest) -> bool {
        for previous in [self.summaries.take(), self.worktree_pulls.take()] {
            self.drop_request(previous);
        }
        self.summaries = self.queue::<WorktreeSummaries>(&());
        self.worktree_pulls = self.queue::<WorktreePullRequests>(request);
        self.summaries.is_some() && self.worktree_pulls.is_some()
    }

    pub(super) fn take_summaries(&mut self) -> Option<WorktreeReports> {
        self.summaries_result.take()
    }

    pub(super) fn take_worktree_pulls(&mut self) -> Option<WorktreePullRequestReport> {
        self.worktree_pulls_result.take()
    }

    /// Whether an answer about the bases is still to come or to be taken. A
    /// disconnect takes the request with it.
    pub(super) fn bases_requested(&self) -> bool {
        self.bases.is_some() || self.bases_result.is_some()
    }

    /// Asks about the sign-in. Starting or cancelling replaces an
    /// unanswered question about its state.
    pub(super) fn login(&mut self, operation: GitHubLoginOperation) -> bool {
        if operation == GitHubLoginOperation::State && self.login.is_some() {
            return true;
        }
        let previous = self.login.take();
        self.drop_request(previous);
        self.login_result = None;
        self.login = self.queue::<Login>(&GitHubLoginRequest { operation });
        self.login.is_some()
    }

    /// Asks for the host's GitHub account. A question that is already open
    /// is replaced: what it saw may be old.
    pub(super) fn connection(&mut self) -> bool {
        let previous = self.connection.take();
        self.drop_request(previous);
        self.connection_result = None;
        self.connection = self.queue::<Connection>(&());
        self.connection.is_some()
    }

    /// Whether the account was asked for and its answer not taken yet.
    pub(super) fn connection_requested(&self) -> bool {
        self.connection.is_some() || self.connection_result.is_some()
    }

    pub(super) fn take_connection(&mut self) -> Option<Result<GitHubConnection, RpcErrorCode>> {
        self.connection_result.take()
    }

    pub(super) fn take_list(&mut self) -> Option<Result<PullRequestsResult, RpcErrorCode>> {
        self.list_result.take()
    }

    pub(super) fn take_login(&mut self) -> Option<Result<GitHubLoginState, RpcErrorCode>> {
        self.login_result.take()
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.pop() {
            return Some(Message::Cancel { id });
        }
        (!self.queued.is_empty()).then(|| self.queued.remove(0).1)
    }

    /// Disconnect: drop answers that would describe a previous runtime.
    pub(super) fn cancel(&mut self) {
        for id in [
            self.list.take(),
            self.remotes.take(),
            self.bases.take(),
            self.summaries.take(),
            self.worktree_pulls.take(),
            self.connection.take(),
            self.login.take(),
        ] {
            self.drop_request(id);
        }
        self.list_result = None;
        self.remotes_result = None;
        self.bases_result = None;
        self.summaries_result = None;
        self.worktree_pulls_result = None;
        self.connection_result = None;
        self.login_result = None;
    }

    pub(super) fn expire(&mut self, id: u64) {
        self.receive(
            id,
            Reply::Error(cate_protocol::RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: String::new(),
            }),
        );
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if self.list == Some(id) {
            self.list = None;
            self.list_result = Some(decode::<PullRequests>(reply));
        } else if self.remotes == Some(id) {
            self.remotes = None;
            self.remotes_result = Some(decode::<Remotes>(reply));
        } else if self.bases == Some(id) {
            self.bases = None;
            self.bases_result = Some(match reply {
                Reply::Ok(value) => ReadWorktreeBases::decode_output(value).map_err(|_| RpcError {
                    code: RpcErrorCode::Internal,
                    message: String::new(),
                }),
                Reply::Error(error) => Err(error),
            });
        } else if self.summaries == Some(id) {
            // A view that gets no answer shows none.
            self.summaries = None;
            self.summaries_result = decode::<WorktreeSummaries>(reply).ok();
        } else if self.worktree_pulls == Some(id) {
            self.worktree_pulls = None;
            self.worktree_pulls_result = decode::<WorktreePullRequests>(reply).ok();
        } else if self.connection == Some(id) {
            self.connection = None;
            self.connection_result = Some(decode::<Connection>(reply));
        } else if self.login == Some(id) {
            self.login = None;
            self.login_result = Some(decode::<Login>(reply));
        }
    }
}

fn decode<M: RpcMethod>(reply: Reply) -> Result<M::Output, RpcErrorCode> {
    match reply {
        Reply::Ok(value) => M::decode_output(value).map_err(|_| RpcErrorCode::Internal),
        Reply::Error(error) => Err(error.code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(message: Option<Message>) -> u64 {
        match message {
            Some(Message::Request { id, .. }) => id,
            other => panic!("expected a request: {other:?}"),
        }
    }

    fn state(code: &str) -> GitHubLoginState {
        GitHubLoginState {
            code: Some(code.into()),
            ..GitHubLoginState::default()
        }
    }

    #[test]
    fn one_list_request_answers_everyone_who_asks_meanwhile() {
        let mut requests = GitHubRequests::default();
        assert!(requests.list(false) && requests.list(true));
        let sent = id(requests.take_request());
        assert!(requests.take_request().is_none());
        requests.expire(sent);
        assert_eq!(
            requests.take_list(),
            Some(Err(RpcErrorCode::DeadlineExceeded))
        );
        assert_eq!(requests.take_list(), None);
    }

    #[test]
    fn a_disconnect_takes_the_question_about_the_bases_with_it() {
        let mut requests = GitHubRequests::default();
        assert!(!requests.bases_requested());
        assert!(requests.bases(false));
        let first = id(requests.take_request());
        assert!(requests.bases_requested());
        requests.cancel();
        assert!(!requests.bases_requested());
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: first }));

        // An answer nobody took yet describes the previous runtime too.
        assert!(requests.bases(true));
        let second = id(requests.take_request());
        requests.expire(second);
        assert!(requests.bases_requested());
        requests.cancel();
        assert!(!requests.bases_requested());
        assert_eq!(requests.take_bases(), None);
    }

    #[test]
    fn newer_questions_about_the_worktrees_replace_the_older_ones() {
        let mut requests = GitHubRequests::default();
        let ask = WorktreePullRequestsRequest::default();
        assert!(requests.reports(&ask));
        let (summaries, pulls) = (id(requests.take_request()), id(requests.take_request()));
        let plain = WorktreeReports {
            repository_present: false,
            checkouts: Vec::new(),
        };
        requests.receive(summaries, WorktreeSummaries::reply(&plain).unwrap());
        assert_eq!(requests.take_summaries(), Some(plain));
        // `gh` has not answered yet.
        assert_eq!(requests.take_worktree_pulls(), None);
        assert!(requests.reports(&ask));
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: pulls }));
        requests.receive(
            pulls,
            WorktreePullRequests::reply(&WorktreePullRequestReport::default()).unwrap(),
        );
        assert_eq!(requests.take_worktree_pulls(), None);
        requests.cancel();
        assert!(requests.summaries.is_none() && requests.worktree_pulls.is_none());
    }

    #[test]
    fn a_newer_question_about_the_account_replaces_the_older_one() {
        let mut requests = GitHubRequests::default();
        let account = |name: &str| GitHubConnection {
            status: cate_protocol::github_rpc::GitHubConnectionStatus::Connected,
            account: Some(name.into()),
            version: None,
            message: None,
        };
        assert!(requests.connection());
        let old = id(requests.take_request());
        assert!(requests.connection());
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: old }));
        let new = id(requests.take_request());
        requests.receive(old, Connection::reply(&account("old")).unwrap());
        assert_eq!(requests.take_connection(), None);
        assert!(requests.connection_requested());
        requests.receive(new, Connection::reply(&account("new")).unwrap());
        assert_eq!(requests.take_connection(), Some(Ok(account("new"))));
        assert!(!requests.connection_requested());
        assert!(requests.connection());
        requests.cancel();
        assert!(!requests.connection_requested());
    }

    #[test]
    fn starting_a_sign_in_drops_the_answer_to_an_older_question() {
        let mut requests = GitHubRequests::default();
        assert!(requests.login(GitHubLoginOperation::State));
        let old = id(requests.take_request());
        assert!(requests.login(GitHubLoginOperation::Start));
        assert!(
            matches!(requests.take_request(), Some(Message::Cancel { id }) if id == old),
            "the older question was not withdrawn"
        );
        let start = id(requests.take_request());
        requests.receive(old, Login::reply(&state("OLD")).unwrap());
        assert_eq!(requests.take_login(), None);
        requests.receive(start, Login::reply(&state("NEW")).unwrap());
        assert_eq!(requests.take_login(), Some(Ok(state("NEW"))));
    }
}
