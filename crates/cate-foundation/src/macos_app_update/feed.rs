use super::native::{bounded_read, mach_o, regular};
use super::{NotYetPublished, Result, fetch as transfer, stage, verified_bundle_hash};
use crate::{
    EngineArchiveStage, EngineReleaseChannel, prepare_private_directory, verify_signature,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::{Command, Stdio},
};

const DOMAIN: &[u8] = b"cate-desktop-app-feed-v2\0";
const MAX_MANIFEST_BYTES: usize = 4096;
/// The last verified feed, so a staged update is offered again without a
/// network.
const SAVED_FEED: &str = "feed.json";
const SAVED_SIGNATURE: &str = "feed.sig";

/// One release: every older installed version updates straight to it.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    format: u32,
    channel: EngineReleaseChannel,
    target: String,
    pub(super) version: String,
    /// The code directory hash of the signed app.
    pub(super) cdhash: String,
    pub(super) archive: stage::Archive,
}

/// An app feed whose signature, release channel and native target were verified.
#[derive(Serialize)]
#[serde(transparent)]
pub struct VerifiedFeed(pub(super) Manifest);

/// Explicit download inputs. The installed application and its tool supply
/// their own channel, trust key and transfer executable.
pub struct FeedSource<'a> {
    pub channel: EngineReleaseChannel,
    pub manifest_url: &'a str,
    pub signature_url: &'a str,
    pub key: &'a Path,
    pub curl: &'a Path,
}

fn read_semver(value: &str) -> Option<Version> {
    (value.len() <= 128)
        .then(|| Version::parse(value).ok())
        .flatten()
}

/// Whether `version` is `other` or later. Unreadable versions are not.
pub(super) fn at_least(version: &str, other: &str) -> bool {
    read_semver(version)
        .zip(read_semver(other))
        .is_some_and(|(version, other)| version.cmp_precedence(&other).is_ge())
}

pub(super) fn bundle_version(bundle: &Path) -> Result<String> {
    let plist = regular(&bundle.join("Contents/Info.plist"))?;
    if plist.metadata()?.len() > 16 * 1024 {
        return Err("desktop app Info.plist exceeds its size limit".into());
    }
    let output = Command::new("/usr/bin/plutil")
        .args([
            "-extract",
            "CFBundleShortVersionString",
            "raw",
            "-expect",
            "string",
            "-n",
            "-o",
            "-",
            "-",
        ])
        .env_clear()
        .stdin(Stdio::from(plist))
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("signed desktop app has no product version".into());
    }
    let version = String::from_utf8(output.stdout)?;
    if read_semver(&version).is_none() {
        return Err("signed desktop app product version is not valid SemVer".into());
    }
    Ok(version)
}

pub(super) fn verify_version(bundle: &Path, expected: &str) -> Result {
    if bundle_version(bundle)? != expected {
        return Err("signed desktop app version does not match the feed".into());
    }
    Ok(())
}

/// The feed of the release in `bundle`, whose update archive is `archive`
/// and will be downloaded from `url`.
pub fn prepare(
    bundle: &Path,
    channel: EngineReleaseChannel,
    url: &str,
    archive: &Path,
    scratch: &Path,
) -> Result<String> {
    verify_target(bundle)?;
    let cdhash = verified_bundle_hash(bundle)?;
    let version = bundle_version(bundle)?;
    let scratch = EngineArchiveStage::new(scratch).map_err(|error| error.to_string())?;
    let archive = stage::describe(scratch.directory(), url, archive, &cdhash, &version)?;
    let manifest = Manifest {
        format: 3,
        channel,
        target: target().to_owned(),
        version,
        cdhash,
        archive,
    };
    Ok(serde_json::to_string(&manifest)?)
}

pub fn load(
    manifest: &Path,
    signature: &Path,
    key: &Path,
    channel: EngineReleaseChannel,
) -> Result<VerifiedFeed> {
    let bytes = bounded_read(manifest, MAX_MANIFEST_BYTES)?;
    let signature = bounded_read(signature, 64)?;
    let key = bounded_read(key, 44)?;
    verify(&bytes, &signature, &key, channel)
}

/// The feed kept by the last successful [`fetch`], verified again.
pub fn load_saved(state: &Path, source: &FeedSource<'_>) -> Result<VerifiedFeed> {
    load(
        &state.join(SAVED_FEED),
        &state.join(SAVED_SIGNATURE),
        source.key,
        source.channel,
    )
}

/// Download and verify the published feed, and keep its exact bytes in
/// `state`.
pub async fn fetch(source: &FeedSource<'_>, state: &Path) -> Result<VerifiedFeed> {
    let FeedSource {
        channel,
        manifest_url,
        signature_url,
        key,
        curl,
    } = *source;
    let key = bounded_read(key, 44)?;
    if key.len() != 44 || !transfer::valid_url(manifest_url) || !transfer::valid_url(signature_url)
    {
        return Err("app feed requires a pinned Ed25519 key and two HTTPS URLs".into());
    }
    let bytes = transfer::metadata(curl, manifest_url, MAX_MANIFEST_BYTES).await?;
    let signature = transfer::metadata(curl, signature_url, 64).await?;
    if verify_signature(&key, &signing_message(&bytes), &signature).is_err() {
        return Err(Box::new(NotYetPublished));
    }
    let manifest = verify(&bytes, &signature, &key, channel)?;
    prepare_private_directory(state)?;
    for (name, bytes) in [(SAVED_FEED, &bytes), (SAVED_SIGNATURE, &signature)] {
        let new = state.join(format!("{name}.new"));
        match fs::remove_file(&new) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(new, state.join(name))?;
    }
    File::open(state)?.sync_all()?;
    Ok(manifest)
}

/// Fetch the feed and stage its app for the installed `app`.
pub async fn discover_and_stage(
    app: &Path,
    state: &Path,
    source: &FeedSource<'_>,
) -> Result<VerifiedFeed> {
    let manifest = fetch(source, state).await?;
    stage_online(app, state, &manifest, source.curl).await?;
    Ok(manifest)
}

/// Stage or revalidate an exact feed.
pub async fn stage_online(
    app: &Path,
    state: &Path,
    manifest: &VerifiedFeed,
    curl: &Path,
) -> Result {
    stage::stage_verified(app, state, manifest, curl).await
}

fn verify(
    bytes: &[u8],
    signature: &[u8],
    key: &[u8],
    channel: EngineReleaseChannel,
) -> Result<VerifiedFeed> {
    verify_signature(key, &signing_message(bytes), signature)?;
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    if manifest.format != 3
        || !super::valid_hash(&manifest.cdhash)
        || read_semver(&manifest.version).is_none()
        || !manifest.archive.valid()
    {
        return Err("invalid desktop app feed manifest".into());
    }
    if manifest.channel != channel || manifest.target != target() {
        return Err("desktop app feed does not match the requested channel and target".into());
    }
    Ok(VerifiedFeed(manifest))
}

pub(super) fn verify_target(bundle: &Path) -> Result {
    let executable = bundle.join("Contents/MacOS/cate-desktop");
    if mach_o(&mut regular(&executable)?)?.0 != target() {
        return Err("desktop app executable does not match the feed target".into());
    }
    Ok(())
}

/// Cate for macOS is built for Apple silicon only.
fn target() -> &'static str {
    "aarch64-apple-darwin"
}

pub fn signing_message(bytes: &[u8]) -> Vec<u8> {
    [DOMAIN, bytes].concat()
}
