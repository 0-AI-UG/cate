use super::native::regular;
use super::{
    INSTALLED, Installation, Journal, Placement, Result, STAGED, UpToDate, bundle_identity,
    bundle_if_exists, feed, fetch, valid_hash, verify_bundle_at,
};
use crate::{EngineArchiveStage, open_archive_directory, sha256_hex_digest, sha256_reader};
use flate2::bufread::GzDecoder;
use rustix::fs::{RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path},
    process::{Command, Stdio},
};
use tokio::io::AsyncReadExt;

const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_UNPACKED_APP_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_APP_ARCHIVE_ENTRIES: usize = 16_384;
const TAR_BLOCK: usize = 512;
const MAX_PADDING: usize = 20 * TAR_BLOCK;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    url: String,
    size: u64,
    sha256: String,
}

impl Archive {
    pub(super) fn valid(&self) -> bool {
        fetch::valid_url(&self.url)
            && (1..=MAX_ARCHIVE_BYTES).contains(&self.size)
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
}

pub(super) fn prepare(
    installation: &Installation,
    url: &str,
    source: &Path,
    candidate: &str,
) -> Result<Archive> {
    if !fetch::valid_url(url) {
        return Err("desktop app archive requires a valid HTTPS URL".into());
    }
    let stage = EngineArchiveStage::new(&installation.path).map_err(|error| error.to_string())?;
    let mut file = snapshot(stage.directory())?;
    io::copy(&mut regular(source)?.take(MAX_ARCHIVE_BYTES + 1), &mut file)?;
    file.rewind()?;
    let (size, hash) = sha256_reader(&mut file)?;
    if !(1..=MAX_ARCHIVE_BYTES).contains(&size) {
        return Err("desktop app archive size is outside the allowed range".into());
    }
    file.rewind()?;
    unpack(file, stage.directory())?;
    verify_candidate(&stage.directory().join(INSTALLED), candidate)?;
    Ok(Archive {
        url: url.to_owned(),
        size,
        sha256: sha256_hex_digest(hash),
    })
}

pub async fn stage(root: &Path, manifest: feed::VerifiedFeed, curl: &Path) -> Result {
    stage_verified(root, &manifest, curl, false).await
}

fn archive(manifest: &feed::Manifest) -> Result<&Archive> {
    manifest
        .archive
        .as_ref()
        .ok_or_else(|| "signed desktop app feed does not include an archive".into())
}

pub(super) fn check_online(
    installation: &Installation,
    manifest: &feed::Manifest,
) -> Result<Option<Journal>> {
    if manifest.versions.is_none() {
        return Err("online desktop app staging requires a version-bound feed".into());
    }
    archive(manifest)?;
    let prior = completed_journal(installation)?;
    if prior
        .as_ref()
        .is_some_and(|journal| journal.pins == manifest.pins)
    {
        return Err(Box::new(UpToDate(
            "this desktop app update has already completed",
        )));
    }
    feed::check_newer(installation, manifest)?;
    if bundle_if_exists(&installation.directory, &manifest.pins.retained_name())?.is_some() {
        return Err("this desktop app transition has an occupied retention path".into());
    }
    Ok(prior)
}

fn completed_journal(installation: &Installation) -> Result<Option<Journal>> {
    let prior = installation.store()?.load_strict()?;
    if prior
        .as_ref()
        .is_some_and(|journal| journal.completed_placement().is_none())
    {
        return Err("recover the pending desktop app update before staging another bundle".into());
    }
    Ok(prior)
}

pub(super) fn verify_installed(installation: &Installation, manifest: &feed::Manifest) -> Result {
    installation.verify_bundle(INSTALLED, &manifest.pins.previous)?;
    feed::verify_target(&installation.path.join(INSTALLED))?;
    if let Some(versions) = &manifest.versions {
        feed::verify_version(&installation.path.join(INSTALLED), &versions.previous)?;
    }
    Ok(())
}

/// Recheck the staged online update while the installed app is still running.
/// This does not download an archive, exchange bundles, or publish a journal.
pub fn verify_online_stage(root: &Path, verified: &feed::VerifiedFeed) -> Result {
    let installation = Installation::open(root)?;
    let manifest = &verified.0;
    check_online(&installation, manifest)?;
    verify_installed(&installation, manifest)?;
    verify_staged_bundle(&installation, manifest)
}

fn verify_staged_bundle(installation: &Installation, manifest: &feed::Manifest) -> Result {
    installation.verify_pair(manifest.pins.clone())?;
    feed::verify_target(&installation.path.join(STAGED))?;
    if let Some(versions) = &manifest.versions {
        feed::verify_version(&installation.path.join(STAGED), &versions.candidate)?;
    }
    Ok(())
}

pub(super) async fn stage_verified(
    root: &Path,
    manifest: &feed::VerifiedFeed,
    curl: &Path,
    online: bool,
) -> Result {
    let manifest = &manifest.0;
    let installation = Installation::open(root)?;
    let prior = if online {
        check_online(&installation, manifest)?
    } else {
        completed_journal(&installation)?
    };
    let archive = archive(manifest)?;
    let pins = &manifest.pins;
    let versions = &manifest.versions;
    let installed = installation.bundle(INSTALLED)?;
    verify_installed(&installation, manifest)?;
    let mut retire = None;
    if let Some(staged) = bundle_if_exists(&installation.directory, STAGED)? {
        if let Some((journal, placement)) = prior.as_ref().filter(|_| online).and_then(|journal| {
            let placement = journal.completed_placement()?;
            (staged == journal.inactive(placement)).then_some((journal, placement))
        }) {
            installation.verify(journal, placement, placement == Placement::Candidate)?;
            if bundle_if_exists(&installation.directory, &journal.retained_name())?.is_some() {
                return Err("the retained app destination is occupied".into());
            }
            retire = Some((journal, placement));
        } else {
            verify_staged_bundle(&installation, manifest)?;
            return installation.sync();
        }
    }

    let stage = EngineArchiveStage::new(&installation.path).map_err(|error| error.to_string())?;
    let directory = open_archive_directory(stage.directory()).map_err(|error| error.to_string())?;
    let mut file = snapshot(stage.directory())?;
    download(curl, archive, &mut file).await?;
    file.rewind()?;
    let (size, digest) = sha256_reader(&mut file)?;
    if size != archive.size || sha256_hex_digest(digest) != archive.sha256 {
        return Err("downloaded desktop app archive does not match its signed digest".into());
    }
    file.rewind()?;
    unpack(file, stage.directory())?;
    let candidate = bundle_identity(&directory, INSTALLED)?;
    verify_candidate(&stage.directory().join(INSTALLED), &pins.candidate)?;
    if let Some(versions) = versions {
        feed::verify_version(&stage.directory().join(INSTALLED), &versions.candidate)?;
    }
    // Leave a cancellation point before altering either durable app path.
    tokio::task::yield_now().await;
    installation.check_root()?;
    installation.verify_bundle(INSTALLED, &pins.previous)?;
    if installation.bundle(INSTALLED)? != installed
        || bundle_identity(&directory, INSTALLED)? != candidate
    {
        return Err("desktop app paths changed during staging".into());
    }
    if let Some((journal, placement)) = retire {
        installation.retain_inactive(journal, placement)?;
    }
    renameat_with(
        &directory,
        INSTALLED,
        &installation.directory,
        STAGED,
        RenameFlags::NOREPLACE,
    )?;
    directory.sync_all()?;
    installation.sync()?;
    if installation.bundle(STAGED)? != candidate {
        return Err("staged desktop app moved after publication".into());
    }
    Ok(())
}

fn snapshot(directory: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("desktop-app.tar.gz"))
}

fn verify_candidate(bundle: &Path, hash: &str) -> Result {
    verify_bundle_at(bundle, hash)?;
    feed::verify_target(bundle)
}

/// Read the pinned code directory hash from a signed native Cate bundle.
pub fn verified_bundle_hash(bundle: &Path) -> Result<String> {
    if !fs::symlink_metadata(bundle)?.is_dir() {
        return Err("desktop app archive input must be a bundle directory".into());
    }
    let output = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4"])
        .arg(bundle)
        .env_clear()
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("could not read the native code directory hash".into());
    }
    let description = std::str::from_utf8(&output.stderr)?;
    let hash = description
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .filter(|hash| valid_hash(hash))
        .ok_or("the desktop app does not expose a code directory hash")?;
    verify_candidate(bundle, hash)?;
    Ok(hash.to_owned())
}

/// Check a local archive with the same bounds and native app admission as staging.
pub fn verify_local_app_archive(mut file: File, scratch: &Path, candidate: &str) -> Result {
    if !valid_hash(candidate) {
        return Err("invalid desktop app archive candidate hash".into());
    }
    if !(1..=MAX_ARCHIVE_BYTES).contains(&file.metadata()?.len()) {
        return Err("desktop app archive size is outside the allowed range".into());
    }
    let stage = EngineArchiveStage::new(scratch).map_err(|error| error.to_string())?;
    file.rewind()?;
    unpack(file, stage.directory())?;
    verify_candidate(&stage.directory().join(INSTALLED), candidate)
}

async fn download(curl: &Path, archive: &Archive, file: &mut File) -> Result {
    let mut child = fetch::start(curl, &archive.url, archive.size, 300)?;
    let mut bytes = child
        .stdout
        .take()
        .expect("piped desktop archive bytes")
        .take(archive.size + 1);
    let copied = async {
        let mut buffer = [0; 8192];
        let mut copied = 0;
        loop {
            let count = bytes.read(&mut buffer).await?;
            if count == 0 {
                return io::Result::Ok(copied);
            }
            file.write_all(&buffer[..count])?;
            copied += count as u64;
        }
    }
    .await;
    if !matches!(copied, Ok(size) if size == archive.size) {
        let _ = child.start_kill();
        child.wait().await?;
        copied?;
        return Err("downloaded desktop app archive length differs from its signed size".into());
    }
    if !child.wait().await?.success() {
        return Err("desktop app archive transfer failed".into());
    }
    Ok(())
}

fn unpack(file: File, destination: &Path) -> Result {
    let decoder = GzDecoder::new(BufReader::new(file)).take(MAX_UNPACKED_APP_ARCHIVE_BYTES + 1);
    let mut archive = tar::Archive::new(decoder);
    let mut directories = BTreeSet::new();
    let bundle = destination.join(INSTALLED);
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if index == MAX_APP_ARCHIVE_ENTRIES
            || !path.starts_with(INSTALLED)
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(
                "desktop app archive contains an invalid member path or too many entries".into(),
            );
        }
        let output = destination.join(path);
        if output != bundle
            && !output
                .parent()
                .is_some_and(|parent| directories.contains(parent))
        {
            return Err("desktop app archive member has no preceding parent directory".into());
        }
        let kind = entry.header().entry_type();
        if kind.is_dir() && entry.size() == 0 {
            fs::DirBuilder::new().mode(0o755).create(&output)?;
            directories.insert(output);
        } else if kind.is_file() && output != bundle {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(output)?;
            if io::copy(&mut entry, &mut file)? != entry.size() {
                return Err("desktop app archive member was truncated".into());
            }
            let mode = if entry.header().mode()? & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            file.sync_all()?;
        } else {
            return Err(
                "desktop app archive must contain only regular files and directories".into(),
            );
        }
    }
    let mut decoder = archive.into_inner();
    // The tar reader already consumed the first all-zero terminator block.
    let mut padding = Vec::new();
    decoder
        .by_ref()
        .take((MAX_PADDING + 1) as u64)
        .read_to_end(&mut padding)?;
    if !(TAR_BLOCK..=MAX_PADDING).contains(&padding.len())
        || !padding.len().is_multiple_of(TAR_BLOCK)
        || padding.iter().any(|&byte| byte != 0)
        || decoder.limit() == 0
        || !decoder.into_inner().into_inner().fill_buf()?.is_empty()
    {
        return Err("desktop app archive exceeds its bounds or has an invalid terminator".into());
    }
    for directory in directories.iter().rev() {
        File::open(directory)?.sync_all()?;
    }
    Ok(())
}
