use crate::{
    EngineInstallError, MAX_ENGINE_BINARY_BYTES, MAX_ENGINE_MANIFEST_BYTES, sha256_hex,
    sha256_hex_digest, sha256_reader, verify_signature,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read};

mod package;
pub use package::{
    ENGINE_ARCHIVE_FILE, ENGINE_SKILL_CATALOG, EngineArchiveCache, EngineArchiveStage,
    EngineSkillBundle, StagedEngineArchive, bundled_engine_assets, engine_archive_header,
    installed_engine_skills, open_archive_directory, package_engine_skills,
};

const DOMAIN: &[u8] = b"cate-engine-archive-v1\0";
// Two binaries, pinned resources, and packaging and compression overhead.
const MAX_ARCHIVE_BYTES: u64 = 2 * MAX_ENGINE_BINARY_BYTES + 32 * 1024 * 1024;
pub const ENGINE_ARCHIVE_NOTICES: &str = "THIRD-PARTY-NOTICES.txt";
pub const MAX_ENGINE_ARCHIVE_NOTICE_BYTES: usize = 4 * 1024 * 1024;
pub const INSTALLED_SKILL_ROOT_ENV: &str = "CATE_INSTALLED_SKILL_ROOT";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineArchiveManifest {
    pub format: u32,
    pub artifact: String,
    pub build: String,
    pub target: String,
    pub version: String,
    pub compatibility: u32,
    pub archive_size: u64,
    pub archive_sha256: String,
}

pub fn engine_archive_signing_message(manifest: &[u8]) -> Result<Vec<u8>, EngineInstallError> {
    if manifest.is_empty() || manifest.len() > MAX_ENGINE_MANIFEST_BYTES {
        return Err(EngineInstallError::InvalidManifest);
    }
    let mut bytes = Vec::with_capacity(DOMAIN.len() + manifest.len());
    bytes.extend_from_slice(DOMAIN);
    bytes.extend_from_slice(manifest);
    Ok(bytes)
}

/// Authenticated archive declaration. Verify its compressed bytes before decoding.
#[derive(Debug)]
pub struct VerifiedEngineArchive {
    manifest: EngineArchiveManifest,
    manifest_sha256: String,
}

impl VerifiedEngineArchive {
    pub fn verify(
        bytes: &[u8],
        signature: &[u8],
        pinned_key: &[u8],
        build: &str,
        target: &str,
    ) -> Result<Self, EngineInstallError> {
        let message = engine_archive_signing_message(bytes)?;
        verify_signature(pinned_key, &message, signature)
            .map_err(|_| EngineInstallError::Signature)?;
        let manifest: EngineArchiveManifest =
            serde_json::from_slice(bytes).map_err(|_| EngineInstallError::InvalidManifest)?;
        if !matches!(manifest.format, 1..=3)
            || manifest.artifact != "cate-engine-archive"
            || !crate::engine_install::valid_release_identity(
                &manifest.build,
                &manifest.version,
                manifest.compatibility,
                &manifest.target,
            )
            || !(1..=MAX_ARCHIVE_BYTES).contains(&manifest.archive_size)
            || !valid_sha256(&manifest.archive_sha256)
        {
            return Err(EngineInstallError::InvalidManifest);
        }
        if manifest.build != build || manifest.target != target {
            return Err(EngineInstallError::Selection);
        }
        Ok(Self {
            manifest,
            manifest_sha256: sha256_hex(bytes),
        })
    }

    pub fn manifest(&self) -> &EngineArchiveManifest {
        &self.manifest
    }

    pub fn manifest_sha256(&self) -> &str {
        &self.manifest_sha256
    }

    pub fn verify_bytes(&self, source: impl Read) -> Result<(), EngineInstallError> {
        let (size, digest) = sha256_reader(source.take(self.manifest.archive_size + 1))?;
        if size != self.manifest.archive_size
            || sha256_hex_digest(digest) != self.manifest.archive_sha256
        {
            return Err(EngineInstallError::Integrity);
        }
        Ok(())
    }
}

/// Check that the build's notice report describes these exact archive binaries.
pub fn verify_engine_archive_notices(
    bytes: &[u8],
    build: &str,
    target: &str,
    engine_sha256: &str,
    cli_sha256: &str,
) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "engine dependency notices do not match the selected build, target and binaries",
        )
    };
    if bytes.len() > MAX_ENGINE_ARCHIVE_NOTICE_BYTES {
        return Err(invalid());
    }
    let (header, content) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.split_once("\n\n"))
        .ok_or_else(invalid)?;
    let mut lines = header.lines();
    if lines.next() != Some("Cate dependency notices")
        || lines.next() != Some("Scope: engine")
        || lines.next().and_then(|line| line.strip_prefix("Target: ")) != Some(target)
        || !matches!(lines.next(), Some("Profile: dev" | "Profile: release"))
        || lines.next().and_then(|line| line.strip_prefix("Build: ")) != Some(build)
        || !lines
            .next()
            .and_then(|line| line.strip_prefix("Cargo.lock SHA-256: "))
            .is_some_and(valid_sha256)
        || lines
            .next()
            .and_then(|line| line.strip_prefix("Engine SHA-256: "))
            != Some(engine_sha256)
        || lines
            .next()
            .and_then(|line| line.strip_prefix("CLI SHA-256: "))
            != Some(cli_sha256)
        || lines.next().is_some()
        || !content.starts_with("===== ")
        || !content.contains("\n--- ")
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
