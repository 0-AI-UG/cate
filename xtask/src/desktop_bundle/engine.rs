//! Embed the exact signed engine archive in the desktop bundle.

use super::{Result, macos::write_file, native_result};
use cate_foundation::{
    ENGINE_ARCHIVE_FILE, MAX_ENGINE_MANIFEST_BYTES, VerifiedEngineArchive,
    macos_app_update::bounded_read,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// Bundle-relative directory holding the signed archive records and payload.
pub(crate) const RELATIVE_PATH: &str = "Contents/Resources/engine";
/// The bundled release key that verified the archive at assembly time.
pub(crate) const KEY_FILE: &str = "release-key.spki";

pub(crate) fn stage(
    resources: &Path,
    archive: &Path,
    public_key: &Path,
    build: &str,
    target: &str,
) -> Result<Value> {
    let manifest = native_result(bounded_read(
        &archive.join("archive.json"),
        MAX_ENGINE_MANIFEST_BYTES,
    ))?;
    let signature = native_result(bounded_read(&archive.join("archive.sig"), 64))?;
    let key = native_result(bounded_read(public_key, 44))?;
    let verified = VerifiedEngineArchive::verify(&manifest, &signature, &key, build, target)
        .map_err(|error| format!("bundled engine archive: {error}"))?;
    let payload = native_result(bounded_read(
        &archive.join(ENGINE_ARCHIVE_FILE),
        usize::try_from(verified.manifest().archive_size)?,
    ))?;
    verified
        .verify_bytes(payload.as_slice())
        .map_err(|error| format!("bundled engine archive payload: {error}"))?;
    if verified.manifest().version != env!("CARGO_PKG_VERSION") {
        return Err("bundled engine archive has a different product version".into());
    }
    let directory = resources.join("engine");
    fs::create_dir(&directory)?;
    write_file(&directory.join("archive.json"), &manifest)?;
    write_file(&directory.join("archive.sig"), &signature)?;
    write_file(&directory.join(ENGINE_ARCHIVE_FILE), &payload)?;
    write_file(&directory.join(KEY_FILE), &key)?;
    fs::File::open(&directory)?.sync_all()?;
    Ok(json!({
        "path": RELATIVE_PATH,
        "manifestSha256": verified.manifest_sha256(),
        "archiveSha256": verified.manifest().archive_sha256,
        "compatibility": verified.manifest().compatibility,
        "publicKeySha256": cate_foundation::sha256_hex(&key),
    }))
}
