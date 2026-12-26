use reqwest::{Client, Response, StatusCode};
use std::time::Duration;

const NETWORK_DEADLINE: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub(crate) enum DownloadError {
    Unavailable,
    Status(StatusCode),
    RateLimited,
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
        return Err(DownloadError::RateLimited);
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
