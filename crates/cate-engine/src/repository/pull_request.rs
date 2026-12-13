use super::{MAX_GIT_METADATA_BYTES, RepositoryRead, error, unverifiable};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{RpcError, RpcErrorCode};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

mod credential;
pub(crate) use credential::{GIT_AUTH_WRAPPER, GitHubCredential};

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitHubOrigin(String);

impl GitHubOrigin {
    fn parse_name(value: &str) -> Option<Self> {
        let (owner, repository) = value.split_once('/')?;
        let valid_component = |part: &str| {
            (1..=100).contains(&part.len())
                && !matches!(part, "." | "..")
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        };
        (valid_component(owner) && valid_component(repository))
            .then(|| Self(value.to_ascii_lowercase()))
    }

    fn parse_remote(value: &str) -> Option<Self> {
        let remote = [
            "https://github.com/",
            "ssh://git@github.com/",
            "git@github.com:",
        ]
        .into_iter()
        .find_map(|prefix| value.strip_prefix(prefix))?;
        Self::parse_name(remote.strip_suffix(".git").unwrap_or(remote))
    }

    fn endpoint(&self, number: u32) -> Url {
        // Both path components already consist of unreserved ASCII characters.
        Url::parse(&format!(
            "https://api.github.com/repos/{}/pulls/{number}",
            self.0
        ))
        .expect("validated GitHub repository")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VerifiedPullRequest {
    repository: String,
    number: u32,
    head: String,
}

impl VerifiedPullRequest {
    pub(super) fn git_remote(&self) -> String {
        format!("https://github.com/{}.git", self.repository)
    }
    pub(super) fn number(&self) -> u32 {
        self.number
    }

    pub(super) fn head(&self) -> &str {
        &self.head
    }

    pub(super) fn valid_for_commit(&self, commit: &str) -> bool {
        self.number != 0
            && self.head == commit
            && head_id(&self.head).is_some()
            && GitHubOrigin::parse_name(&self.repository)
                .is_some_and(|name| name.0 == self.repository)
    }

    pub(super) fn verify_origin(&self, source: &RepositoryRead<'_>) -> Result<(), RpcError> {
        if origin(source)?.0 != self.repository {
            return Err(origin_mismatch());
        }
        Ok(())
    }
}

pub(super) fn origin(source: &RepositoryRead<'_>) -> Result<GitHubOrigin, RpcError> {
    let directory = ConfinedDirectory::open(&source.layout.common).map_err(|_| unverifiable())?;
    let bytes = directory
        .read_unaliased(Path::new("config"), MAX_GIT_METADATA_BYTES as usize)
        .map_err(|_| unverifiable())?;
    let config = gix::config::File::from_bytes_no_includes(
        &bytes,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(|_| unverifiable())?;
    let values = config
        .raw_values("remote.origin.url")
        .map_err(|_| origin_mismatch())?;
    let [value] = values.as_slice() else {
        return Err(origin_mismatch());
    };
    let origin = std::str::from_utf8(value.as_ref())
        .ok()
        .and_then(GitHubOrigin::parse_remote)
        .ok_or_else(origin_mismatch)?;
    source.verify()?;
    Ok(origin)
}

pub(crate) fn workspace_origin(root: &Path) -> Result<GitHubOrigin, RpcError> {
    let source = RepositoryRead::open(root)?.ok_or_else(origin_mismatch)?;
    origin(&source)
}

pub(crate) async fn verify(
    origin: GitHubOrigin,
    repository: &str,
    number: u32,
    expected_head: &str,
    credential: Option<&GitHubCredential>,
) -> Result<VerifiedPullRequest, RpcError> {
    let expected = expected_request(&origin, repository, number, expected_head)?;
    let body = response_bytes(&origin, number, credential).await?;
    verify_response(&origin, number, expected, &body)
}

pub(crate) async fn inspect(
    origin: GitHubOrigin,
    request: cate_protocol::repository_rpc::InspectPullRequestRequest,
    credential: Option<&GitHubCredential>,
) -> Result<cate_protocol::repository_rpc::PullRequestHead, RpcError> {
    validate_selection(&origin, &request.repository, request.number)?;
    let body = response_bytes(&origin, request.number, credential).await?;
    let head = response_head(&origin, request.number, &body)?;
    Ok(cate_protocol::repository_rpc::PullRequestHead {
        repository: origin.0,
        number: request.number,
        head: head.to_string(),
    })
}

async fn response_bytes(
    origin: &GitHubOrigin,
    number: u32,
    credential: Option<&GitHubCredential>,
) -> Result<Vec<u8>, RpcError> {
    let client = github_client_builder().build().map_err(|_| unavailable())?;
    response_from_client(&client, origin, number, credential).await
}

fn github_client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .http1_only()
        .user_agent("Cate-repository")
}

async fn response_from_client(
    client: &Client,
    origin: &GitHubOrigin,
    number: u32,
    credential: Option<&GitHubCredential>,
) -> Result<Vec<u8>, RpcError> {
    let mut response = github_request(client, origin, number, credential)
        .send()
        .await
        .map_err(|_| unavailable())?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NOT_FOUND => {
            return Err(error(
                RpcErrorCode::Gone,
                "GitHub pull request was not found or is unavailable to this credential",
            ));
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            if credential.is_some_and(|credential| credential.applies_to(origin)) =>
        {
            return Err(error(
                RpcErrorCode::Unauthorized,
                "GitHub did not authorize access to this pull request",
            ));
        }
        _ => return Err(unavailable()),
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn github_request(
    client: &Client,
    origin: &GitHubOrigin,
    number: u32,
    credential: Option<&GitHubCredential>,
) -> reqwest::RequestBuilder {
    let mut request = client
        .get(origin.endpoint(number))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2026-03-10");
    if let Some(header) = credential.and_then(|credential| credential.api_authorization(origin)) {
        request = request.header(reqwest::header::AUTHORIZATION, header);
    }
    request
}

fn expected_request(
    origin: &GitHubOrigin,
    repository: &str,
    number: u32,
    expected_head: &str,
) -> Result<gix::ObjectId, RpcError> {
    validate_selection(origin, repository, number)?;
    head_id(expected_head).ok_or_else(|| {
        error(
            RpcErrorCode::InvalidRequest,
            "Expected a pull request number and full GitHub head commit",
        )
    })
}

fn validate_selection(
    origin: &GitHubOrigin,
    repository: &str,
    number: u32,
) -> Result<(), RpcError> {
    if GitHubOrigin::parse_name(repository).as_ref() != Some(origin) {
        return Err(origin_mismatch());
    }
    if number == 0 {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "Expected a positive pull request number",
        ));
    }
    Ok(())
}

fn head_id(value: &str) -> Option<gix::ObjectId> {
    (value.len() == 40)
        .then(|| gix::ObjectId::from_hex(value.as_bytes()).ok())
        .flatten()
}

fn verify_response(
    origin: &GitHubOrigin,
    number: u32,
    expected: gix::ObjectId,
    bytes: &[u8],
) -> Result<VerifiedPullRequest, RpcError> {
    if response_head(origin, number, bytes)? != expected {
        return Err(changed());
    }
    Ok(VerifiedPullRequest {
        repository: origin.0.clone(),
        number,
        head: expected.to_string(),
    })
}

fn response_head(
    origin: &GitHubOrigin,
    number: u32,
    bytes: &[u8],
) -> Result<gix::ObjectId, RpcError> {
    // Unknown response fields are immaterial to the checkout receipt.
    #[derive(Deserialize)]
    struct Response {
        number: u32,
        base: Base,
        head: Head,
    }
    #[derive(Deserialize)]
    struct Base {
        repo: Repository,
    }
    #[derive(Deserialize)]
    struct Repository {
        full_name: String,
    }
    #[derive(Deserialize)]
    struct Head {
        sha: String,
    }
    let response: Response = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    if response.number != number
        || GitHubOrigin::parse_name(&response.base.repo.full_name).as_ref() != Some(origin)
    {
        return Err(changed());
    }
    head_id(&response.head.sha).ok_or_else(changed)
}

fn changed() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "GitHub pull request changed or does not match the requested checkout",
    )
}

fn origin_mismatch() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Workspace origin does not identify the requested GitHub repository",
    )
}

fn unavailable() -> RpcError {
    error(
        RpcErrorCode::Gone,
        "GitHub pull request could not be verified",
    )
}

fn too_large() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "GitHub pull request response exceeds its size limit",
    )
}

#[cfg(test)]
pub(super) fn fixture_proof(repository: &str, number: u32, head: &str) -> VerifiedPullRequest {
    let origin = GitHubOrigin::parse_name(repository).unwrap();
    let expected = expected_request(&origin, repository, number, head).unwrap();
    let response = serde_json::json!({
        "number": number,
        "base": {"repo": {"full_name": repository}},
        "head": {"sha": head},
    });
    verify_response(
        &origin,
        number,
        expected,
        &serde_json::to_vec(&response).unwrap(),
    )
    .unwrap()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod phase2_github_lookup;
