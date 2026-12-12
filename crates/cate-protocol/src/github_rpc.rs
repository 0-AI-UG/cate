//! The host's GitHub account through its `gh` login (legacy
//! `contract/github.ts`): connection state, the account's open pull requests
//! and device-code sign-in.

use serde::{Deserialize, Serialize};

// The runtime gives each `gh` command 30 seconds; these cover the commands
// one request may run.
crate::rpc::methods! {
    include [];
    Connection, CONNECTION, "repository.githubConnection", () => GitHubConnection, Workspace, 95000;
    PullRequests, PULL_REQUESTS, "repository.pullRequests", PullRequestsRequest => PullRequestsResult, Workspace, 125000;
    Login, LOGIN, "repository.githubLogin", GitHubLoginRequest => GitHubLoginState, Workspace, 10000;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitHubConnectionStatus {
    Connected,
    SignedOut,
    MissingCli,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitHubConnection {
    pub status: GitHubConnectionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullRequestsRequest {
    /// Asks GitHub again instead of reusing a list under a minute old.
    pub refresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestInvolvement {
    Authored,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullRequestItem {
    pub id: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `owner/name`.
    pub repository: String,
    pub author: String,
    /// GitHub's RFC 3339 UTC time.
    pub updated_at: String,
    pub additions: u64,
    pub deletions: u64,
    pub draft: bool,
    /// GitHub's status check rollup, such as `SUCCESS`.
    pub checks: Option<String>,
    pub involvement: PullRequestInvolvement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PullRequestsResult {
    Ready {
        account: String,
        items: Vec<PullRequestItem>,
        /// A search had more results than the 100 it lists.
        truncated: bool,
    },
    MissingCli {
        message: String,
    },
    SignedOut {
        message: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitHubLoginOperation {
    Start,
    State,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitHubLoginRequest {
    pub operation: GitHubLoginOperation,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitHubLoginStatus {
    #[default]
    Idle,
    Pending,
    Complete,
    Error,
}

/// The sign-in of the connection that asks; it ends with that connection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitHubLoginState {
    pub status: GitHubLoginStatus,
    /// The one-time code to enter on GitHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
