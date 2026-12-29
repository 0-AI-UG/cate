use super::Result;
use std::{path::Path, process::Stdio};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

pub(super) fn valid_url(url: &str) -> bool {
    url.len() <= 2048
        && !url.chars().any(|character| {
            character.is_whitespace() || character.is_control() || matches!(character, '\\' | '#')
        })
        && url.strip_prefix("https://").is_some_and(|rest| {
            let authority = rest.split(['/', '?']).next().unwrap_or_default();
            !authority.is_empty() && !authority.contains('@')
        })
}

pub(super) fn start(curl: &Path, url: &str, limit: u64, seconds: u16) -> Result<Child> {
    if !valid_url(url) {
        return Err("desktop update requires a valid HTTPS URL".into());
    }
    Ok(Command::new(curl)
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--location",
            "--max-redirs",
            "5",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--globoff",
            "--disallow-username-in-url",
            "--max-time",
            &seconds.to_string(),
            "--connect-timeout",
            "10",
            // A transfer that stops moving ends long before its deadline.
            "--speed-limit",
            "1024",
            "--speed-time",
            "60",
            "--max-filesize",
            &limit.to_string(),
            "--url",
            url,
        ])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?)
}

pub(super) async fn metadata(curl: &Path, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut child = start(curl, url, limit as u64, 30)?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped desktop update metadata")
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await;
    if read.is_err() || bytes.len() > limit {
        let _ = child.start_kill();
        child.wait().await?;
        read?;
        return Err("desktop update metadata exceeds its size limit".into());
    }
    if !child.wait().await?.success() {
        return Err("desktop update metadata transfer failed".into());
    }
    Ok(bytes)
}
