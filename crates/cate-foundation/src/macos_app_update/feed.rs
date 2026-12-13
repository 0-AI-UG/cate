use super::native::{bounded_read, mach_o, regular};
use super::{
    INSTALLED, Installation, Pins, Placement, Result, STAGED, UpToDate, fetch as transfer, stage,
};
use crate::{
    EngineArchiveStage, EngineReleaseChannel, open_archive_directory, prepare_private_directory,
    verify_signature,
};
use rustix::{
    fs::{AtFlags, RenameFlags, renameat_with, statat},
    io::Errno,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
};

const DOMAIN: &[u8] = b"cate-desktop-app-feed-v1\0";
const MAX_MANIFEST_BYTES: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    format: u32,
    channel: EngineReleaseChannel,
    target: String,
    pub(super) pins: Pins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) versions: Option<AppVersions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) archive: Option<stage::Archive>,
}

/// An app feed whose signature, release channel and native target were verified.
#[derive(Serialize)]
#[serde(transparent)]
pub struct VerifiedFeed(pub(super) Manifest);

impl VerifiedFeed {
    /// The product version the update installs, when the feed binds versions.
    pub fn candidate_version(&self) -> Option<&str> {
        self.0
            .versions
            .as_ref()
            .map(|versions| versions.candidate.as_str())
    }
}

/// Explicit download inputs. The installed application and its tool supply
/// their own channel, trust key and transfer executable.
pub struct FeedSource<'a> {
    pub channel: EngineReleaseChannel,
    pub manifest_url: &'a str,
    pub signature_url: &'a str,
    pub key: &'a Path,
    pub curl: &'a Path,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppVersions {
    pub(super) previous: String,
    pub(super) candidate: String,
}

impl AppVersions {
    fn increasing(&self) -> bool {
        read_semver(&self.previous)
            .zip(read_semver(&self.candidate))
            .is_some_and(|(previous, candidate)| candidate.cmp_precedence(&previous).is_gt())
    }

    pub(super) fn verify(&self, root: &Path, placement: Placement) -> Result {
        let (previous, candidate) = match placement {
            Placement::Previous => (INSTALLED, STAGED),
            Placement::Candidate => (STAGED, INSTALLED),
        };
        verify_version(&root.join(previous), &self.previous)?;
        verify_version(&root.join(candidate), &self.candidate)
    }
}

fn read_semver(value: &str) -> Option<Version> {
    (value.len() <= 128)
        .then(|| Version::parse(value).ok())
        .flatten()
}

fn bundle_version(bundle: &Path) -> Result<String> {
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

/// Refuse, as [`UpToDate`], a feed whose candidate version does not advance
/// the installed app. Feeds without versions are checked by their pins.
pub(super) fn check_newer(installation: &Installation, manifest: &Manifest) -> Result {
    let Some(versions) = &manifest.versions else {
        return Ok(());
    };
    let installed = bundle_version(&installation.path.join(INSTALLED))?;
    if read_semver(&versions.candidate)
        .zip(read_semver(&installed))
        .is_some_and(|(candidate, installed)| candidate.cmp_precedence(&installed).is_le())
    {
        return Err(Box::new(UpToDate(
            "the installed desktop app is already the newest release",
        )));
    }
    Ok(())
}

pub(super) fn verify_version(bundle: &Path, expected: &str) -> Result {
    if bundle_version(bundle)? != expected {
        return Err("signed desktop app version does not match the feed".into());
    }
    Ok(())
}

pub fn prepare(
    root: &Path,
    channel: EngineReleaseChannel,
    pins: Pins,
    archive: Option<(&str, &Path)>,
) -> Result<String> {
    let installation = Installation::open(root)?;
    for name in [INSTALLED, STAGED] {
        verify_target(&installation.path.join(name))?;
    }
    let pending = installation.inspect_pending(pins)?;
    let versions = AppVersions {
        previous: bundle_version(&installation.path.join(INSTALLED))?,
        candidate: bundle_version(&installation.path.join(STAGED))?,
    };
    if !versions.increasing() {
        return Err("signed desktop app update must advance product version".into());
    }
    let archive = archive
        .map(|(url, file)| stage::prepare(&installation, url, file, &pending.pins.candidate))
        .transpose()?;
    installation.verify(&pending, Placement::Previous, true)?;
    let manifest = Manifest {
        format: 2,
        channel,
        target: target().to_owned(),
        pins: pending.pins,
        versions: Some(versions),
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

pub async fn fetch(source: &FeedSource<'_>, output: &Path) -> Result<VerifiedFeed> {
    fetch_records(source, output, |_| Ok(None)).await
}

/// Publish discovery records only if the signed transition can stage on this
/// installation. A stale response must leave the discovery slot available.
pub async fn fetch_for_staging(
    root: &Path,
    source: &FeedSource<'_>,
    output: &Path,
) -> Result<VerifiedFeed> {
    fetch_records(source, output, |feed| {
        let installation = Installation::open(root)?;
        stage::check_online(&installation, &feed.0)?;
        stage::verify_installed(&installation, &feed.0)?;
        Ok(Some(installation))
    })
    .await
}

async fn fetch_records(
    source: &FeedSource<'_>,
    output: &Path,
    check: impl FnOnce(&VerifiedFeed) -> Result<Option<Installation>>,
) -> Result<VerifiedFeed> {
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
    let name = output
        .file_name()
        .ok_or("missing app feed output directory name")?;
    let parent_path = output.parent().ok_or("missing app feed output parent")?;
    let parent = open_archive_directory(parent_path).map_err(|error| error.to_string())?;
    if parent_path.canonicalize()? != parent_path {
        return Err("app feed output parent must be an absolute canonical path".into());
    }
    match statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Err("app feed output already exists".into()),
        Err(Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    let bytes = transfer::metadata(curl, manifest_url, MAX_MANIFEST_BYTES).await?;
    let signature = transfer::metadata(curl, signature_url, 64).await?;
    let manifest = verify(&bytes, &signature, &key, channel)?;
    let stage = EngineArchiveStage::new(parent_path).map_err(|error| error.to_string())?;
    let directory = open_archive_directory(stage.directory()).map_err(|error| error.to_string())?;
    let records = stage.directory().join("records");
    prepare_private_directory(&records)?;
    for (name, bytes) in [("feed.json", &bytes), ("feed.sig", &signature)] {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(records.join(name))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    File::open(records)?.sync_all()?;
    // Leave a cancellation point before the atomic publication.
    tokio::task::yield_now().await;
    let retained = parent.metadata()?;
    let current = open_archive_directory(parent_path)
        .map_err(|error| error.to_string())?
        .metadata()?;
    if (current.dev(), current.ino()) != (retained.dev(), retained.ino()) {
        return Err("app feed output parent moved before publication".into());
    }
    // Keep the checked installation locked through the write-once publication.
    let _installation = check(&manifest)?;
    renameat_with(&directory, "records", &parent, name, RenameFlags::NOREPLACE)?;
    parent.sync_all().map_err(|error| {
        std::io::Error::other(format!(
            "app feed publication durability is unknown: {error}"
        ))
    })?;
    Ok(manifest)
}

pub async fn discover_and_stage(root: &Path, source: &FeedSource<'_>, records: &Path) -> Result {
    let manifest = fetch_for_staging(root, source, records).await?;
    stage_online(root, manifest, source.curl)
        .await
        .map(|_| ())
        .map_err(|error| {
            format!(
                "staging failed after saving the verified app feed at {}: {error}",
                records.display()
            )
            .into()
        })
}

/// Stage an online update and retain its exact verified feed for activation.
pub async fn stage_online(
    root: &Path,
    manifest: VerifiedFeed,
    curl: &Path,
) -> Result<VerifiedFeed> {
    restage_online(root, &manifest, curl).await?;
    Ok(manifest)
}

/// Stage or revalidate an exact online feed without consuming its receipt.
pub async fn restage_online(root: &Path, manifest: &VerifiedFeed, curl: &Path) -> Result {
    stage::stage_verified(root, manifest, curl, true).await
}

fn verify(
    bytes: &[u8],
    signature: &[u8],
    key: &[u8],
    channel: EngineReleaseChannel,
) -> Result<VerifiedFeed> {
    verify_signature(key, &signing_message(bytes), signature)?;
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    if !matches!(
        (manifest.format, &manifest.versions),
        (1, None) | (2, Some(_))
    ) || !manifest.pins.valid()
        || manifest
            .archive
            .as_ref()
            .is_some_and(|archive| !archive.valid())
    {
        return Err("invalid desktop app feed manifest".into());
    }
    if manifest
        .versions
        .as_ref()
        .is_some_and(|versions| !versions.increasing())
    {
        return Err("signed desktop app update must advance product version".into());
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

fn target() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64-apple-darwin"
    } else {
        "x86_64-apple-darwin"
    }
}

pub fn signing_message(bytes: &[u8]) -> Vec<u8> {
    [DOMAIN, bytes].concat()
}
