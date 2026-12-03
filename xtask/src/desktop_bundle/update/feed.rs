use super::{OsString, Pins, Result, shared, updater};
use cate_foundation::EngineReleaseChannel;
use std::path::Path;

pub(super) use updater::signing_message;
use updater::{FeedSource, VerifiedFeed};

pub(super) fn prepare(
    root: &Path,
    channel: &OsString,
    pins: Pins,
    archive: Option<(&str, &Path)>,
) -> Result {
    let manifest = shared(updater::prepare(
        root,
        parse_channel(channel)?,
        pins,
        archive,
    ))?;
    println!("{manifest}");
    Ok(())
}

pub(super) fn load(
    manifest: &Path,
    signature: &Path,
    key: &Path,
    channel: &OsString,
) -> Result<VerifiedFeed> {
    shared(updater::load(
        manifest,
        signature,
        key,
        parse_channel(channel)?,
    ))
}

pub(super) async fn fetch(
    channel: &OsString,
    manifest_url: &str,
    signature_url: &str,
    key: &Path,
    output: &Path,
    curl: &Path,
) -> Result<VerifiedFeed> {
    let source = FeedSource {
        channel: parse_channel(channel)?,
        manifest_url,
        signature_url,
        key,
        curl,
    };
    shared(updater::fetch(&source, output).await)
}

pub(super) async fn discover_and_stage(
    root: &Path,
    channel: &OsString,
    manifest_url: &str,
    signature_url: &str,
    key: &Path,
    records: &Path,
    curl: &Path,
) -> Result {
    let source = FeedSource {
        channel: parse_channel(channel)?,
        manifest_url,
        signature_url,
        key,
        curl,
    };
    shared(updater::discover_and_stage(root, &source, records).await)?;
    super::stage::staged();
    Ok(())
}

fn parse_channel(channel: &OsString) -> Result<EngineReleaseChannel> {
    match channel.to_str() {
        Some("development") => Ok(EngineReleaseChannel::Development),
        Some("beta") => Ok(EngineReleaseChannel::Beta),
        Some("stable") => Ok(EngineReleaseChannel::Stable),
        _ => Err("expected a desktop app release channel".into()),
    }
}
