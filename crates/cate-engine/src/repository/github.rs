//! GitHub through the host's `gh` login (legacy `runtime/github.ts`):
//! connection state, the account's open pull requests and device-code
//! sign-in. Cate never reads `gh`'s credentials; every request runs `gh`.

use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod,
    file_rpc::FilePath,
    github_rpc::{
        self as rpc, GitHubConnection, GitHubConnectionStatus, GitHubLoginOperation,
        GitHubLoginState, GitHubLoginStatus, PullRequestInvolvement, PullRequestItem,
        PullRequestsResult,
    },
    repository_rpc::{
        OpenPullRequest, PullRequestChecks, PullRequestState, WorktreePullRequest,
        WorktreePullRequestReport,
    },
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

#[cfg(test)]
mod tests;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// For one pull request, which a question may wait for.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024;
const LIST_LIFETIME: Duration = Duration::from_secs(60);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Pull requests looked up at the same time.
const PARALLEL_LOOKUPS: usize = 8;
const MAX_LOGIN_OUTPUT: usize = 4096;
const HOST: [&str; 2] = ["--hostname", "github.com"];

/// Nobody can answer a question of `gh` or the Git it runs.
const NO_PROMPTS: [(&str, &str); 3] = [
    ("GH_PROMPT_DISABLED", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
];

const PR_QUERY: &str = "query($authored: String!, $review: String!) {
  viewer { login }
  authored: search(query: $authored, type: ISSUE, first: 100) { pageInfo { hasNextPage } nodes { ...pr } }
  review: search(query: $review, type: ISSUE, first: 100) { pageInfo { hasNextPage } nodes { ...pr } }
}
fragment pr on PullRequest {
  id number title url updatedAt additions deletions isDraft
  repository { nameWithOwner } author { login }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
}";

/// An address the client may open in a browser.
fn web_page(address: &str) -> Option<String> {
    let address = address.trim();
    reqwest::Url::parse(address)
        .is_ok_and(|url| url.scheme() == "https")
        .then(|| address.to_owned())
}

/// GitHub as one client connection sees it.
pub(crate) struct GitHubService {
    sessions: Option<crate::TerminalSessions>,
    list: PullRequestList,
    login: GitHubLogin,
}

impl GitHubService {
    pub(crate) fn new(sessions: Option<crate::TerminalSessions>, list: PullRequestList) -> Self {
        Self {
            sessions,
            list,
            login: GitHubLogin::default(),
        }
    }

    pub(crate) fn sessions(&self) -> Option<&crate::TerminalSessions> {
        self.sessions.as_ref()
    }

    pub(crate) async fn call(&self, request: cate_transport::RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        // Reading or ending a sign-in runs nothing.
        if let rpc::Call::Login(request) = &call
            && request.operation != GitHubLoginOperation::Start
        {
            return reply::<rpc::Login>(&self.login.call(request.operation, None, &self.list));
        }
        let cli = match &self.sessions {
            Some(sessions) => match sessions.github_cli().await {
                Ok(cli) => cli,
                Err(cause) => return Reply::Error(refusal(&cause)),
            },
            None => None,
        };
        match call {
            rpc::Call::Connection(()) => reply::<rpc::Connection>(&connection(cli.as_ref()).await),
            rpc::Call::PullRequests(request) => {
                reply::<rpc::PullRequests>(&self.list.read(cli.as_ref(), request.refresh).await)
            }
            rpc::Call::Login(request) => {
                reply::<rpc::Login>(&self.login.call(request.operation, cli, &self.list))
            }
        }
    }
}

fn reply<M: RpcMethod>(output: &M::Output) -> Reply {
    M::reply(output).unwrap_or_else(|_| {
        Reply::Error(super::error(
            RpcErrorCode::Internal,
            "could not encode the GitHub response",
        ))
    })
}

fn refusal(cause: &crate::TerminalSessionError) -> cate_protocol::RpcError {
    match cause {
        crate::TerminalSessionError::Native(crate::TrustedProcessError::Untrusted) => super::error(
            RpcErrorCode::Unauthorized,
            "Trust this workspace to use GitHub CLI",
        ),
        _ => super::error(
            RpcErrorCode::ResourceExhausted,
            "GitHub CLI is not ready yet. Try again.",
        ),
    }
}

/// A check run or a commit status, as `gh` lists them together.
#[derive(Deserialize)]
struct Check {
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
}

/// Legacy `checksOf`.
fn checks(all: &[Check]) -> Option<PullRequestChecks> {
    let one = |check: &Check| {
        let given = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
        let result = given(&check.conclusion).or_else(|| given(&check.state));
        let result = result.unwrap_or_default().to_ascii_uppercase();
        let running =
            given(&check.status).is_some_and(|status| !status.eq_ignore_ascii_case("completed"));
        match result.as_str() {
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED"
            | "STARTUP_FAILURE" => PullRequestChecks::Failing,
            "PENDING" | "EXPECTED" | "" => PullRequestChecks::Pending,
            _ if running => PullRequestChecks::Pending,
            _ => PullRequestChecks::Passing,
        }
    };
    let all: Vec<_> = all.iter().map(one).collect();
    [
        PullRequestChecks::Failing,
        PullRequestChecks::Pending,
        PullRequestChecks::Passing,
    ]
    .into_iter()
    .find(|result| all.contains(result))
}

/// The `gh` to run and the whole environment it gets.
#[derive(Clone)]
pub(crate) struct GitHubCli {
    pub executable: PathBuf,
    pub environment: BTreeMap<String, String>,
}

impl GitHubCli {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .env_clear()
            .envs(&self.environment)
            .current_dir(self.environment.get("HOME").map_or("/", String::as_str))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }

    /// What `gh` printed; `None` when it failed, ran too long or printed too
    /// much.
    async fn run(&self, args: &[&str]) -> Option<String> {
        self.read(self.command(args)).await
    }

    async fn read(&self, mut command: Command) -> Option<String> {
        let mut child = command.envs(NO_PROMPTS).spawn().ok()?;
        let mut stdout = child.stdout.take()?.take(MAX_OUTPUT_BYTES + 1);
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            let mut output = Vec::new();
            stdout.read_to_end(&mut output).await.ok()?;
            let complete = output.len() as u64 <= MAX_OUTPUT_BYTES;
            (complete && child.wait().await.ok()?.success())
                .then(|| String::from_utf8(output).ok())
                .flatten()
        })
        .await
        .ok()
        .flatten()
    }

    /// What `gh` printed about a pull request, `Ok(None)` when it says that
    /// there is none, and an error when it could not find out.
    async fn view(&self, root: &Path, name: &str, fields: &str) -> Result<Option<String>, ()> {
        let mut command = self.command(&["pr", "view", name, "--json", fields]);
        command
            .current_dir(root)
            .stderr(Stdio::piped())
            .envs(NO_PROMPTS);
        let mut child = command.spawn().map_err(drop)?;
        let mut stdout = child.stdout.take().ok_or(())?.take(MAX_OUTPUT_BYTES + 1);
        let mut stderr = child.stderr.take().ok_or(())?.take(MAX_OUTPUT_BYTES + 1);
        tokio::time::timeout(LOOKUP_TIMEOUT, async {
            let (mut output, mut said) = (Vec::new(), Vec::new());
            tokio::try_join!(
                stdout.read_to_end(&mut output),
                stderr.read_to_end(&mut said)
            )
            .map_err(drop)?;
            if output.len().max(said.len()) as u64 > MAX_OUTPUT_BYTES {
                return Err(());
            }
            if child.wait().await.map_err(drop)?.success() {
                return String::from_utf8(output).map(Some).map_err(drop);
            }
            let said = String::from_utf8_lossy(&said).to_ascii_lowercase();
            let none = ["no pull requests found", "no open pull requests found"];
            let none = none.iter().any(|none| said.contains(none));
            none.then_some(None).ok_or(())
        })
        .await
        .map_err(drop)?
    }

    /// `gh` in a checkout, for a caller that waits for it on its own thread.
    pub(super) fn command_in(&self, checkout: &Path, args: &[&str]) -> std::process::Command {
        let mut command = std::process::Command::new(&self.executable);
        command
            .args(args)
            .env_clear()
            .envs(&self.environment)
            .envs(NO_PROMPTS)
            .current_dir(checkout)
            .stdin(Stdio::null())
            .process_group(0);
        command
    }

    /// The open pull requests of the repository at `root`. None when `gh`
    /// cannot list them.
    pub(super) async fn open_pull_requests(&self, root: &Path) -> Option<Vec<OpenPullRequest>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Listed {
            number: u32,
            title: String,
            head_ref_name: String,
            author: Option<Author>,
            is_cross_repository: bool,
        }
        #[derive(Deserialize)]
        struct Author {
            login: String,
        }
        let mut command = self.command(&[
            "pr",
            "list",
            "--state",
            "open",
            "--limit",
            "50",
            "--json",
            "number,title,headRefName,author,isCrossRepository",
        ]);
        command.current_dir(root);
        let listed = self.read(command).await?;
        let listed: Vec<Listed> = serde_json::from_str(&listed).ok()?;
        Some(
            listed
                .into_iter()
                .map(|listed| OpenPullRequest {
                    number: listed.number,
                    title: listed.title,
                    branch: listed.head_ref_name,
                    author: listed.author.map(|author| author.login).unwrap_or_default(),
                    fork: listed.is_cross_repository,
                })
                .collect(),
        )
    }

    /// The pull request of each checkout, named by its branch or number, and
    /// the last commit GitHub has of it.
    pub(super) async fn checkout_pull_requests(
        &self,
        root: &Path,
        checkouts: Vec<(FilePath, String)>,
    ) -> (WorktreePullRequestReport, BTreeMap<FilePath, String>) {
        let mut report = WorktreePullRequestReport::default();
        let mut heads = BTreeMap::new();
        for checkouts in checkouts.chunks(PARALLEL_LOOKUPS) {
            let mut lookups = tokio::task::JoinSet::new();
            for (path, name) in checkouts.iter().cloned() {
                let (github, root) = (self.clone(), root.to_owned());
                lookups.spawn(async move {
                    let found = github.pull_request_of(&root, path.clone(), &name).await;
                    (path, found)
                });
            }
            for (path, found) in lookups.join_all().await {
                match found {
                    Ok(Some((pull, head))) => {
                        heads.extend(head.map(|head| (path, head)));
                        report.found.push(pull);
                    }
                    Ok(None) => {}
                    Err(()) => report.unknown.push(path),
                }
            }
        }
        (report, heads)
    }

    async fn pull_request_of(
        &self,
        root: &Path,
        path: FilePath,
        name: &str,
    ) -> Result<Option<(WorktreePullRequest, Option<String>)>, ()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Viewed {
            number: u32,
            state: String,
            url: String,
            is_draft: bool,
            #[serde(default)]
            status_check_rollup: Option<Vec<Check>>,
            head_ref_oid: Option<String>,
        }
        const FIELDS: &str = "number,state,url,isDraft,statusCheckRollup,headRefOid";
        let Some(printed) = self.view(root, name, FIELDS).await? else {
            return Ok(None);
        };
        let viewed: Viewed = serde_json::from_str(&printed).map_err(drop)?;
        let pull = WorktreePullRequest {
            path,
            number: viewed.number,
            state: match viewed.state.as_str() {
                "OPEN" => PullRequestState::Open,
                "CLOSED" => PullRequestState::Closed,
                "MERGED" => PullRequestState::Merged,
                _ => return Err(()),
            },
            draft: viewed.is_draft,
            url: web_page(&viewed.url).ok_or(())?,
            checks: checks(&viewed.status_check_rollup.unwrap_or_default()),
            ahead: None,
        };
        Ok(Some((pull, viewed.head_ref_oid)))
    }

    /// The address of a pull request of the published `branch`, which `gh`
    /// creates unless there is one.
    pub(super) async fn create_pull_request(
        &self,
        checkout: &Path,
        branch: &str,
    ) -> Option<String> {
        let mut create = self.command(&["pr", "create", "--fill", "--head", branch]);
        create.current_dir(checkout);
        if let Some(printed) = self.read(create).await {
            return printed
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .and_then(web_page);
        }
        let mut view = self.command(&["pr", "view", branch, "--json", "url", "--jq", ".url"]);
        view.current_dir(checkout);
        web_page(&self.read(view).await?)
    }

    async fn version(&self) -> Option<String> {
        let output = self.run(&["--version"]).await?;
        Some(output.lines().next().unwrap_or_default().trim().to_owned())
    }

    async fn signed_in(&self) -> bool {
        self.run(&["auth", "status", HOST[0], HOST[1]])
            .await
            .is_some()
    }

    async fn account(&self) -> Option<String> {
        let output = self
            .run(&["api", HOST[0], HOST[1], "user", "--jq", ".login"])
            .await?;
        Some(output.trim().to_owned()).filter(|account| !account.is_empty())
    }
}

pub(crate) async fn connection(cli: Option<&GitHubCli>) -> GitHubConnection {
    let state = |status, version, message: &str| GitHubConnection {
        status,
        account: None,
        version,
        message: Some(message.to_owned()),
    };
    let version = match cli {
        Some(cli) => cli.version().await.map(|version| (cli, version)),
        None => None,
    };
    let Some((cli, version)) = version else {
        return state(
            GitHubConnectionStatus::MissingCli,
            None,
            "Install GitHub CLI to connect GitHub.",
        );
    };
    if !cli.signed_in().await {
        return state(
            GitHubConnectionStatus::SignedOut,
            Some(version),
            "Sign in to connect your GitHub account.",
        );
    }
    match cli.account().await {
        Some(account) => GitHubConnection {
            status: GitHubConnectionStatus::Connected,
            account: Some(account),
            version: Some(version),
            message: None,
        },
        None => state(
            GitHubConnectionStatus::Error,
            Some(version),
            "Could not verify your GitHub account. Check your connection and retry.",
        ),
    }
}

/// The last list, shared by every client of the runtime.
#[derive(Clone, Default)]
pub(crate) struct PullRequestList(Arc<tokio::sync::Mutex<Option<(Instant, PullRequestsResult)>>>);

impl PullRequestList {
    pub(crate) async fn read(&self, cli: Option<&GitHubCli>, refresh: bool) -> PullRequestsResult {
        let asked = Instant::now();
        let mut last = self.0.lock().await;
        // A list that arrived while this call waited answers it, whatever it
        // says. An older one answers only if it is recent.
        if let Some((arrived, result)) = &*last
            && (*arrived >= asked
                || !refresh
                    && matches!(result, PullRequestsResult::Ready { .. })
                    && arrived.elapsed() < LIST_LIFETIME)
        {
            return result.clone();
        }
        let result = fetch(cli).await;
        *last = Some((Instant::now(), result.clone()));
        result
    }

    async fn forget(&self) {
        *self.0.lock().await = None;
    }
}

async fn fetch(cli: Option<&GitHubCli>) -> PullRequestsResult {
    let Some(cli) = cli else {
        return missing_cli();
    };
    if cli.version().await.is_none() {
        return missing_cli();
    }
    if !cli.signed_in().await {
        return PullRequestsResult::SignedOut {
            message: "Sign in to GitHub to see your pull requests and review requests.".into(),
        };
    }
    let listed = async {
        let account = cli.account().await?;
        let query = format!("query={PR_QUERY}");
        let authored = format!("authored=is:pr is:open author:{account} sort:updated-desc");
        let review = format!("review=is:pr is:open review-requested:{account} sort:updated-desc");
        let output = cli
            .run(&[
                "api", HOST[0], HOST[1], "graphql", "-f", &query, "-f", &authored, "-f", &review,
            ])
            .await?;
        parse(&output)
    };
    listed.await.unwrap_or_else(|| PullRequestsResult::Error {
        message: "Could not load pull requests from GitHub. Check your connection and try again."
            .into(),
    })
}

fn missing_cli() -> PullRequestsResult {
    PullRequestsResult::MissingCli {
        message: "Install GitHub CLI to connect your GitHub account.".into(),
    }
}

#[derive(Deserialize)]
struct Payload {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<serde_json::Value>,
}
#[derive(Deserialize)]
struct Data {
    viewer: Login,
    authored: Search,
    review: Search,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    page_info: PageInfo,
    /// Results that are no pull requests come without fields.
    nodes: Vec<serde_json::Value>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}
#[derive(Deserialize)]
struct Login {
    login: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    id: String,
    number: u64,
    title: String,
    url: String,
    updated_at: String,
    additions: u64,
    deletions: u64,
    is_draft: bool,
    repository: Repository,
    author: Option<Login>,
    commits: Commits,
}
#[derive(Deserialize)]
struct Commits {
    nodes: Vec<CommitNode>,
}
#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}
#[derive(Deserialize)]
struct Rollup {
    state: String,
}

/// The list, or `None` when GitHub's answer is partial or malformed. A pull
/// request both searches return is listed once, as authored.
fn parse(output: &str) -> Option<PullRequestsResult> {
    let payload: Payload = serde_json::from_str(output).ok()?;
    let data = payload.data.filter(|_| payload.errors.is_empty())?;
    let truncated = data.authored.page_info.has_next_page || data.review.page_info.has_next_page;
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for (involvement, search) in [
        (PullRequestInvolvement::Authored, data.authored),
        (PullRequestInvolvement::Review, data.review),
    ] {
        for node in search.nodes {
            if node.get("id").is_none() {
                continue;
            }
            let node: Node = serde_json::from_value(node).ok()?;
            if !seen.insert(node.id.clone()) {
                continue;
            }
            items.push(PullRequestItem {
                id: node.id,
                number: node.number,
                title: node.title,
                url: node.url,
                repository: node.repository.name_with_owner,
                author: node
                    .author
                    .map_or_else(|| "Deleted account".into(), |author| author.login),
                updated_at: node.updated_at,
                additions: node.additions,
                deletions: node.deletions,
                draft: node.is_draft,
                checks: node
                    .commits
                    .nodes
                    .into_iter()
                    .next()
                    .and_then(|node| node.commit.status_check_rollup)
                    .map(|rollup| rollup.state),
                involvement,
            });
        }
    }
    Some(PullRequestsResult::Ready {
        account: data.viewer.login,
        items,
        truncated,
    })
}

/// One client connection's sign-in. Dropping it ends a running `gh`.
#[derive(Default)]
pub(crate) struct GitHubLogin(Mutex<Option<Attempt>>);

struct Attempt {
    state: Arc<Mutex<GitHubLoginState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl GitHubLogin {
    pub(crate) fn call(
        &self,
        operation: GitHubLoginOperation,
        cli: Option<GitHubCli>,
        list: &PullRequestList,
    ) -> GitHubLoginState {
        let mut attempt = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let current = attempt.as_ref().map(|attempt| read(&attempt.state));
        match operation {
            GitHubLoginOperation::State => current.unwrap_or_default(),
            GitHubLoginOperation::Cancel => {
                *attempt = None;
                GitHubLoginState::default()
            }
            GitHubLoginOperation::Start => {
                if let Some(current) =
                    current.filter(|state| state.status == GitHubLoginStatus::Pending)
                {
                    return current;
                }
                let state = Arc::new(Mutex::new(GitHubLoginState {
                    status: GitHubLoginStatus::Pending,
                    ..GitHubLoginState::default()
                }));
                let started = read(&state);
                *attempt = Some(Attempt {
                    task: tokio::spawn(sign_in(cli, Arc::clone(&state), list.clone())),
                    state,
                });
                started
            }
        }
    }
}

fn read(state: &Mutex<GitHubLoginState>) -> GitHubLoginState {
    state.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

async fn sign_in(
    cli: Option<GitHubCli>,
    state: Arc<Mutex<GitHubLoginState>>,
    list: PullRequestList,
) {
    let set = |next| *state.lock().unwrap_or_else(PoisonError::into_inner) = next;
    let failed = |message: &str| GitHubLoginState {
        status: GitHubLoginStatus::Error,
        code: None,
        message: Some(message.into()),
    };
    let child = cli.and_then(|cli| {
        cli.command(&["auth", "login", HOST[0], HOST[1], "--web"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()
    });
    let Some(mut child) = child else {
        set(failed(
            "Could not start GitHub CLI. Install gh and try again.",
        ));
        return;
    };
    let finished = tokio::time::timeout(
        LOGIN_TIMEOUT,
        follow(&mut child, |code| {
            set(GitHubLoginState {
                status: GitHubLoginStatus::Pending,
                code: Some(code),
                message: None,
            });
        }),
    )
    .await
    .unwrap_or(false);
    // The account may have changed, so the next list is a new one.
    list.forget().await;
    set(if finished {
        GitHubLoginState {
            status: GitHubLoginStatus::Complete,
            ..GitHubLoginState::default()
        }
    } else {
        failed("GitHub sign-in did not complete. Try again.")
    });
}

/// Reports the one-time code, then presses Enter once so `gh` opens GitHub.
/// Returns whether `gh` signed in.
async fn follow(child: &mut Child, mut report: impl FnMut(String)) -> bool {
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return false;
    };
    let mut output = Vec::new();
    let (mut from_stdout, mut from_stderr) = ([0; 1024], [0; 1024]);
    let (mut stdout_open, mut stderr_open, mut reported) = (true, true, false);
    while stdout_open || stderr_open {
        let arrived = tokio::select! {
            read = stdout.read(&mut from_stdout), if stdout_open => {
                let read = read.unwrap_or(0);
                stdout_open = read > 0;
                &from_stdout[..read]
            }
            read = stderr.read(&mut from_stderr), if stderr_open => {
                let read = read.unwrap_or(0);
                stderr_open = read > 0;
                &from_stderr[..read]
            }
        };
        output.extend_from_slice(arrived);
        // The code fits in the last few KiB, however much `gh` prints.
        output.drain(..output.len().saturating_sub(MAX_LOGIN_OUTPUT));
        if !reported && let Some(code) = one_time_code(&String::from_utf8_lossy(&output)) {
            reported = true;
            report(code);
            // `gh` may exit before it reads Enter.
            let _ = stdin.write_all(b"\n").await;
        }
    }
    child.wait().await.is_ok_and(|status| status.success())
}

fn one_time_code(output: &str) -> Option<String> {
    const LABEL: &str = "one-time code:";
    let start = output.to_ascii_lowercase().find(LABEL)? + LABEL.len();
    let code = output[start..].trim_start().get(..9)?;
    code.bytes()
        .enumerate()
        .all(|(index, byte)| {
            if index == 4 {
                byte == b'-'
            } else {
                byte.is_ascii_alphanumeric()
            }
        })
        .then(|| code.to_owned())
}
