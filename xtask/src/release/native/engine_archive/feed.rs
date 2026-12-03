use super::{
    bytes, local_error, record, release_flags,
    verification::{ArchiveInputs, verify_native},
};
use crate::Result;
use cate_foundation::{
    EngineArchiveStage, EngineFeedManifest, EngineReleaseChannel, MAX_ENGINE_MANIFEST_BYTES,
    VerifiedEngineFeed, engine_feed_signing_message, open_archive_directory,
    prepare_private_directory,
};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    collections::BTreeMap, ffi::OsString, fs::File, io, os::unix::ffi::OsStrExt, path::Path,
};

const ARCHIVE_FLAGS: [&str; 7] = [
    "--assets",
    "--public-key",
    "--asset-root",
    "--scratch-root",
    "--build",
    "--target",
    "--channel",
];

pub(crate) fn prepare(args: &[OsString]) -> Result {
    let mut flags = ARCHIVE_FLAGS.to_vec();
    flags.extend([
        "--output-root",
        "--archive-manifest-url",
        "--archive-signature-url",
        "--archive-url",
    ]);
    let values = release_flags(args, &flags)?;
    let inputs = ArchiveInputs::parse(&values, "--scratch-root")?;
    let channel_name = text(&values, "--channel")?;
    let channel = parse_channel(channel_name)?;
    let output = Path::new(required(&values, "--output-root")?);
    let parent = open_archive_directory(output).map_err(local_error)?;
    let manifest_url = text(&values, "--archive-manifest-url")?;
    let signature_url = text(&values, "--archive-signature-url")?;
    let archive_url = text(&values, "--archive-url")?;
    let archive = inputs.stage(&inputs.public_key()?)?;
    let manifest = archive.manifest();
    let feed = EngineFeedManifest {
        format: 1,
        channel,
        target: manifest.target.clone(),
        build: manifest.build.clone(),
        version: manifest.version.clone(),
        compatibility: manifest.compatibility,
        archive_manifest_sha256: archive.archive_manifest_sha256().to_owned(),
        archive_manifest_url: manifest_url.into(),
        archive_signature_url: signature_url.into(),
        archive_url: archive_url.into(),
    };
    feed.validate()?;
    verify_native(&archive)?;

    let header = serde_json::to_vec(&feed)?;
    let message = engine_feed_signing_message(&header)?;
    let stage = EngineArchiveStage::new(output).map_err(local_error)?;
    let payload = stage.directory().join("output");
    prepare_private_directory(&payload)?;
    record(&payload.join("feed.json"), &header)?;
    record(&payload.join("feed.signing-input"), &message)?;
    File::open(&payload)?.sync_all()?;
    let name = format!("{channel_name}-{}-{}", manifest.build, manifest.target);
    renameat_with(CWD, &payload, &parent, &name, RenameFlags::NOREPLACE)?;
    parent.sync_all().map_err(|error| {
        io::Error::other(format!("feed publication durability is unknown: {error}"))
    })?;
    let directory = output.join(name);
    println!(
        "{}",
        serde_json::json!({
            "scope": "unsignedEngineFeed", "feed": feed,
            "directory": directory.to_str(),
            "directoryNative": {"encoding": "unixBytes", "bytes": directory.as_os_str().as_bytes()},
        })
    );
    Ok(())
}

pub(crate) fn verify(args: &[OsString]) -> Result {
    let mut flags = ARCHIVE_FLAGS.to_vec();
    flags.extend(["--feed-manifest", "--feed-signature"]);
    let values = release_flags(args, &flags)?;
    let inputs = ArchiveInputs::parse(&values, "--scratch-root")?;
    let channel = parse_channel(text(&values, "--channel")?)?;
    let key = inputs.public_key()?;
    let feed = VerifiedEngineFeed::verify(
        &bytes(
            Path::new(required(&values, "--feed-manifest")?),
            MAX_ENGINE_MANIFEST_BYTES,
        )?,
        &bytes(Path::new(required(&values, "--feed-signature")?), 64)?,
        &key,
        channel,
        inputs.target,
    )?;
    let archive = inputs.stage(&key)?;
    archive.check_feed(&feed)?;
    verify_native(&archive)?;
    println!(
        "{}",
        serde_json::json!({"verified": true, "scope": "engineFeed", "feed": feed.manifest()})
    );
    Ok(())
}

fn required<'a>(values: &BTreeMap<&str, &'a OsString>, flag: &str) -> Result<&'a OsString> {
    values
        .get(flag)
        .copied()
        .ok_or_else(|| format!("missing {flag}").into())
}

fn text<'a>(values: &BTreeMap<&str, &'a OsString>, flag: &str) -> Result<&'a str> {
    required(values, flag)?
        .to_str()
        .ok_or_else(|| format!("invalid {flag}").into())
}

fn parse_channel(name: &str) -> Result<EngineReleaseChannel> {
    match name {
        "development" => Ok(EngineReleaseChannel::Development),
        "beta" => Ok(EngineReleaseChannel::Beta),
        "stable" => Ok(EngineReleaseChannel::Stable),
        _ => Err("unknown engine release channel".into()),
    }
}
