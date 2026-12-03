use super::{bytes, regular, release_flags};
use crate::Result;
use cate_foundation::{
    ENGINE_ARCHIVE_FILE, ENGINE_ARCHIVE_NOTICES, ENGINE_SKILL_CATALOG, EngineArchiveManifest,
    EngineArchiveStage, MAX_ENGINE_ARCHIVE_NOTICE_BYTES, MAX_ENGINE_BINARY_BYTES,
    MAX_ENGINE_MANIFEST_BYTES, VerifiedEngineRelease, engine_archive_header,
    engine_archive_signing_message, open_archive_directory, package_engine_skills,
    prepare_private_directory, probe_trusted_version, sha256_hex_digest, sha256_reader,
    verify_engine_archive_notices,
};
use cate_protocol::{
    BuildInfo, PROTOCOL_NAME, VersionInfo, cli_metadata_matches, verify_engine_metadata,
};
use flate2::{Compression, GzBuilder};
use rustix::fs::{AtFlags, CWD, RenameFlags, renameat_with, statat};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};
use tar::Builder;

mod feed;
mod verification;
pub(crate) use feed::{prepare as prepare_feed, verify as verify_feed};
pub(crate) use verification::{install, prune, retire, verify};

pub(crate) fn assemble(args: &[OsString]) -> Result {
    let values = release_flags(
        args,
        &[
            "--assets",
            "--public-key",
            "--cli",
            "--dependency-notices",
            "--asset-root",
            "--output-root",
            "--build",
            "--target",
        ],
    )?;
    let get = |key| values.get(key).copied().ok_or("missing archive flag");
    let assets = Path::new(get("--assets")?);
    let cli = Path::new(get("--cli")?);
    let notices = bytes(
        Path::new(get("--dependency-notices")?),
        MAX_ENGINE_ARCHIVE_NOTICE_BYTES,
    )?;
    let output = Path::new(get("--output-root")?);
    let build = get("--build")?.to_str().ok_or("invalid selected build")?;
    let target = get("--target")?.to_str().ok_or("invalid selected target")?;
    if target != crate::host()? {
        return Err("assemble the engine archive on its native target host".into());
    }
    let release = VerifiedEngineRelease::verify(
        &bytes(&assets.join("manifest.json"), MAX_ENGINE_MANIFEST_BYTES)?,
        &bytes(&assets.join("manifest.sig"), 64)?,
        &bytes(Path::new(get("--public-key")?), 44)?,
        build,
        target,
    )?;
    let skills = package_engine_skills(Path::new(get("--asset-root")?)).map_err(local_error)?;
    let destination = format!("{build}-{target}");
    let parent = open_archive_directory(output).map_err(local_error)?;
    match statat(&parent, &destination, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Err("engine archive already exists".into()),
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    let stage = EngineArchiveStage::new(output).map_err(local_error)?;
    let payload = stage.directory().join("output");
    let install_root = stage.directory().join("install");
    prepare_private_directory(&payload)?;
    prepare_private_directory(&install_root)?;

    let installed = release.install(&install_root, &mut regular(&assets.join("cate-engine"))?)?;
    let manifest = release.manifest();
    let expected = VersionInfo {
        product: manifest.version.clone(),
        compatibility: manifest.compatibility,
        protocol: PROTOCOL_NAME.to_owned(),
        build: Some(Box::new(BuildInfo {
            id: Some(manifest.build.clone()),
            target: manifest.target.clone(),
        })),
    };
    verify_engine_metadata(&installed.version_output()?, &expected)?;

    let staged_cli = stage.directory().join("cate");
    copy_cli(cli, &staged_cli, &expected)?;
    let (_, cli_digest) = sha256_reader(regular(&staged_cli)?)?;
    verify_engine_archive_notices(
        &notices,
        build,
        target,
        &manifest.binary_sha256,
        &sha256_hex_digest(cli_digest),
    )?;
    let path = payload.join(ENGINE_ARCHIVE_FILE);
    let file = new_file(&path)?;
    let gzip = GzBuilder::new()
        .mtime(0)
        .operating_system(255)
        .write(file, Compression::fast());
    let mut archive = Builder::new(gzip);
    append_file(
        &mut archive,
        "cate-engine",
        &installed.verified_executable()?,
    )?;
    append_file(&mut archive, "cate", &staged_cli)?;
    let mut build_record = build.as_bytes().to_vec();
    build_record.push(b'\n');
    append_bytes(&mut archive, "BUILD", &build_record)?;
    let (manifest_bytes, signature) = release.signed_bytes();
    append_bytes(&mut archive, "manifest.json", manifest_bytes)?;
    append_bytes(&mut archive, "manifest.sig", signature)?;
    append_bytes(&mut archive, ENGINE_ARCHIVE_NOTICES, &notices)?;
    append_bytes(&mut archive, ENGINE_SKILL_CATALOG, &skills.catalog)?;
    for (name, data) in skills.files {
        append_bytes(&mut archive, &name, &data)?;
    }
    archive.into_inner()?.finish()?.sync_all()?;

    let (size, digest) = sha256_reader(File::open(&path)?)?;
    let archive_manifest = EngineArchiveManifest {
        format: 3,
        artifact: "cate-engine-archive".into(),
        build: build.into(),
        target: target.into(),
        version: manifest.version.clone(),
        compatibility: manifest.compatibility,
        archive_size: size,
        archive_sha256: sha256_hex_digest(digest),
    };
    let header = serde_json::to_vec(&archive_manifest)?;
    record(&payload.join("archive.json"), &header)?;
    record(
        &payload.join("archive.signing-input"),
        &engine_archive_signing_message(&header)?,
    )?;
    File::open(&payload)?.sync_all()?;
    renameat_with(CWD, &payload, &parent, &destination, RenameFlags::NOREPLACE)?;
    parent.sync_all().map_err(|error| {
        io::Error::other(format!(
            "archive publication durability is unknown: {error}"
        ))
    })?;
    let directory = output.join(destination);
    println!(
        "{}",
        serde_json::json!({
            "scope": "unsignedEngineArchive", "archive": archive_manifest,
            "directory": directory.to_str(),
            "directoryNative": {"encoding": "unixBytes", "bytes": directory.as_os_str().as_bytes()},
        })
    );
    Ok(())
}

fn local_error(error: Box<dyn std::error::Error + Send + Sync>) -> Box<dyn std::error::Error> {
    error
}

fn copy_cli(input: &Path, staged: &Path, expected: &VersionInfo) -> Result {
    let mut file = new_file(staged)?;
    let size = io::copy(
        &mut regular(input)?.take(MAX_ENGINE_BINARY_BYTES + 1),
        &mut file,
    )?;
    if !(1..=MAX_ENGINE_BINARY_BYTES).contains(&size) {
        return Err("CLI artifact exceeds its size limit or is empty".into());
    }
    file.set_permissions(fs::Permissions::from_mode(0o500))?;
    drop(file);
    verify_cli_version(staged, expected)
}

fn verify_cli_version(path: &Path, expected: &VersionInfo) -> Result {
    if !cli_metadata_matches(&probe_trusted_version(path)?, expected) {
        return Err("CLI artifact does not match the engine release identity".into());
    }
    Ok(())
}

fn append_file(archive: &mut Builder<impl Write>, name: &str, path: &Path) -> Result {
    let file = regular(path)?;
    let size = file.metadata()?.len();
    append(archive, name, size, 0o755, file)
}

fn append_bytes(archive: &mut Builder<impl Write>, name: &str, data: &[u8]) -> Result {
    append(archive, name, data.len() as u64, 0o644, data)
}

fn append(
    archive: &mut Builder<impl Write>,
    name: &str,
    size: u64,
    mode: u32,
    data: impl Read,
) -> Result {
    archive.append(&engine_archive_header(name, size, mode)?, data)?;
    Ok(())
}

fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn record(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = new_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
