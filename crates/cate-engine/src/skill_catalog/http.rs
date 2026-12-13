use reqwest::{Client, Response, StatusCode, Url};
use std::time::{Duration, SystemTime};

const NETWORK_DEADLINE: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub(crate) enum DownloadError {
    Unavailable,
    Status(StatusCode),
    RateLimited(Duration),
    TooLarge,
}

pub(crate) fn client() -> Result<Client, DownloadError> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(NETWORK_DEADLINE)
        .http1_only()
        .user_agent("Cate-skills")
        .build()
        .map_err(|_| DownloadError::Unavailable)
}

pub(super) fn github_repo_url(repo: &str) -> Option<Url> {
    let (owner, repository) = repo.split_once('/')?;
    let mut url = Url::parse("https://api.github.com/repos/").ok()?;
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend([owner, repository]);
    Some(url)
}

pub(super) async fn github_get(url: Url, accept: &str) -> Result<Response, DownloadError> {
    client()?
        .get(url)
        .header(reqwest::header::ACCEPT, accept)
        .header("X-GitHub-Api-Version", "2026-03-10")
        .send()
        .await
        .map_err(|_| DownloadError::Unavailable)
}

pub(crate) async fn read_body(
    mut response: Response,
    limit: usize,
) -> Result<Vec<u8>, DownloadError> {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (response
                .headers()
                .get("x-ratelimit-remaining")
                .is_some_and(|value| value == "0")
                || response
                    .headers()
                    .contains_key(reqwest::header::RETRY_AFTER)))
    {
        return Err(DownloadError::RateLimited(retry_delay(&response)));
    }
    if status != StatusCode::OK {
        return Err(DownloadError::Status(status));
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(DownloadError::TooLarge);
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| DownloadError::Unavailable)?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(DownloadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn retry_delay(response: &Response) -> Duration {
    let seconds = |name: &str| {
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()?
            .parse::<u64>()
            .ok()
    };
    let delay = seconds("retry-after").or_else(|| {
        let reset = seconds("x-ratelimit-reset")?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_secs();
        Some(reset.saturating_sub(now))
    });
    Duration::from_secs(delay.unwrap_or(60).clamp(1, 3600))
}
