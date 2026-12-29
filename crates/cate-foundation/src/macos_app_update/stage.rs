use super::native::regular;
use super::{
    Installation, Phase, Result, STAGED, UpToDate, codesign_verify, feed, fetch, valid_hash,
    verify_bundle_at,
};
use crate::{EngineArchiveStage, sha256_hex_digest, sha256_reader};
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

/// How long one archive download may take. A release is a few hundred
/// megabytes; a transfer that stalls ends much sooner.
pub(super) const DOWNLOAD_SECONDS: u16 = 3600;
const INSTALLED: &str = crate::APP_BUNDLE;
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

/// Check a release archive the way staging will, and record what the feed
/// says about it.
pub(super) fn describe(
    scratch: &Path,
    url: &str,
    source: &Path,
    cdhash: &str,
    version: &str,
) -> Result<Archive> {
    if !fetch::valid_url(url) {
        return Err("desktop app archive requires a valid HTTPS URL".into());
    }
    let mut file = snapshot(scratch)?;
    io::copy(&mut regular(source)?.take(MAX_ARCHIVE_BYTES + 1), &mut file)?;
    file.rewind()?;
    let (size, hash) = sha256_reader(&mut file)?;
    if !(1..=MAX_ARCHIVE_BYTES).contains(&size) {
        return Err("desktop app archive size is outside the allowed range".into());
    }
    file.rewind()?;
    unpack(file, scratch)?;
    verify_candidate(&scratch.join(INSTALLED), cdhash, None)?;
    feed::verify_version(&scratch.join(INSTALLED), version)?;
    Ok(Archive {
        url: url.to_owned(),
        size,
        sha256: sha256_hex_digest(hash),
    })
}

/// The Developer ID team that signed `bundle`; an ad-hoc signed app has none.
fn team(bundle: &Path) -> Result<Option<String>> {
    let output = describe_signature(bundle)?;
    parse_team(&output)
}

fn parse_team(description: &str) -> Result<Option<String>> {
    match description
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
    {
        None | Some("not set") => Ok(None),
        Some(team) if !team.is_empty() && team.bytes().all(|byte| byte.is_ascii_alphanumeric()) => {
            Ok(Some(team.to_owned()))
        }
        Some(_) => Err("the installed app names an invalid signing team".into()),
    }
}

/// What an app signed by `team` with Developer ID must satisfy.
fn team_requirement(team: &str) -> String {
    format!(
        "identifier \"{}\" and anchor apple generic \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{team}\"",
        crate::APP_IDENTIFIER
    )
}

/// The candidate is the pinned app, for this Mac, and from the installed
/// app's signing team if that has one.
pub(super) fn verify_candidate(bundle: &Path, hash: &str, team: Option<&str>) -> Result {
    verify_bundle_at(bundle, hash)?;
    if let Some(team) = team {
        codesign_verify(bundle, &team_requirement(team))?;
    }
    feed::verify_target(bundle)
}

/// Refuse what must not be staged: an update over an unfinished one, the
/// release that already ran here, or one that is not newer.
pub(super) fn check_online(installation: &Installation, manifest: &feed::Manifest) -> Result {
    let journal = installation.store()?.load_strict()?;
    if let Some(journal) = &journal {
        if !matches!(journal.phase, Phase::Accepted | Phase::Restored) {
            return Err(
                "recover the pending desktop app update before staging another bundle".into(),
            );
        }
        if journal.pins.candidate == manifest.cdhash {
            return Err(Box::new(UpToDate(
                "this desktop app update has already completed",
            )));
        }
    }
    let installed = feed::bundle_version(&installation.app)?;
    if feed::at_least(&installed, &manifest.version) {
        return Err(Box::new(UpToDate(
            "the installed desktop app is already the newest release",
        )));
    }
    Ok(())
}

/// The installed app's own pin and signing team.
fn installed(installation: &Installation) -> Result<(String, Option<String>)> {
    let hash = verified_bundle_hash(&installation.app)?;
    Ok((hash, team(&installation.app)?))
}

fn verify_staged(path: &Path, manifest: &feed::Manifest, team: Option<&str>) -> Result {
    verify_candidate(path, &manifest.cdhash, team)?;
    feed::verify_version(path, &manifest.version)
}

/// Recheck the staged update while the installed app is still running. This
/// does not download an archive, exchange bundles, or publish a journal.
pub fn verify_online_stage(app: &Path, state: &Path, verified: &feed::VerifiedFeed) -> Result {
    verify_ready(&Installation::open(app, state)?, &verified.0).map(drop)
}

/// The staged release may replace the installed app, whose pin this answers.
pub(super) fn verify_ready(
    installation: &Installation,
    manifest: &feed::Manifest,
) -> Result<String> {
    check_online(installation, manifest)?;
    let (previous, team) = installed(installation)?;
    verify_staged(&installation.staged_path(), manifest, team.as_deref())?;
    Ok(previous)
}

/// Whether the release of `verified` is already staged and may replace the
/// installed app.
pub fn staged_matches(app: &Path, state: &Path, verified: &feed::VerifiedFeed) -> bool {
    verify_online_stage(app, state, verified).is_ok()
}

pub(super) async fn stage_verified(
    app: &Path,
    state: &Path,
    manifest: &feed::VerifiedFeed,
    curl: &Path,
) -> Result {
    let manifest = &manifest.0;
    let installation = Installation::open(app, state)?;
    check_online(&installation, manifest)?;
    let identity = installation.installed()?;
    let (previous, team) = installed(&installation)?;
    let staged = installation.staged_path();
    if installation.staged()?.is_some() && verify_staged(&staged, manifest, team.as_deref()).is_ok()
    {
        return installation.sync();
    }

    let stage = EngineArchiveStage::new(state).map_err(|error| error.to_string())?;
    let archive = &manifest.archive;
    let mut file = snapshot(stage.directory())?;
    download(curl, archive, &mut file).await?;
    file.rewind()?;
    let (size, digest) = sha256_reader(&mut file)?;
    if size != archive.size || sha256_hex_digest(digest) != archive.sha256 {
        return Err("downloaded desktop app archive does not match its signed digest".into());
    }
    file.rewind()?;
    unpack(file, stage.directory())?;
    let candidate = stage.directory().join(INSTALLED);
    verify_staged(&candidate, manifest, team.as_deref())?;
    // Leave a cancellation point before altering either durable app path.
    tokio::task::yield_now().await;
    installation.check_roots()?;
    verify_bundle_at(&installation.app, &previous)?;
    if installation.installed()? != identity {
        return Err("desktop app paths changed during staging".into());
    }
    // An older release staged earlier, or what a failed update left behind.
    if installation.staged()?.is_some() {
        fs::remove_dir_all(&staged)?;
    }
    let from = File::open(stage.directory())?;
    renameat_with(
        &from,
        INSTALLED,
        &installation.directory,
        STAGED,
        RenameFlags::NOREPLACE,
    )?;
    from.sync_all()?;
    installation.sync()
}

fn snapshot(directory: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("desktop-app.tar.gz"))
}

/// Read the pinned code directory hash from a signed native Cate bundle.
pub fn verified_bundle_hash(bundle: &Path) -> Result<String> {
    if !fs::symlink_metadata(bundle)?.is_dir() {
        return Err("desktop app archive input must be a bundle directory".into());
    }
    let description = describe_signature(bundle)?;
    let hash = description
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .filter(|hash| valid_hash(hash))
        .ok_or("the desktop app does not expose a code directory hash")?;
    verify_candidate(bundle, hash, None)?;
    Ok(hash.to_owned())
}

fn describe_signature(bundle: &Path) -> Result<String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4"])
        .arg(bundle)
        .env_clear()
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("could not read the native code directory hash".into());
    }
    Ok(String::from_utf8(output.stderr)?)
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
    verify_candidate(&stage.directory().join(INSTALLED), candidate, None)
}

async fn download(curl: &Path, archive: &Archive, file: &mut File) -> Result {
    let mut child = fetch::start(curl, &archive.url, archive.size, DOWNLOAD_SECONDS)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_app_accepts_only_its_own_developer_id_team() {
        assert_eq!(parse_team("TeamIdentifier=not set\n").unwrap(), None);
        assert_eq!(parse_team("CDHash=00\n").unwrap(), None);
        assert_eq!(
            parse_team("Identifier=x\nTeamIdentifier=AB12CD34EF\n").unwrap(),
            Some("AB12CD34EF".into())
        );
        assert!(parse_team("TeamIdentifier=A\" or true\n").is_err());
        let requirement = team_requirement("AB12CD34EF");
        assert!(requirement.contains("identifier \"com.cate.app.beta\""));
        assert!(requirement.contains("certificate leaf[subject.OU] = \"AB12CD34EF\""));
        // The requirement is one codesign can compile.
        let compiled = Command::new("/usr/bin/csreq")
            .arg(format!("-r={requirement}"))
            .arg("-t")
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{compiled:?}");
    }
}
